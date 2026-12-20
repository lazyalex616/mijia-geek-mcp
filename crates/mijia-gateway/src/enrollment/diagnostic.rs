//! Read-only issuer diagnostics and bounded renewal receipts. The explicit HA
//! probe has no dispatch path to the issuing operation. Never publish secrets.
use super::{
    BAD_CERT, BAD_PATH, Enrollment, RENEW_MARGIN, direct, publish_private, read_private,
    renewal::Issuer,
};
use crate::network::Purpose;
use mijia_service::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::ErrorKind,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const RECORDS: &str = "renewal-history.json";
const INVALID: Error = Error::Invalid("MIPS issuer pairing");

fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable("clock"))?
        .as_secs())
}
fn local_identity(dir: &Path) -> Result<(Enrollment, u64)> {
    let ca = read_private(&dir.join("ca.pem"))?;
    let id = Enrollment::parse(&read_private(&dir.join("identity.json"))?)?;
    let expires = id.expires_at(&ca)?;
    Ok((id, expires))
}

/// Static readiness check, deliberately separate from issuer selection.
/// Reads protected candidates, never takes secret argument values or opens a session.
pub fn direct_guide(dir: &Path, trusted: &str) -> Result<Value> {
    if !dir.is_absolute() || !super::is_decimal(trusted) {
        return Err(INVALID);
    }
    #[derive(Deserialize)]
    struct Binding {
        hub_did: String,
    }
    let binding: Binding =
        serde_json::from_slice(&read_private(&dir.join("hub.json"))?).map_err(|_| INVALID)?;
    if binding.hub_did != trusted {
        return Err(INVALID);
    }
    let (_, expiry) = local_identity(dir)?;
    let mut guide = json!({"offline":true,"activeIssuerChanged":false,"identityExpiresAt":expiry,
        "authorityVerified":false,"candidate":"issuer.direct.json","candidateReady":false,
        "issuerFields":["backend=direct","hub_did","client_id","business_id","redirect_uri","certificate_url"],
        "grantFields":["client_id","client_secret","access_token","refresh_token","expires_at"],
        "next":"obtain_application_specific_central_certificate_permission"});
    let candidate = dir.join("issuer.direct.json");
    match candidate.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(guide),
        Err(_) => return Err(BAD_PATH),
        Ok(_) => {}
    }
    let config = read_private(&candidate)?;
    let grant = dir.join("oauth.json");
    if grant
        .symlink_metadata()
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
    {
        guide["next"] = json!("provide_private_application_grant");
        return Ok(guide);
    }
    guide["direct"] = direct::inspect(dir, trusted, &config, now()?)?;
    guide["candidateReady"] = json!(true);
    guide["next"] = json!("verify_permission_and_back_up_active_issuer_before_explicit_switch");
    Ok(guide)
}

fn ha_status(raw: &Value, expires: u64) -> Result<Value> {
    let eligible = raw["eligibleAt"]
        .as_u64()
        .filter(|v| *v > 0)
        .ok_or(INVALID)?;
    let due = raw["due"].as_bool().ok_or(INVALID)?;
    if raw["bound"] != true {
        return Err(INVALID);
    }
    let aligned = eligible == expires.saturating_sub(RENEW_MARGIN);
    Ok(json!({"paired":true,"eligibleAt":eligible,"issuerDue":due,
        "scheduleAligned":aligned,"localReachable":true,"authorityVerified":false}))
}
struct Probe {
    issuer: Issuer,
    csr: String,
    expires: u64,
    leaf: [u8; 32],
}
fn prepare(dir: &Path, trusted: &str) -> Result<Probe> {
    let (identity, expires) = local_identity(dir)?;
    let mut provider = "invalid";
    let (issuer, _) = Issuer::load(dir, trusted, &mut provider)?;
    let mut req = identity.request()?;
    let Value::String(csr) = req["csr"].take() else {
        return Err(BAD_CERT);
    };
    let leaf = Sha256::digest(identity.cert_pem.as_deref().ok_or(BAD_CERT)?.as_bytes()).into();
    Ok(Probe {
        issuer,
        csr,
        expires,
        leaf,
    })
}
pub(crate) async fn preflight(dir: &Path, trusted: &str) -> Result<(Value, [u8; 32])> {
    let root = dir.to_owned();
    let hub = trusted.to_owned();
    let Probe {
        issuer,
        csr,
        expires,
        leaf,
    } = tokio::task::spawn_blocking(move || prepare(&root, &hub))
        .await
        .map_err(|_| BAD_PATH)??;
    let (provider, mut row) = match issuer {
        Issuer::Paired(reader) => {
            let raw = tokio::time::timeout(Duration::from_secs(5), reader.renew_status(&csr))
                .await
                .map_err(|_| Error::Timeout("issuer status"))??;
            ("ha_adapter", ha_status(&raw, expires)?)
        }
        Issuer::Direct {
            dir,
            trusted,
            config,
        } => {
            let data = tokio::task::spawn_blocking(move || {
                direct::inspect(&dir, &trusted, &config, now()?)
            })
            .await
            .map_err(|_| BAD_PATH)??;
            ("direct", data)
        }
    };
    row["provider"] = json!(provider);
    row["installedExpiresAt"] = json!(expires);
    row["issuanceAllowedByPolicy"] = json!(Purpose::Certificate.allowed());
    row["issuanceRequested"] = json!(false);
    Ok((row, leaf))
}

