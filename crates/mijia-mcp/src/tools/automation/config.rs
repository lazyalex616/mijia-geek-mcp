//! This is an installation policy. Tool calls cannot supply or mutate it.
use mijia_rules::{GraphId, VariableId};
use mijia_service::control::Address;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, io::Read, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    pub hub_did: String,
    #[serde(default)]
    pub mode: Mode,
    pub presets: Vec<Preset>,
    pub rules: Vec<Rule>,
    #[serde(default = "poll")]
    pub poll_seconds: u64,
    #[serde(default = "hold")]
    pub manual_seconds: u64,
}
fn poll() -> u64 {
    15
}
fn hold() -> u64 {
    900
}
fn cooldown() -> u64 {
    600
}
fn expiry() -> u64 {
    60
}

#[derive(Deserialize, Serialize, Default, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    #[default]
    Preview,
    Execute,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Preset {
    pub id: String,
    pub steps: Vec<Step>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Step {
    pub device: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_key: Option<String>,
    pub property: String,
    pub value: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rule {
    pub id: String,
    pub preset: String,
    pub trigger: Option<Trigger>,
    pub signal: Option<Signal>,
    #[serde(default)]
    pub conditions: Vec<Condition>,
    #[serde(default)]
    pub duration_seconds: u64,
    #[serde(default = "cooldown")]
    pub cooldown_seconds: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Trigger {
    pub graph: GraphId,
    pub variable: VariableId,
    pub feedback: Option<VariableId>,
    #[serde(default = "expiry")]
    pub max_age_seconds: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Signal {
    pub did: String,
    pub siid: u32,
    pub eiid: u32,
    #[serde(default = "expiry")]
    pub max_age_seconds: u64,
}
impl Rule {
    pub fn pulse_age(&self) -> Option<u64> {
        self.trigger
            .as_ref()
            .map(|t| t.max_age_seconds)
            .or_else(|| self.signal.as_ref().map(|s| s.max_age_seconds))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Condition {
    pub sensor: Option<Address>,
    pub device: Option<String>,
    pub property: Option<String>,
    /// Sensor temperature minus the indoor unit's own roomTemperature.
    pub subtract_room: Option<String>,
    pub op: Comparison,
    pub value: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Comparison {
    Eq,
    Gt,
    Lt,
    Ge,
    Le,
}

fn text(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.trim() == s && !s.chars().any(char::is_control)
}

impl Step {
    fn valid(&self, mode: Mode) -> bool {
        text(&self.device)
            && (mode == Mode::Preview || self.device_key.is_some())
            && self
                .device_key
                .as_ref()
                .is_none_or(|k| k.len() == 32 && k.bytes().all(|b| b.is_ascii_hexdigit()))
            && match self.property.as_str() {
                "power" => self.value.is_boolean(),
                "temperature" => matches!(self.value.as_u64(), Some(16..=32)),
                "mode" | "fan" => matches!(self.value.as_u64(), Some(0..=3)),
                _ => false,
            }
    }
}

impl Condition {
    fn valid(&self) -> bool {
        let numeric = self.value.as_f64().is_some_and(f64::is_finite);
        if !(numeric || (matches!(self.op, Comparison::Eq) && self.value.is_boolean())) {
            return false;
        }
        match (&self.sensor, &self.device, self.property.as_deref()) {
            (Some(a @ Address::Property { did, .. }), None, None) => {
                a.valid()
                    && !did.starts_with("proxy.")
                    && self
                        .subtract_room
                        .as_ref()
                        .is_none_or(|s| text(s) && numeric)
            }
            (None, Some(d), Some(p)) => {
                text(d)
                    && self.subtract_room.is_none()
                    && matches!(
                        p,
                        "power" | "roomTemperature" | "temperature" | "mode" | "fan" | "fault"
                    )
            }
            _ => false,
        }
    }
}

impl Policy {
    pub fn valid(&self, trusted: &str) -> bool {
        let mut presets = HashSet::new();
        let mut rules = HashSet::new();
        let mut vars = HashSet::new();
        let mut total = 0;
        self.hub_did == trusted
            && !trusted.is_empty()
            && trusted.bytes().all(|c| c.is_ascii_digit())
            && (3..=60).contains(&self.poll_seconds)
            && (60..=86400).contains(&self.manual_seconds)
            && (1..=24).contains(&self.presets.len())
            && self.rules.len() <= 24
            && (self.mode == Mode::Preview || !self.rules.is_empty())
            && self.presets.iter().all(|p| {
                let mut pairs = HashSet::new();
                text(&p.id)
                    && presets.insert(p.id.as_str())
                    && (1..=20).contains(&p.steps.len())
                    && p.steps
                        .iter()
                        .all(|s| s.valid(self.mode) && pairs.insert((&s.device, &s.property)))
            })
            && self.rules.iter().all(|r| {
                total += r.conditions.len();
                text(&r.id)
                    && rules.insert(&r.id)
                    && presets.contains(r.preset.as_str())
                    && (r.pulse_age().is_some() || !r.conditions.is_empty())
                    && r.signal.as_ref().is_none_or(|s| {
                        r.trigger.is_none()
                            && s.siid > 0
                            && s.eiid > 0
                            && text(&s.did)
                            && !s.did.starts_with("proxy.")
                            && (self.poll_seconds..=300).contains(&s.max_age_seconds)
                    })
                    && (r.duration_seconds == 0 || !r.conditions.is_empty())
                    && r.duration_seconds <= 86400
                    && (60..=86400).contains(&r.cooldown_seconds)
                    && total <= 32
                    && r.conditions.iter().all(Condition::valid)
                    && r.trigger.as_ref().is_none_or(|t| {
                        text(t.graph.as_str())
                            && text(t.variable.as_str())
                            && (self.poll_seconds..=300).contains(&t.max_age_seconds)
                            && vars.insert((&t.graph, &t.variable))
                            && t.feedback
                                .as_ref()
                                .is_none_or(|f| text(f.as_str()) && vars.insert((&t.graph, f)))
                    })
            })
    }
    pub fn load(path: &Path, trusted: &str) -> Option<Self> {
        const LIMIT: u64 = 65536;
        let m = path.symlink_metadata().ok()?;
        if !path.is_absolute() || !m.is_file() || m.len() > LIMIT {
            return None;
        }
        let f = std::fs::File::open(path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let opened = f.metadata().ok()?;
            if opened.mode() & 0o077 != 0 || opened.ino() != m.ino() || opened.dev() != m.dev() {
                return None;
            }
        }
        let mut bytes = Vec::new();
        f.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > LIMIT {
            return None;
        }
        let policy: Self = serde_json::from_slice(&bytes).ok()?;
        policy.valid(trusted).then_some(policy)
    }
}
