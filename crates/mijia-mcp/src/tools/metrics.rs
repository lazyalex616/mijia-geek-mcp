//! Bounded per-hub evidence from tool receipts. Keep device/user labels,
//! raw IDs, property values and arguments out of the persisted document.
//! Durations are whole operations, never inferred individual packet times.
mod collect;
#[cfg(test)]
mod tests;
use super::{Error, Operations, Result, Value, json};
use mijia_service::ports::{Document, HubIdentity};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tokio::sync::Mutex;

const DAY: u64 = 86_400_000;
const MAX_DEVICES: usize = 512;
const MAX_PORTS: usize = 64;
const WRITE_MS: u64 = 60_000;
const INVALID: Error = Error::Storage("device measurements unavailable");
type Index<T> = BTreeMap<String, T>;

#[derive(Default)]
pub(super) struct Metrics {
    last: Mutex<Option<Session>>,
}
struct Session {
    slot: String,
    book: Book,
    flushed: Option<u64>,
    unavailable: bool,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Book {
    devices: Index<Device>,
    total: Counter,
    daily: BTreeMap<u64, Counter>,
    limited: bool,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Device {
    total: Counter,
    daily: BTreeMap<u64, Counter>,
    ports: Index<Port>,
    last_online: Option<bool>,
    last_fault: Option<u64>,
    last_failure: Option<u64>,
    last_seen: u64,
    consecutive_failures: u32,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Port {
    total: Counter,
    last_seen: u64,
    last_eligible: u64,
    last_read: u64,
    last_verified: u64,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Counter {
    calls: u64,
    latency_ms: u64,
    max_latency_ms: u64,
    timeouts: u64,
    failures: u64,
    online_transitions: u64,
    fault_incidents: u64,
    read_samples: u64,
    cached_samples: u64,
    eligible: u64,
    previews: u64,
    verified_writes: u64,
    accepted_actions: u64,
    unchanged: u64,
    denied: u64,
    uncertain: u64,
}
impl Counter {
    fn add(&mut self, c: &Self) {
        macro_rules! bump {($($f:ident),*)=>{$(self.$f=self.$f.saturating_add(c.$f);)*}}
        bump!(
            calls,
            latency_ms,
            timeouts,
            failures,
            online_transitions,
            fault_incidents,
            read_samples,
            cached_samples,
            eligible,
            previews,
            verified_writes,
            accepted_actions,
            unchanged,
            denied,
            uncertain
        );
        self.max_latency_ms = self.max_latency_ms.max(c.max_latency_ms);
    }
    fn view(&self) -> Value {
        let mut row = json!(self);
        row["meanLatencyMs"] = json!(self.latency_ms.checked_div(self.calls));
        row["timeoutPercent"] = json!(
            (self.calls > 0)
                .then(|| ((1000. * self.timeouts as f64 / self.calls as f64).round()) / 10.)
        );
        row
    }
}
fn day(ms: u64) -> u64 {
    ms.saturating_add(8 * 3_600_000) / DAY
}
fn accumulate(days: &mut BTreeMap<u64, Counter>, at: u64, c: &Counter) {
    let d = day(at);
    days.retain(|k, _| *k <= d && d - *k < 7);
    days.entry(d).or_default().add(c);
}
fn trend(days: &BTreeMap<u64, Counter>, at: u64) -> Value {
    let d = day(at);
    Value::Array(
        days.iter()
            .filter(|(k, _)| **k <= d && d - **k < 7)
            .map(|(k, c)| json!({"daysAgo":d-k,"summary":c.view()}))
            .collect(),
    )
}
fn digest(hub: HubIdentity, kind: &str, source: &str) -> String {
    let hash = Sha256::new()
        .chain_update(b"mijia/device-evidence/v1\0")
        .chain_update(hub.0)
        .chain_update(kind.as_bytes())
        .chain_update([0])
        .chain_update(source.as_bytes())
        .finalize();
    format!("{hash:x}")[..32].to_owned()
}
fn key(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
impl Device {
    fn active_fault(&self, now: u64) -> bool {
        self.last_fault
            .and_then(|t| now.checked_sub(t))
            .is_some_and(|age| age < 3_600_000)
    }
    fn view(&self, id: &str, now: u64, detailed: bool) -> Value {
        let mut out = json!({"key":id,"lastSeen":self.last_seen,"summary":self.total.view(),
             "activeFault":self.active_fault(now),"consecutiveFailures":self.consecutive_failures,"portCount":self.ports.len()});
        if detailed {
            out["trend"] = trend(&self.daily, now);
            out["ports"]=Value::Array(self.ports.iter().map(|(port,p)|json!({
                "port":port,"lastEligible":p.last_eligible,"lastRead":p.last_read,
                "lastVerifiedWrite":p.last_verified,"lastSeen":p.last_seen,"summary":p.total.view()
            })).collect());
        }
        out
    }
}

impl Session {
    fn view(
        &self,
        now: u64,
        labels: &Index<String>,
        selected: Option<&str>,
        summary_only: bool,
        durable: bool,
        expected_unreadable: &std::collections::HashSet<String>,
    ) -> Result<Value> {
        let mut out = vec![];
        let mut faults = 0;
        let mut repeated = 0;
        let mut issues = vec![];
        let mut summary = self.book.total.view();
        let mut daily = &self.book.daily;
        for (id, d) in &self.book.devices {
            if selected.is_some_and(|k| k != id) {
                continue;
            }
            if d.active_fault(now) {
                faults += 1
            }
            if !expected_unreadable.contains(id)
                && d.consecutive_failures >= 3
                && d.last_failure
                    .and_then(|at| now.checked_sub(at))
                    .is_some_and(|t| t < 3_600_000)
            {
                repeated += 1
            }
            if selected.is_some() {
                summary = d.total.view();
                daily = &d.daily
            }
            if !summary_only {
                let mut row = d.view(id, now, selected.is_some());
                if let Some(label) = labels.get(id) {
                    row["name"] = json!(label)
                }
                out.push(row)
            }
        }
        if faults > 0 {
            issues.push("device_fault")
        }
        if repeated > 0 {
            issues.push("device_read_failures")
        }
        if self.unavailable {
            issues.push("measurements_unavailable")
        }
        if self.book.limited {
            issues.push("measurements_limited")
        }
        summary["devices"] = json!(if selected.is_some() {
            1
        } else {
            self.book.devices.len()
        });
        summary["activeFaults"] = json!(faults);
        summary["repeatedFailures"] = json!(repeated);
        Ok(
            json!({"summary":summary,"issues":issues,"devices":out,"trend":trend(daily,now),
            "source":"tool_receipts","latencyScope":"whole_call","timeZone":"Asia/Shanghai",
            "persistent":durable&&!self.unavailable,"lastFlushAt":self.flushed}),
        )
    }
}

impl Operations {
    fn metrics_identity(&self) -> Result<HubIdentity> {
        if let Some(r) = self.reader.as_deref() {
            self.native_allowed(r)?;
            return Ok(r.identity());
        }
        self.connections
            .active()
            .filter(|s| s.hub.is_connected())
            .and_then(|s| s.hub.identity())
            .ok_or(Error::Disconnected)
    }
    async fn metric_session(
        &self,
        hub: HubIdentity,
        durable: bool,
    ) -> Result<tokio::sync::MutexGuard<'_, Option<Session>>> {
        let mut lock = self.metrics.last.lock().await;
        let slot = digest(hub, "scope", "");
        if lock.as_ref().is_none_or(|s| s.slot != slot) {
            let mut book = Book::default();
            let mut flushed = None;
            if durable {
                let doc = self.state.read(Document::Measurements).await?;
                if !doc.is_object() {
                    return Err(INVALID);
                }
                if let Some(record) = doc.get(&slot) {
                    if record["version"] != 1 {
                        return Err(INVALID);
                    }
                    book = serde_json::from_value(record["book"].clone()).map_err(|_| INVALID)?;
                    if book.devices.len() > MAX_DEVICES
                        || book.devices.iter().any(|(k, d)| {
                            !key(k)
                                || d.ports.len() > MAX_PORTS
                                || d.ports.keys().any(|p| !collect::valid_port(p))
                        })
                    {
                        return Err(INVALID);
                    }
                    flushed = record["at"].as_u64();
                }
            }
            *lock = Some(Session {
                slot,
                book,
                flushed,
                unavailable: false,
            });
        }
        Ok(lock)
    }
    pub(super) async fn record_metrics(
        &self,
        name: &str,
        args: &Value,
        reply: &Value,
        latency_ms: u64,
    ) {
        if !collect::accepted(name, args) {
            return;
        }
        let Ok(hub) = self.metrics_identity() else {
            return;
        };
        let now = self.clock.millis();
        let durable = self.state.archive().is_some();
        let Ok(mut lock) = self.metric_session(hub, durable).await else {
            return;
        };
        let Some(state) = lock.as_mut() else { return };
        if self.metrics_identity().ok() != Some(hub) {
            return;
        }
        let urgent = state.book.observe(hub, name, args, reply, latency_ms, now);
        if !durable
            || (!urgent
                && state
                    .flushed
                    .is_some_and(|at| now.checked_sub(at).is_some_and(|n| n < WRITE_MS)))
        {
            return;
        }
        let slot = state.slot.clone();
        let body = json!({"version":1,"at":now,"book":state.book});
        let result = self
            .state
            .update(
                Document::Measurements,
                Box::new(move |doc| {
                    let map = doc.as_object_mut().ok_or(INVALID)?;
                    if map.len() >= 4 && !map.contains_key(&slot) {
                        return Err(INVALID);
                    }
                    map.insert(slot, body);
                    Ok(Value::Null)
                }),
            )
            .await;
        state.flushed = Some(now);
        state.unavailable = result.is_err();
    }
    pub(super) async fn metrics(&self, args: &Value) -> Result<Value> {
        let hub = self.metrics_identity()?;
        let summary_only = args["summaryOnly"] == true;
        let token = args["device"].as_str();
        let mut labels = Index::new();
        let mut ids = vec![];
        let policy = self.monitoring.rules(Some(hub));
        let mut expected = std::collections::HashSet::new();
        if !summary_only || token.is_some() || !policy.is_empty() {
            if let Ok(s) = self.device_session()
                && s.inventory.lease().hub.identity() == Some(hub)
                && let Ok(all) = s.inventory.devices(&[]).await
            {
                for (did, d) in all.iter() {
                    let id = digest(hub, "hub", did);
                    if let Some((model, kind)) = policy.get(did)
                        && d["model"] == *model
                        && (kind == "event_only" || d["online"] == false)
                    {
                        expected.insert(id.clone());
                    }
                    if token.is_some_and(|n| {
                        n == did || d["name"] == n || n.strip_prefix("did:") == Some(did)
                    }) {
                        ids.push(id.clone())
                    }
                    if let Some(label) = d["name"].as_str() {
                        labels.insert(id, label.to_owned());
                    }
                }
            }
            if let Some(r) = self.reader.as_ref().and_then(|v| v.native_vrf()) {
                for u in r.units {
                    let id = digest(hub, "vrf", &u.device_key(hub));
                    if token.is_some_and(|t| u.name == t || u.name.strip_suffix("空调") == Some(t))
                    {
                        ids.push(id.clone())
                    }
                    labels.insert(id, u.name);
                }
            }
        }
        let durable = self.state.archive().is_some();
        let lock = self.metric_session(hub, durable).await?;
        let s = lock.as_ref().ok_or(INVALID)?;
        if self.metrics_identity()? != hub {
            return Err(Error::Replaced);
        }
        if let Some(t) = token {
            for id in [t.to_owned(), digest(hub, "bridge", t)] {
                if s.book.devices.contains_key(&id) {
                    ids.push(id)
                }
            }
            ids.sort();
            ids.dedup();
            if ids.len() != 1 || !s.book.devices.contains_key(&ids[0]) {
                return Err(Error::Invalid("unknown, ambiguous or unobserved device"));
            }
        }
        s.view(
            self.clock.millis(),
            &labels,
            ids.first().map(String::as_str),
            summary_only,
            durable,
            &expected,
        )
    }
}