// Receipts are diagnostic only. A missing or damaged record cannot trigger a
// rotation or change the accepted client identity.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    binding: String,
    leaf: Option<String>,
    last_success: Option<u64>,
    recent: Vec<Receipt>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    at: u64,
    expires: u64,
    provider: Provider,
    outcome: Outcome,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Provider {
    Direct,
    HaAdapter,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Renewed,
    Timeout,
    Rejected,
    Unavailable,
    Reauthorize,
    Blocked,
}
fn hashes(trusted: &str, id: &Enrollment) -> Result<(String, String)> {
    let request = id.request()?;
    let key = request["csr"].as_str().ok_or(BAD_CERT)?;
    let bind = Sha256::new()
        .chain_update(trusted.as_bytes())
        .chain_update([0])
        .chain_update(key.as_bytes())
        .finalize();
    let leaf = Sha256::digest(id.cert_pem.as_deref().ok_or(BAD_CERT)?.as_bytes());
    Ok((hex::encode(bind), hex::encode(leaf)))
}
fn records(dir: &Path, binding: String) -> Result<History> {
    let path = dir.join(RECORDS);
    if !path
        .symlink_metadata()
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
    {
        let old: History = serde_json::from_slice(&read_private(&path)?).map_err(|_| BAD_PATH)?;
        if old.binding == binding {
            if old.recent.len() > 16 {
                return Err(BAD_PATH);
            }
            return Ok(old);
        }
    }
    Ok(History {
        binding,
        leaf: None,
        last_success: None,
        recent: vec![],
    })
}
fn save(dir: &Path, trusted: &str, id: &Enrollment, receipt: Receipt) -> Result<()> {
    let (binding, leaf) = hashes(trusted, id)?;
    let mut history = records(dir, binding)?;
    if matches!(receipt.outcome, Outcome::Renewed) {
        history.last_success = Some(receipt.at);
        history.leaf = Some(leaf);
    }
    history.recent.insert(0, receipt);
    history.recent.truncate(16);
    publish_private(&dir.join(RECORDS), &history, false)
}
fn public(dir: &Path, trusted: &str, id: &Enrollment) -> Result<(Option<u64>, Value)> {
    let (binding, leaf) = hashes(trusted, id)?;
    let history = records(dir, binding)?;
    let last = history
        .last_success
        .filter(|_| history.leaf.as_ref() == Some(&leaf));
    Ok((last, json!(history.recent)))
}
pub(crate) fn renewal_history(dir: &Path, trusted: &str) -> Result<(Option<u64>, Value)> {
    if dir
        .join(RECORDS)
        .symlink_metadata()
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
    {
        return Ok((None, json!([])));
    }
    let (id, _) = local_identity(dir)?;
    public(dir, trusted, &id)
}
pub(crate) fn write_outcome(
    dir: &Path,
    trusted: &str,
    provider: &str,
    expires: u64,
    at: u64,
    error: Option<&str>,
) -> Result<()> {
    let provider = match provider {
        "direct" => Provider::Direct,
        "ha_adapter" => Provider::HaAdapter,
        _ => return Err(INVALID),
    };
    let outcome = match error {
        None => Outcome::Renewed,
        Some("issuer_timeout") => Outcome::Timeout,
        Some("reauthorization_required") => Outcome::Reauthorize,
        Some("issuance_blocked") => Outcome::Blocked,
        Some("binding_changed" | "certificate_not_newer" | "invalid_identity_or_certificate") => {
            Outcome::Rejected
        }
        _ => Outcome::Unavailable,
    };
    let (id, current) = local_identity(dir)?;
    if current != expires {
        return Err(Error::Conflict("MIPS enrollment changed during receipt"));
    }
    save(
        dir,
        trusted,
        &id,
        Receipt {
            at,
            expires,
            provider,
            outcome,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paired_check_only_describes_local_binding() {
        let status = json!({"bound":true,"eligibleAt":1024,"due":false,"token":"private"});
        let safe = ha_status(&status, 1024 + RENEW_MARGIN).unwrap();
        assert!(safe.get("token").is_none());
        assert_eq!(safe["scheduleAligned"], true);
        assert_eq!(safe["authorityVerified"], false);
        assert_eq!(ha_status(&status, 2000).unwrap()["scheduleAligned"], false);
        assert!(ha_status(&json!({"bound":false,"eligibleAt":10,"due":false}), 10).is_err());
    }
    #[test]
    fn bounded_history_persists_only_for_matching_identity_and_leaf() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap()
        }
        let mut id = Enrollment::generate("42".into()).unwrap();
        id.cert_pem = Some("test certificate".into());
        for n in 1..=20 {
            let receipt = Receipt {
                at: n,
                expires: 12345,
                provider: Provider::HaAdapter,
                outcome: if n == 1 {
                    Outcome::Renewed
                } else {
                    Outcome::Unavailable
                },
            };
            save(dir.path(), "1", &id, receipt).unwrap()
        }
        let (last, report) = public(dir.path(), "1", &id).unwrap();
        assert_eq!(last, Some(1));
        assert_eq!(report.as_array().unwrap().len(), 16);
        assert_eq!(report[0]["at"], 20);
        assert!(!report.to_string().contains("PRIVATE"));
        assert_eq!(public(dir.path(), "2", &id).unwrap().1, json!([]));
        id.cert_pem = Some("updated".into());
        assert!(public(dir.path(), "1", &id).unwrap().0.is_none());
    }
}
