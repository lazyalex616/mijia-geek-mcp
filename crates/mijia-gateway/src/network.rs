//! Process-scoped egress policy for the known Internet operations in this adapter.
//! No request values, addresses, URLs, account identifiers or credentials are retained.
use serde_json::{Value, json};
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Policy {
    strict: bool,
    login: bool,
    models: bool,
    certificate: bool,
    camera: bool,
}
impl Policy {
    /// These are ceilings on the existing opt-ins. No setting here grants access.
    pub fn parse(env: impl Fn(&str) -> Option<String>) -> Result<Self, &'static str> {
        let flag = |key, default| match env(key).as_deref() {
            Some("1") => Ok(true),
            Some("0") => Ok(false),
            Some("") | None => Ok(default),
            _ => Err("network flags require 0 or 1"),
        };
        Ok(Self {
            strict: flag("MIJIA_STRICT_LOCAL", false)?,
            login: flag("MIJIA_ALLOW_LOGIN", true)?,
            models: flag("MIJIA_ALLOW_MODELS", true)?,
            certificate: flag("MIJIA_ALLOW_CERT", true)?,
            camera: flag("MIJIA_ALLOW_CAMERA", true)?,
        })
    }
    /// A server has a single immutable policy, fixed before workers start.
    pub fn install(self) -> Result<(), &'static str> {
        if *POLICY.get_or_init(|| self) != self {
            return Err("network policy already installed");
        }
        Ok(())
    }
    fn allows(&self, op: Purpose) -> bool {
        !self.strict
            && match op {
                Purpose::Login => self.login,
                Purpose::Model => self.models,
                Purpose::Certificate | Purpose::PairedIssue | Purpose::Token => self.certificate,
                Purpose::Camera => self.camera,
                Purpose::ExternalGateway => true,
            }
    }
}
static POLICY: OnceLock<Policy> = OnceLock::new();
fn policy() -> &'static Policy {
    POLICY.get_or_init(|| {
        Policy::parse(|k| std::env::var(k).ok()).unwrap_or(Policy {
            strict: true,
            login: false,
            models: false,
            certificate: false,
            camera: false,
        })
    })
}
#[derive(Clone, Copy)]
pub(crate) enum Purpose {
    Login,
    Model,
    Certificate,
    PairedIssue,
    Token,
    Camera,
    ExternalGateway,
}
const ALL: [(Purpose, &str); 7] = [
    (Purpose::Login, "automaticLogin"),
    (Purpose::Model, "publicModel"),
    (Purpose::Certificate, "directIssuance"),
    (Purpose::PairedIssue, "pairedIssuance"),
    (Purpose::Token, "issuerAuthorization"),
    (Purpose::Camera, "camera"),
    (Purpose::ExternalGateway, "externalGateway"),
];
#[derive(Default)]
struct Counts {
    attempted: AtomicU64,
    blocked: AtomicU64,
    last_attempt: AtomicU64,
    last_block: AtomicU64,
}
impl Counts {
    fn record(&self, allowed: bool, t: u64) -> Result<(), &'static str> {
        let (n, last) = if allowed {
            (&self.attempted, &self.last_attempt)
        } else {
            (&self.blocked, &self.last_block)
        };
        n.fetch_add(1, Ordering::Relaxed);
        last.store(t, Ordering::Relaxed);
        if allowed {
            Ok(())
        } else {
            Err("external operation disabled by local network policy")
        }
    }
    fn snapshot(&self, allowed: bool) -> Value {
        let timestamp = |v: &AtomicU64| match v.load(Ordering::Relaxed) {
            0 => None,
            t => Some(t),
        };
        json!({"allowed":allowed,"attempted":self.attempted.load(Ordering::Relaxed),"blocked":self.blocked.load(Ordering::Relaxed),"lastAttemptAt":timestamp(&self.last_attempt),"lastBlockedAt":timestamp(&self.last_block)})
    }
}
static COUNTS: OnceLock<[Counts; ALL.len()]> = OnceLock::new();
impl Purpose {
    fn counts(self) -> &'static Counts {
        &COUNTS.get_or_init(Default::default)[self as usize]
    }
    pub(crate) fn allowed(self) -> bool {
        policy().allows(self)
    }
    pub(crate) fn begin(self) -> Result<(), &'static str> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.counts().record(self.allowed(), now)
    }
}
// A hostname cannot establish LAN membership without DNS. Strict mode requires
// a literal private or loopback address, before the connector resolves anything.
fn local_gateway(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unique_local(),
        _ => false,
    }
}
pub(crate) fn gateway_target(url: &url::Url) -> Result<(), &'static str> {
    if !local_gateway(url) {
        Purpose::ExternalGateway.begin()?
    }
    Ok(())
}
pub fn audit() -> Value {
    let mut usage = json!({});
    for (op, name) in ALL {
        usage[name] = op.counts().snapshot(op.allowed())
    }
    json!({"strictLocal":policy().strict,"scope":"gateway_process","timeUnit":"seconds","requests":usage})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_wins_and_flags_only_restrict() {
        assert!(Policy::parse(|_| Some("maybe".into())).is_err());
        let defaults = Policy::parse(|_| None).unwrap();
        let no_cert = Policy::parse(|k| (k == "MIJIA_ALLOW_CERT").then(|| "0".into())).unwrap();
        let strict = Policy::parse(|_| Some("1".into())).unwrap();
        for (i, (purpose, key)) in ALL.into_iter().enumerate() {
            assert_eq!(purpose as usize, i);
            assert!(defaults.allows(purpose), "{key}");
            assert!(!strict.allows(purpose), "{key}");
            assert_eq!(
                no_cert.allows(purpose),
                matches!(
                    purpose,
                    Purpose::Login | Purpose::Camera | Purpose::Model | Purpose::ExternalGateway
                )
            );
        }
        let no_camera = Policy::parse(|k| (k == "MIJIA_ALLOW_CAMERA").then(|| "0".into())).unwrap();
        assert!(no_camera.allows(Purpose::Login));
        assert!(!no_camera.allows(Purpose::Camera));
    }
    #[test]
    fn strict_local_admission_uses_only_literal_lan_addresses() {
        for (url, local) in [
            ("ws://127.0.0.1", true),
            ("ws://10.1.2.3", true),
            ("ws://[::1]", true),
            ("ws://[fd12::1]", true),
            ("ws://[::ffff:192.0.2.10]", false),
            ("ws://test.invalid", false),
            ("ws://203.0.113.1", false),
        ] {
            assert_eq!(local_gateway(&url::Url::parse(url).unwrap()), local)
        }
    }
    #[test]
    fn only_count_actual_attempts_and_denials() {
        let c = Counts::default();
        assert!(c.record(false, 12).is_err());
        assert!(c.snapshot(false)["lastAttemptAt"].is_null());
        assert!(c.record(true, 13).is_ok());
        assert_eq!(
            c.snapshot(true),
            json!({"allowed":true,"attempted":1,"blocked":1,"lastAttemptAt":13,"lastBlockedAt":12})
        );
    }
}
