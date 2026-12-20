//! Local-only maintenance commands. stdin accepts a UID or a signed public
//! certificate, never an account token. The NAS signing key stays on disk here.
use mijia_gateway::enrollment::{
    Enrollment, RENEW_MARGIN, lock_anchor, publish, read_private, validate_ca,
};
use mijia_service::{Error, Result};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const BAD_INPUT: Error = Error::Invalid("MIPS enrollment input");
const FILE: Error = Error::Storage("MIPS enrollment store");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Init {
    uid: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Install {
    cert_pem: String,
}

fn input<T: DeserializeOwned>(stdin: impl Read) -> Result<T> {
    let mut raw = Zeroizing::new(Vec::with_capacity(16385));
    stdin
        .take(16385)
        .read_to_end(&mut raw)
        .map_err(|_| BAD_INPUT)?;
    if raw.len() > 16384 {
        return Err(BAD_INPUT);
    }
    serde_json::from_slice(&raw).map_err(|_| BAD_INPUT)
}

fn status(expires: u64) -> Result<Value> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable("clock"))?
        .as_secs();
    let renew = expires.saturating_sub(RENEW_MARGIN);
    Ok(
        json!({"state":"installed","expiresAt":expires,"expired":now>=expires,
        "renewAt":renew,"renewDue":now>=renew,"reloadRequiredAfterInstall":true}),
    )
}

fn handle(dir: &Path, operation: &str, stdin: impl Read) -> Result<Value> {
    let anchor = dir.join("ca.pem");
    let ca = read_private(&anchor)?;
    validate_ca(&ca)?;
    let _lock = lock_anchor(&anchor)?;
    let current = dir.join("identity.json");
    let pending = dir.join("pending.json");
    let installed = current.try_exists().map_err(|_| FILE)?;
    let waiting = pending.try_exists().map_err(|_| FILE)?;
    if operation == "init" {
        if installed || waiting {
            return Err(Error::Conflict("MIPS enrollment already initialized"));
        }
        let item = Enrollment::generate(input::<Init>(stdin)?.uid)?;
        publish(&pending, &item, true)?;
        return Ok(json!({"state":"pending"}));
    }
    if !installed && !waiting {
        return if operation == "status" {
            Ok(json!({"state":"not_initialized"}))
        } else {
            Err(Error::Unavailable("MIPS enrollment requires init"))
        };
    }
    let mut item = Enrollment::parse(&read_private(if installed { &current } else { &pending })?)?;
    if installed != item.installed() {
        return Err(FILE);
    }
    match operation {
        "csr" => item.request(),
        "status" if !installed => Ok(json!({"state":"pending"})),
        "status" => status(item.expires_at(&ca)?),
        "install" => {
            let expires = item.install(&ca, input::<Install>(stdin)?.cert_pem)?;
            publish(&current, &item, !installed)?;
            let mut state = status(expires)?;
            if !installed && fs::remove_file(&pending).is_err() {
                state["pendingCleanupRequired"] = json!(true);
            }
            Ok(state)
        }
        _ => Err(BAD_INPUT),
    }
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    let result = (|| {
        let [op] = args else {
            return Err(BAD_INPUT);
        };
        if !matches!(
            op.as_str(),
            "init" | "csr" | "status" | "install" | "direct-guide"
        ) {
            return Err(BAD_INPUT);
        }
        let dir = std::env::var_os("MIJIA_MIPS_IDENTITY_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or(Error::Invalid("MIJIA_MIPS_IDENTITY_DIR"))?;
        if op == "direct-guide" {
            let trusted = std::env::var("MIJIA_TRUSTED_HUB_DID")
                .map_err(|_| Error::Invalid("verified hub required"))?;
            return mijia_gateway::enrollment::direct_guide(&dir, &trusted);
        }
        handle(&dir, op, io::stdin().lock())
    })();
    match result {
        Ok(v) => {
            if writeln!(io::stdout().lock(), "{v}").is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_only_expected_inputs() {
        assert!(input::<Init>(br#"{"uid":"42"}"#.as_slice()).is_ok());
        for bad in [
            r#"{"uid":"42","key":"bad"}"#,
            r#"{"uid":null}"#,
            r#"{"uid":"42","uid":"7"}"#,
        ] {
            assert!(input::<Init>(bad.as_bytes()).is_err());
        }
        assert!(input::<Install>(vec![32; 16385].as_slice()).is_err());
        let expired = status(0).unwrap();
        assert_eq!(expired["expired"], true);
        assert_eq!(expired["renewDue"], true);
    }

    #[test]
    fn private_store_is_atomic_and_creation_cannot_replace_existing_identity() {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let path = tmp.path().join("record");
        let a = Enrollment::generate("42".into()).unwrap();
        let b = Enrollment::generate("43".into()).unwrap();
        publish(&path, &a, true).unwrap();
        assert!(publish(&path, &b, true).is_err());
        let loaded = Enrollment::parse(&read_private(&path).unwrap()).unwrap();
        assert_eq!(loaded.request().unwrap()["uid"], "42");
        publish(&path, &b, false).unwrap();
        let loaded = Enrollment::parse(&read_private(&path).unwrap()).unwrap();
        assert_eq!(loaded.request().unwrap()["uid"], "43");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(read_private(&path).is_err());
        }
    }
}
