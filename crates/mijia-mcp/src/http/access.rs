//! Named local HTTP capabilities. Only random bearer hashes are kept by the
//! listener. A separate rmcp manager is used per grant, revision and endpoint.
use super::*;
use crate::{catalog, result, tools::Operations};
use rmcp::model::CallToolResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
mod scope;
mod storage;
pub(crate) use scope::DeviceGuard;
pub use storage::{audit_tail, client_audit, list, private, read_private, valid_name};

/// Deliberately closed vocabulary. Neither free-form client text nor a request
/// header may become an audit field.
pub fn reason_code(word: &str) -> bool {
    matches!(
        word,
        "maintenance" | "fix" | "feature" | "rollback" | "cleanup" | "manual" | "test"
    )
}
pub(crate) const REASON: &str = "mijia/reason";

/// Host-local changes are indexed by their affected grant, never the key path.
pub fn admin_audit(
    dir: &Path,
    client: &str,
    op: &str,
    id: Option<&str>,
    reason: &str,
) -> Option<String> {
    if !valid_name(client)
        || !matches!(op, "issue" | "rotate" | "revoke")
        || !(reason.is_empty() || reason_code(reason))
    {
        return None;
    }
    let trace = match id {
        Some(s) if s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()) => s.to_owned(),
        Some(_) => return None,
        None => uuid::Uuid::new_v4().simple().to_string(),
    };
    storage::record(
        dir,
        client,
        &format!("access_{op}"),
        if id.is_some() { "ok" } else { "started" },
        "write",
        "",
        (reason, &trace),
    )
    .then_some(trace)
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Read,
    Preview,
    Rules,
    Control,
    Camera,
    Manage,
    Delete,
    Events,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Policy {
    pub permissions: Vec<Permission>,
    pub expires_in_days: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub require_reason: bool,
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default)]
    pub rooms: Vec<String>,
    #[serde(default)]
    pub properties: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Grant {
    pub name: String,
    pub digest: String,
    pub issued_at: u64,
    pub expires_at: u64,
    pub policy: Policy,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |v| v.as_secs())
}

pub fn digest(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(64);
    use std::fmt::Write;
    for b in Sha256::digest(bytes) {
        let _ = write!(s, "{b:02x}");
    }
    s
}

impl Grant {
    pub fn valid(&self) -> bool {
        valid_name(&self.name)
            && self.issued_at > 0
            && self.digest.len() == 64
            && self.digest.bytes().all(|c| c.is_ascii_hexdigit())
            && self.policy.valid()
            && self
                .issued_at
                .checked_add(self.policy.expires_in_days as u64 * 86400)
                == Some(self.expires_at)
    }
    pub fn active(&self) -> bool {
        (self.issued_at..self.expires_at).contains(&now())
    }
    pub fn load(dir: &Path, name: &str) -> Option<Self> {
        if !valid_name(name) || !private(dir, true) {
            return None;
        }
        let g: Self = serde_json::from_slice(&read_private(
            &dir.join(format!("{name}.grant.json")),
            32768,
        )?)
        .ok()?;
        (g.name == name && g.valid()).then_some(g)
    }
}

