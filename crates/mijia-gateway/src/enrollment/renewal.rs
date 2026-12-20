//! Optional certificate renewal. No timer, implicit retries or control grants.
use super::{
    BAD_CERT, BAD_PATH, CA_HASH, Enrollment, RENEW_MARGIN, chain, lock_anchor, publish,
    read_private,
};
use crate::reader::LocalReader;
use mijia_service::{Error, Result};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use x509_parser::pem::Pem;

const WORKER: Error = Error::Unavailable("MIPS renewal worker");
const CONFIG: Error = Error::Invalid("MIPS issuer pairing");

struct Pending {
    _anchor: File,
    dir: PathBuf,
    item: Enrollment,
    authorities: [Pem; 2],
    identity_digest: [u8; 32],
    issuer_digest: [u8; 32],
}

impl Pending {
    fn prepare(
        dir: PathBuf,
        trusted: &str,
        now: u64,
        pin: &str,
    ) -> Result<Option<(Self, LocalReader, String)>> {
        let anchor = dir.join("ca.pem");
        let authorities = chain(&read_private(&anchor)?, pin)?;
        let lock = lock_anchor(&anchor)?;
        let raw = read_private(&dir.join("identity.json"))?;
        let item = Enrollment::parse(&raw)?;
        let cert = item.cert_pem.as_deref().ok_or(BAD_CERT)?;
        // An expired but authentic identity can still be renewed. It cannot
        // be used for TLS until load_identity has accepted a current leaf.
        let expires = item.expiry(&authorities, cert, false)?;
        if now < expires.saturating_sub(RENEW_MARGIN) {
            return Ok(None);
        }
        let issuer = dir.join("issuer.json");
        match issuer.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(BAD_PATH),
            Ok(_) => {}
        }
        let pairing = read_private(&issuer)?;
        // Reuse the normal reader validation, with a further restriction that
        // this independent pairing file cannot grant any control capabilities.
        #[derive(Deserialize)]
        struct Permissions {
            control_key: Option<serde::de::IgnoredAny>,
            #[serde(default)]
            controls: Vec<serde::de::IgnoredAny>,
        }
        let permissions: Permissions = serde_json::from_slice(&pairing).map_err(|_| CONFIG)?;
        if permissions.control_key.is_some() || !permissions.controls.is_empty() {
            return Err(CONFIG);
        }
        let reader = LocalReader::new(&pairing, trusted)?;
        let request = item.request()?;
        let csr = request["csr"].as_str().ok_or(BAD_CERT)?.to_owned();
        Ok(Some((
            Self {
                _anchor: lock,
                dir,
                item,
                authorities,
                identity_digest: Sha256::digest(raw.as_slice()).into(),
                issuer_digest: Sha256::digest(pairing.as_slice()).into(),
            },
            reader,
            csr,
        )))
    }

    fn commit(mut self, reply: Value) -> Result<bool> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Reply {
            cert_pem: String,
        }
        let response: Reply = serde_json::from_value(reply).map_err(|_| BAD_CERT)?;
        self.item.apply(&self.authorities, response.cert_pem)?;
        // A manual rotation or withdrawal of the pairing during the request
        // wins. Never apply a reply to a different identity or issuer.
        for (name, expected) in [
            ("identity.json", self.identity_digest),
            ("issuer.json", self.issuer_digest),
        ] {
            let raw = read_private(&self.dir.join(name))?;
            let actual: [u8; 32] = Sha256::digest(raw.as_slice()).into();
            if actual != expected {
                return Err(Error::Conflict("MIPS enrollment changed during renewal"));
            }
        }
        publish(&self.dir.join("identity.json"), &self.item, false)?;
        Ok(true)
    }
}

async fn renew_with<F, Fut>(dir: &Path, trusted: &str, now: u64, pin: &str, send: F) -> Result<bool>
where
    F: FnOnce(LocalReader, String) -> Fut,
    Fut: Future<Output = Result<Value>>,
{
    let dir = dir.to_owned();
    let trusted = trusted.to_owned();
    let pin = pin.to_owned();
    let pending = tokio::task::spawn_blocking(move || Pending::prepare(dir, &trusted, now, &pin))
        .await
        .map_err(|_| WORKER)??;
    let Some((pending, reader, csr)) = pending else {
        return Ok(false);
    };
    let reply = send(reader, csr).await?;
    tokio::task::spawn_blocking(move || pending.commit(reply))
        .await
        .map_err(|_| WORKER)?
}