impl Policy {
    fn scoped(&self) -> bool {
        !self.devices.is_empty() || !self.rooms.is_empty() || !self.properties.is_empty()
    }
    pub fn valid(&self) -> bool {
        let subs = |xs: &[String]| {
            xs.len() <= 128
                && xs.iter().all(|s| {
                    !s.trim().is_empty()
                        && s.len() <= 128
                        && s.trim() == s
                        && !s.chars().any(char::is_control)
                })
        };
        (1..=365).contains(&self.expires_in_days)
            && self.permissions.contains(&Permission::Read)
            && self.permissions.len() <= 8
            && (!self.permissions.contains(&Permission::Delete)
                || self.permissions.contains(&Permission::Rules))
            && self
                .permissions
                .iter()
                .enumerate()
                .all(|(i, p)| !self.permissions[..i].contains(p))
            && (!self.scoped()
                || self.permissions.iter().all(|p| {
                    matches!(
                        p,
                        Permission::Control
                            | Permission::Preview
                            | Permission::Read
                            | Permission::Events
                    )
                }))
            && subs(&self.devices)
            && subs(&self.rooms)
            && subs(&self.properties)
            && self.properties.iter().all(|s| {
                s.split_once('/').is_some_and(|(s, i)| {
                    [s, i].iter().all(|k| {
                        k.parse::<u32>()
                            .is_ok_and(|n| n != 0 && n.to_string() == **k)
                    })
                })
            })
            && self.devices.iter().all(|s| {
                s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-:_".contains(&c))
            })
    }
    fn allows(&self, name: &str, args: &Value) -> bool {
        use Permission::*;
        let Ok(contract) = catalog::contract(name) else {
            return false;
        };
        let Some(tool) = name.strip_prefix("mijia_") else {
            return false;
        };
        // No serving credentials, arbitrary RPC, automatic login, settings or
        // shared identity changes are inherited from the deployment bearer.
        match tool {
            "auth" | "disconnect" => false,
            "call_api" => {
                !self.scoped() && args["method"] == "getVarScopeList" && args["params"] == json!({})
            }
            "device_preferences" => self.permissions.contains(&Manage),
            "control" if args.get("automation").is_some() => self.permissions.contains(&Manage),
            "camera_ptz" | "camera_presets" | "calibrate_camera" => {
                self.permissions.contains(&Camera)
            }
            "control" | "climate" => {
                if self.scoped()
                    && (tool != "control"
                        || !args["items"].is_array()
                        || args.get("bridge").is_some())
                {
                    return false;
                }
                self.permissions.contains(&Control)
                    || self.permissions.contains(&Preview)
                        && args.get("execute").is_none_or(|b| b == false)
            }
            "get_devices" | "get_properties" | "get_history" | "status" => true,
            _ if self.scoped() => false,
            _ if !contract.write => true,
            "delete_graph" if args["dryRun"] != true => {
                self.permissions.contains(&Rules) && self.permissions.contains(&Delete)
            }
            "patch_graph" | "put_graph_text" | "update_graph" | "create_graph" | "delete_graph"
            | "toggle_graph" | "graph_draft_commit" => {
                self.permissions.contains(&Rules)
                    || self.permissions.contains(&Preview) && args["dryRun"] == true
            }
            "graph_draft_begin"
            | "graph_draft_append"
            | "graph_draft_edit"
            | "graph_draft_discard"
            | "create_variable"
            | "set_variable"
            | "delete_variable" => self.permissions.contains(&Rules),
            _ => false,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Principal {
    dir: Arc<PathBuf>,
    grant: Option<Arc<Grant>>,
}

impl Principal {
    pub(super) fn owner(dir: &Arc<PathBuf>) -> Self {
        Self {
            dir: dir.clone(),
            grant: None,
        }
    }
    pub(super) fn authenticate(dir: &Arc<PathBuf>, headers: &HeaderMap) -> Option<Self> {
        let mut values = headers.get_all(header::AUTHORIZATION).iter();
        let (scheme, token) = values
            .next()?
            .to_str()
            .ok()?
            .trim()
            .split_once(char::is_whitespace)?;
        if values.next().is_some() || !scheme.eq_ignore_ascii_case("bearer") {
            return None;
        }
        let token = token.trim();
        let (name, key) = token.strip_prefix("mg1.")?.split_once('.')?;
        if key.len() != 64 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let grant = Grant::load(dir, name)?;
        if !grant.active()
            || !bool::from(
                grant
                    .digest
                    .as_bytes()
                    .ct_eq(digest(token.as_bytes()).as_bytes()),
            )
        {
            return None;
        }
        Some(Self {
            dir: dir.clone(),
            grant: Some(Arc::new(grant)),
        })
    }
    pub(super) fn streaming(&self) -> bool {
        self.live()
            && self
                .grant
                .as_ref()
                .is_none_or(|g| g.policy.permissions.contains(&Permission::Events))
    }
    pub(super) fn stream_scope(&self) -> Option<&Policy> {
        self.grant.as_ref().map(|g| &g.policy)
    }
    pub(super) fn actor(&self) -> &str {
        self.grant.as_deref().map_or("owner", |g| g.name.as_str())
    }
    pub(super) fn stream_audit(&self, status: &str) {
        self.audit("event_stream", status, "read", "", ("", ""));
    }
    fn live(&self) -> bool {
        self.grant
            .as_ref()
            .is_none_or(|g| g.active() && Grant::load(&self.dir, &g.name).as_ref() == Some(g))
    }
    fn audit(
        &self,
        name: &str,
        outcome: &str,
        kind: &str,
        subject: &str,
        context: (&str, &str),
    ) -> bool {
        storage::record(
            &self.dir,
            self.actor(),
            name,
            outcome,
            kind,
            subject,
            context,
        )
    }
    pub(crate) fn denied(&self, name: &str) {
        self.audit(
            if catalog::contract(name).is_ok() {
                name
            } else {
                "unknown"
            },
            "denied",
            "unknown",
            "",
            ("", ""),
        );
    }
    pub(crate) async fn call(
        &self,
        ops: &Operations,
        name: &str,
        mut args: Value,
        reason: Option<&Value>,
    ) -> CallToolResult {
        let guard = self
            .grant
            .as_ref()
            .filter(|g| g.policy.scoped())
            .map(|g| &g.policy);
        let denied = || {
            self.denied(name);
            result::error("Error: access denied")
        };
        if !self.live()
            || self
                .grant
                .as_ref()
                .is_some_and(|g| !g.policy.allows(name, &args))
        {
            return denied();
        }
        let Ok(contract) = catalog::contract(name) else {
            return denied();
        };
        if let Some(policy) = guard
            && (!contract.input.is_valid(&args) || !policy.preflight(ops, name, &mut args).await)
        {
            return denied();
        }
        let mutating = contract.mutating(&args);
        let reason = match reason {
            Some(Value::String(code)) if reason_code(code) => code.as_str(),
            None if !mutating || self.grant.as_ref().is_none_or(|g| !g.policy.require_reason) => "",
            _ => return denied(),
        };
        let trace = if mutating {
            uuid::Uuid::new_v4().simple().to_string()
        } else {
            String::new()
        };
        let context = (reason, trace.as_str());
        let kind = if mutating {
            "write"
        } else if contract.write {
            "preview"
        } else {
            "read"
        };
        let subject = storage::subject(name, &args);
        if !self.live() {
            return denied();
        }
        if mutating && !self.audit(name, "started", kind, &subject, context) && self.grant.is_some()
        {
            return result::error("Error: audit unavailable, write refused");
        }
        let mut reply = ops
            .invoke_from(name, args, guard.map(|p| p as &dyn DeviceGuard))
            .await;
        let outcome = if reply.is_error == Some(true) {
            "error"
        } else if reply
            .structured_content
            .as_ref()
            .is_some_and(|v| v["complete"] == false || v["success"] == false)
        {
            "incomplete"
        } else {
            "ok"
        };
        self.audit(name, outcome, kind, &subject, context);
        if let Some(policy) = guard {
            reply = policy.filter(name, reply)
        }
        reply
    }
    pub(super) fn scoped(&self) -> bool {
        self.grant.as_ref().is_some_and(|g| g.policy.scoped())
    }
}

// Neither a valid owner session ID nor another agent's session ID may be
// replayed across principals. Every HTTP method goes through this check.
type Sessions = HashMap<(String, String), (Principal, Arc<Transport>)>;
#[derive(Default)]
pub(super) struct Leases(Mutex<Sessions>);
impl Leases {
    pub(super) fn service(
        &self,
        principal: Principal,
        shared: &Shared,
        path: &str,
    ) -> Option<Arc<Transport>> {
        let g = principal.grant.as_ref()?;
        let key = (g.digest.clone(), path.to_owned());
        let mut active = self.0.lock().ok()?;
        if let Some((owner, t)) = active.get(&key)
            && owner.grant == principal.grant
        {
            return Some(t.clone());
        }
        active.retain(|_, (owner, _)| owner.live());
        if active.len() >= 160 {
            return None;
        }
        let mut handler = if path == "/mcp" {
            shared.handler.clone()
        } else {
            let (_, profile) = crate::profiles::Profile::PATHS
                .into_iter()
                .find(|(p, _)| *p == path)?;
            shared.handler.scoped(profile)
        };
        handler.principal = Some(principal.clone());
        let t = Arc::new(make_transport(
            handler,
            shared.options.hosts.clone(),
            shared.options.idle,
            shared.stop.clone(),
        ));
        active.insert(key, (principal, t.clone()));
        Some(t)
    }
}