/// Return true only when a new, verified identity has been published.
/// No issuer is contacted outside the renewal window or without issuer.json.
/// The caller owns scheduling, bounded backoff, and reloading the new identity.
pub async fn renew_if_due(dir: &Path, trusted: &str) -> Result<bool> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable("clock"))?
        .as_secs();
    renew_with(dir, trusted, now, CA_HASH, |reader, csr| async move {
        reader.renew_request(&csr).await
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::date_time_ymd;
    use serde_json::json;
    use std::{
        fs,
        sync::atomic::{AtomicUsize, Ordering},
    };

    fn private_file(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        pin: String,
        due: u64,
        next: String,
        config: Value,
    }
    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
            }
            let (ca, issuer) = super::super::tests::issuing_fixture();
            private_file(&dir.path().join("ca.pem"), &ca);
            let pin = hex::encode(Sha256::digest(&ca));
            let mut identity = Enrollment::generate("42".into()).unwrap();
            let mut params = identity.params().unwrap();
            let key = identity.key().unwrap();
            params.not_after = date_time_ymd(2050, 1, 1);
            let old = params.signed_by(&key, &issuer).unwrap().pem();
            let due = identity.apply(&chain(&ca, &pin).unwrap(), old).unwrap() - RENEW_MARGIN;
            publish(&dir.path().join("identity.json"), &identity, true).unwrap();
            params.not_after = date_time_ymd(2051, 1, 1);
            let next = params.signed_by(&key, &issuer).unwrap().pem();
            let config = json!({"host":"10.0.0.2","port":8123,"hub_did":"12345",
                "request_key":"11".repeat(32),"reply_key":"22".repeat(32)});
            Self {
                dir,
                pin,
                due,
                next,
                config,
            }
        }
        fn configure(&self) {
            private_file(
                &self.dir.path().join("issuer.json"),
                &serde_json::to_vec(&self.config).unwrap(),
            );
        }
        fn read(&self) -> Enrollment {
            Enrollment::parse(&read_private(&self.dir.path().join("identity.json")).unwrap())
                .unwrap()
        }
        async fn blocked(&self, now: u64) -> Result<bool> {
            renew_with(self.dir.path(), "12345", now, &self.pin, |_, _| async {
                panic!("must not contact an issuer")
            })
            .await
        }
    }

    #[tokio::test]
    async fn not_before_window_and_only_with_a_paired_reader() {
        let mut f = Fixture::new();
        assert!(!f.blocked(f.due).await.unwrap());
        private_file(&f.dir.path().join("issuer.json"), b"invalid");
        assert!(!f.blocked(f.due - 1).await.unwrap());
        assert!(f.blocked(f.due).await.is_err());
        f.config["hub_did"] = json!("12346");
        f.configure();
        assert!(f.blocked(f.due).await.is_err());
        f.config["hub_did"] = json!("12345");
        f.config["control_key"] = json!("44".repeat(32));
        f.config["controls"] = json!([{"did":"lamp","siid":2,"piid":1}]);
        f.configure();
        assert!(f.blocked(f.due).await.is_err());
    }

    #[tokio::test]
    async fn renewal_preserves_key_and_identifier_and_publishes_only_once() {
        let f = Fixture::new();
        f.configure();
        let old = f.read();
        let next = f.next.clone();
        let result = renew_with(f.dir.path(), "12345", f.due, &f.pin, |_, csr| async move {
            assert!(csr.starts_with("-----BEGIN CERTIFICATE REQUEST-----"));
            assert!(!csr.contains("PRIVATE KEY"));
            Ok(json!({"cert_pem":next}))
        })
        .await;
        assert!(result.unwrap());
        let renewed = f.read();
        assert!(old.key_pem == renewed.key_pem);
        assert_eq!(old.virtual_did, renewed.virtual_did);
        // The paired issuer only accepts the exact public request pinned at
        // first authorization, including after reload and certificate rotation.
        assert!(old.request().unwrap() == renewed.request().unwrap());
        assert_ne!(old.cert_pem, renewed.cert_pem);
        assert!(!f.blocked(f.due + 1).await.unwrap());
    }

    #[tokio::test]
    async fn refused_or_lost_reply_and_disabled_pairing_preserve_active_certificate() {
        let f = Fixture::new();
        f.configure();
        let sent = AtomicUsize::new(0);
        let old = f.read();
        let attempt = renew_with(f.dir.path(), "12345", f.due, &f.pin, |_, _| async {
            sent.fetch_add(1, Ordering::SeqCst);
            Err(Error::Timeout("fixture"))
        })
        .await;
        assert!(attempt.is_err());
        assert_eq!(sent.load(Ordering::SeqCst), 1);
        for reply in [
            json!({"cert_pem":old.cert_pem}),
            json!({"cert_pem":"invalid"}),
            json!({"error":"refused"}),
        ] {
            assert!(
                renew_with(f.dir.path(), "12345", f.due, &f.pin, |_, _| async move {
                    Ok(reply)
                })
                .await
                .is_err()
            );
        }
        let conflict = renew_with(f.dir.path(), "12345", f.due, &f.pin, |_, _| async {
            fs::remove_file(f.dir.path().join("issuer.json")).unwrap();
            Ok(json!({"cert_pem":f.next}))
        })
        .await;
        assert!(conflict.is_err());
        assert_eq!(old.cert_pem, f.read().cert_pem);
    }
}
