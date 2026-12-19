//! Session-scoped, explicitly read-only observations. The property provider
//! has no command method, credentials or URL accessible through MCP.
use crate::{
    Error, Result, directory,
    inventory::Inventory,
    ports::{Clock, HubIdentity, Operation},
    samples::Samples,
    selection, trace,
};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;

pub trait Reader: Send + Sync {
    fn identity(&self) -> HubIdentity;
    fn fetch(&self, request: Value) -> Operation<'_, Value>;
}

type Key = (String, u64, u64);
type Receiver = watch::Receiver<Option<Arc<Value>>>;
type Sender = watch::Sender<Option<Arc<Value>>>;
const BATCH: usize = 32;

fn key(v: &Value) -> Option<Key> {
    Some((
        v["did"].as_str()?.into(),
        v["siid"].as_u64()?,
        v["piid"].as_u64()?,
    ))
}
fn stamp(v: &Value) -> u64 {
    v["observedAt"]
        .as_u64()
        .or_else(|| v["readAt"].as_u64())
        .unwrap_or(0)
}
fn scalar(v: &Value) -> bool {
    v.is_boolean()
        || v.as_f64().is_some_and(f64::is_finite)
        || v.as_str().is_some_and(|s| s.len() <= 4096)
}
fn failed(code: &str, now: u64) -> Value {
    json!({"error":code,"source":"unavailable","readAt":now,"stale":true})
}

// Some HA sensors expose the translated state label. Only a unique, declared
// description can map it back to a native enum code. Never guess by list index.
fn cached_enum(row: &Value) -> Option<Value> {
    if row["source"] != "ha_cache" || matches!(row["dtype"].as_str(), Some("string" | "hex")) {
        return None;
    }
    let label = row["value"].as_str()?.trim();
    if label.is_empty() {
        return None;
    }
    let mut matches = row["list"].as_array()?.iter().filter(|entry| {
        entry["description"]
            .as_str()
            .is_some_and(|desc| desc.trim().eq_ignore_ascii_case(label))
    });
    let first = matches.next()?.get("value")?;
    if matches.any(|e| e.get("value") != Some(first)) {
        return None;
    }
    Some(first.clone())
}

// A broad home scan should not spend its deadline reading device serial
// numbers and firmware, or exhaust the budget on one device's settings.
// The explicit address list and rule references always keep their original order.
fn focus_state(devices: &mut [Value]) -> usize {
    const NAMES: &[&str] = &[
        "occupancy-status",
        "contact-state",
        "temperature",
        "volume",
        "on",
        "target-temperature",
        "brightness",
        "relative-humidity",
        "color-temperature",
        "battery-level",
        "illumination-degree",
        "motion-state",
        "status",
        "fault",
        "electric-power",
        "power-consumption",
        "mode",
        "fan-level",
        "playing-state",
        "mute",
        "illumination",
        "air-quality",
        "pm2.5-density",
        "co2-density",
        "current-position",
        "water-shortage-status",
        "filter-life-level",
        "no-motion-duration",
    ];
    let mut total = 0;
    for device in devices {
        let Some(props) = device["properties"].as_array_mut() else {
            continue;
        };
        let original = props.len();
        props.retain(|p| {
            p.get("error").is_none()
                && p["serviceName"] != "device-information"
                && !matches!(
                    p["name"].as_str(),
                    Some(
                        "manufacturer"
                            | "model"
                            | "serial-number"
                            | "serial-no"
                            | "firmware-revision"
                            | "name"
                    )
                )
        });
        let rank = |p: &Value| {
            NAMES
                .iter()
                .position(|name| p["name"] == *name)
                .unwrap_or(usize::MAX)
        };
        props.sort_by_key(|p| (p["serviceName"] == "indicator-light", rank(p)));
        if props.iter().any(|p| rank(p) < usize::MAX) {
            props.retain(|p| rank(p) < usize::MAX && p["serviceName"] != "indicator-light");
            props.truncate(5);
        } else {
            props.truncate(1);
        }
        let omitted = original - props.len();
        if props.is_empty() && original > 0 {
            device["error"] = json!("no_state_properties");
        }
        if omitted > 0 {
            device["omittedProperties"] = json!(omitted);
            total += omitted;
        }
    }
    total
}

pub struct Telemetry {
    source: Option<Arc<dyn Reader>>,
    clock: Arc<dyn Clock>,
    samples: Samples,
    flights: Mutex<HashMap<(Key, bool), Receiver>>,
    capacity: tokio::sync::Semaphore,
}

impl Telemetry {
    pub fn new(
        clock: Arc<dyn Clock>,
        source: Option<Arc<dyn Reader>>,
        identity: Option<HubIdentity>,
    ) -> Self {
        Self {
            clock,
            source: source.filter(|r| Some(r.identity()) == identity),
            samples: Samples::default(),
            flights: Mutex::default(),
            capacity: tokio::sync::Semaphore::new(3),
        }
    }

    pub async fn sources(&self, inv: &Inventory, prefs: &Value, args: &Value) -> Result<Value> {
        let list = directory::list(inv, prefs, args).await?;
        let mut devices = list["devices"].as_array().cloned().unwrap_or_default();
        let mut routes = HashMap::new();
        let mut available = false;
        let mut connected = false;
        let mut subscriptions = 0;
        if let Some(reader) = &self.source
            && let Ok(Ok(reply)) =
                tokio::time::timeout(Duration::from_secs(8), reader.fetch(json!({"op":"routes"})))
                    .await
            && let Some(rows) = reply["devices"].as_array()
        {
            available = true;
            connected = reply["connected"] == true;
            subscriptions = reply["subscriptions"].as_u64().unwrap_or(0);
            for d in rows {
                if let Some(id) = d["did"].as_str() {
                    routes.insert(id.to_string(), d.clone());
                }
            }
        }
        let mut readable = 0;
        let mut push = 0;
        let mut mapped = 0;
        for device in &mut devices {
            let route = routes
                .get(device["did"].as_str().unwrap_or(""))
                .unwrap_or(&Value::Null);
            let read = connected && route["hubRead"] == true;
            let events = connected && route["hubPush"] == true;
            let count = route["haProperties"].as_u64().unwrap_or(0);
            readable += usize::from(read);
            push += usize::from(events);
            mapped += usize::from(count > 0);
            device["hubRead"] = json!(read);
            device["hubPush"] = json!(events);
            device["haProperties"] = json!(count);
            device["route"] = json!(if read {
                "hub"
            } else if events {
                "hub_event"
            } else if count > 0 {
                "ha_cache"
            } else {
                "unavailable"
            });
            if let (Some(id), Some(online)) = (device["did"].as_str(), device["online"].as_bool()) {
                self.samples.online(id, online, self.clock.millis());
            }
        }
        Ok(
            json!({"count":devices.len(),"devices":devices,"providerConfigured":self.source.is_some(),
            "providerAvailable":available,"subscriptions":subscriptions,"hubConnected":connected,"localReadDevices":readable,"localPushDevices":push,
            "haMappedDevices":mapped,"cloudReads":false,"strictLocalDefault":true,
            "note":"路由表示接口资格，不能证明某个属性一定有值。中枢授权续期可能需要联网。"}),
        )
    }

    fn normalize(reply: &Value, allow_ha: bool, now: u64) -> Value {
        if let Some(e) = reply["error"].as_str() {
            return failed(
                match e {
                    "timeout" | "device_offline" | "no_local_route" | "unavailable"
                    | "no_value" | "busy" | "not_mapped" | "not_readable" | "unverified_hub"
                    | "unavailable_ha" | "unsupported_format" | "budget_exhausted" => e,
                    _ => "provider_error",
                },
                now,
            );
        }
        if !(matches!(reply["source"].as_str(), Some("hub" | "hub_event"))
            || allow_ha && reply["source"] == "ha_cache")
        {
            return failed("untrusted_source", now);
        }
        if !scalar(&reply["value"]) {
            return failed("invalid_value", now);
        }
        let mut observation = json!({"value":reply["value"],"source":reply["source"],"readAt":now});
        if let Some(t) = reply["observedAt"]
            .as_u64()
            .filter(|t| *t > 0 && *t <= now.saturating_add(5000))
        {
            observation["observedAt"] = json!(t);
        } else if reply["source"] != "hub" {
            return failed("missing_timestamp", now);
        }
        observation
    }

    async fn dispatch(&self, items: Vec<(Key, Sender)>, allow_ha: bool) {
        let mut result = HashMap::new();
        let mut error = "reader_disabled";
        if let Some(source) = &self.source {
            let request = json!({"op":"read","allowHa":allow_ha,"items":items.iter().map(|((did,s,p),_)|json!({"did":did,"siid":s,"piid":p})).collect::<Vec<_>>()});
            let _permit = self.capacity.acquire().await;
            match tokio::time::timeout(Duration::from_secs(14), source.fetch(request)).await {
                Err(_) => error = "timeout",
                Ok(Err(_)) => error = "provider_unavailable",
                Ok(Ok(reply)) => {
                    error = "missing_reply";
                    for v in reply["items"].as_array().into_iter().flatten() {
                        if let Some(k) = key(v) {
                            let value = Self::normalize(v, allow_ha, self.clock.millis());
                            result
                                .entry(k)
                                .and_modify(|entry| {
                                    *entry = failed("duplicate_reply", self.clock.millis())
                                })
                                .or_insert(value);
                        }
                    }
                }
            }
        }
        for (k, tx) in items {
            let value = result
                .remove(&k)
                .unwrap_or_else(|| failed(error, self.clock.millis()));
            tx.send_replace(Some(Arc::new(value)));
        }
    }

    // Requests share the result of a read already in flight. Cancellation drops
    // senders, so another request can make progress without reviving an old task.
    async fn collect(&self, planned: &[Value], args: &Value) -> Result<HashMap<Key, Value>> {
        let allow_ha = args["allowHa"] == true;
        let max_age = args["maxAgeSeconds"].as_u64().unwrap_or(30) * 1000;
        let now = self.clock.millis();
        let mut values = HashMap::new();
        let mut leaders = vec![];
        let mut requests = BTreeMap::new();
        {
            let mut live = self
                .flights
                .lock()
                .map_err(|_| Error::Unavailable("property queue"))?;
            live.retain(|_, rx| rx.has_changed().is_ok() && rx.borrow().is_none());
            for d in planned {
                let Some(did) = d["did"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                if let Some(online) = d["online"].as_bool() {
                    self.samples.online(did, online, now);
                }
                for p in d["properties"].as_array().into_iter().flatten() {
                    let Some(k) = key(p).filter(|_| p.get("error").is_none()) else {
                        continue;
                    };
                    if values.contains_key(&k) || requests.contains_key(&k) {
                        continue;
                    }
                    if d["online"] == false && !allow_ha {
                        values.insert(k, failed("device_offline", now));
                        continue;
                    }
                    if args["refresh"] != true
                        && max_age > 0
                        && let Some(last) = self.samples.latest(&k.0, k.1, k.2)
                        && (allow_ha
                            || matches!(last["source"].as_str(), Some("hub" | "hub_event")))
                        && now.saturating_sub(stamp(&last)) <= max_age
                    {
                        let mut cached = json!({"value":last["value"],"source":last["source"],"readAt":last["readAt"],"cached":true});
                        if let Some(at) = last.get("observedAt") {
                            cached["observedAt"] = at.clone();
                        }
                        values.insert(k, cached);
                        continue;
                    }
                    if live.len() >= 4096 && !live.contains_key(&(k.clone(), allow_ha)) {
                        values.insert(k, failed("busy", now));
                        continue;
                    }
                    let rx = live.entry((k.clone(), allow_ha)).or_insert_with(|| {
                        let (tx, rx) = watch::channel(None);
                        leaders.push((k.clone(), tx));
                        rx
                    });
                    requests.insert(k, rx.clone());
                }
            }
        }
        // Round robin across devices. A large set of slow properties from one
        // device must not occupy every batch ahead of unrelated devices.
        let mut queues = BTreeMap::new();
        for (key, tx) in leaders {
            queues
                .entry(key.0.clone())
                .or_insert_with(std::collections::VecDeque::new)
                .push_back((key, tx));
        }
        let mut batches = vec![];
        let mut batch = Vec::with_capacity(BATCH);
        while !queues.is_empty() {
            queues.retain(|_, queue| {
                if let Some(item) = queue.pop_front() {
                    batch.push(item);
                }
                if batch.len() == BATCH {
                    batches.push(std::mem::take(&mut batch));
                }
                !queue.is_empty()
            })
        }
        if !batch.is_empty() {
            batches.push(batch)
        }
        let work =
            stream::iter(batches).for_each_concurrent(3, |batch| self.dispatch(batch, allow_ha));
        let end = tokio::time::Instant::now() + Duration::from_secs(38);
        let _ = tokio::time::timeout_at(end, work).await;
        for (k, mut rx) in requests {
            if rx.borrow().is_none() {
                let _ = tokio::time::timeout_at(end, rx.changed()).await;
            }
            let v = rx
                .borrow()
                .as_ref()
                .map(|v| v.as_ref().clone())
                .unwrap_or_else(|| failed("budget_exhausted", self.clock.millis()));
            values.insert(k, v);
        }
        Ok(values)
    }

    pub async fn snapshot(
        &self,
        inv: &Inventory,
        prefs: &Value,
        args: &Value,
        save: bool,
    ) -> Result<Value> {
        let mut report = selection::select(inv, prefs, args).await?;
        let mut complete = report["complete"] == true;
        let graph = report.as_object_mut().unwrap().shift_remove("graph");
        if let Some(ref graph) = graph {
            let nodes = graph["nodes"]
                .as_array()
                .ok_or(Error::Protocol("rule nodes"))?;
            let vars = trace::variables(inv, nodes).await?;
            complete &= vars["complete"] == true;
            report["variables"] = vars["variables"].clone();
            report["graphId"] = args["id"].clone();
        }
        if graph.is_none()
            && let Some(scope) = args["variableScope"].as_str()
        {
            match crate::query::variable_list(inv.lease().hub.as_ref(), scope).await {
                Ok(vars) => {
                    report["variables"]=json!(vars.iter().filter(|v|v["id"].as_str().is_some_and(|id|!crate::samples::sensitive(id)))
                        .map(|v|json!({"scope":scope,"id":v["id"],"type":v["type"],"value":v["value"]})).collect::<Vec<_>>());
                }
                Err(_) => {
                    complete = false;
                    report["warnings"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!("variable_scope_unavailable"));
                }
            }
        }
        let focus = graph.is_none()
            && args["allProperties"] != true
            && !args["properties"].is_array()
            && !args["devices"].is_array()
            && (save || args["withReadings"] == true || !args["device"].is_string());
        let devices = report["devices"]
            .as_array_mut()
            .ok_or(Error::Protocol("selection"))?;
        let omitted = if focus { focus_state(devices) } else { 0 };
        complete &= devices.iter().all(|d| d.get("error").is_none());
        for row in devices
            .iter_mut()
            .flat_map(|d| d["properties"].as_array_mut().into_iter().flatten())
        {
            if ["name", "desc"]
                .iter()
                .any(|f| row[*f].as_str().is_some_and(crate::samples::sensitive))
            {
                row["error"] = json!("redacted");
            }
        }
        let values = self.collect(devices, args).await?;
        let now = self.clock.millis();
        let mut seen = HashSet::new();
        let mut stats = [0usize; 4];
        for device in devices.iter_mut() {
            let offline = device["online"] == false;
            for row in device["properties"].as_array_mut().into_iter().flatten() {
                stats[0] += 1;
                if let Some(k) = key(row).filter(|_| row.get("error").is_none())
                    && let Some(v) = values.get(&k)
                {
                    row.as_object_mut()
                        .unwrap()
                        .extend(v.as_object().unwrap().clone());
                    let age = now.saturating_sub(stamp(row));
                    row["ageMs"] = json!(age);
                    let stale = offline
                        || row.get("error").is_some()
                        || age > args["staleSeconds"].as_u64().unwrap_or(300) * 1000;
                    row["stale"] = json!(stale);
                    // A display transformation in HA may have changed the unit or
                    // enum representation. Never use it as a native typed value.
                    if row["source"] == "ha_cache" {
                        row["originVerified"] = json!(false);
                        row["observedAtKind"] = json!("ha_state_updated");
                        if let Some(native) = cached_enum(row) {
                            row["value"] = native;
                            row["mappedFromLabel"] = json!(true);
                        }
                    }
                    if let Some(value) = row.get("value") {
                        let compatible = match row["dtype"].as_str() {
                            Some("bool") => value.is_boolean(),
                            Some("string" | "hex") => value.is_string(),
                            Some("float") => value.is_number(),
                            Some(t) if t.starts_with("int") || t.starts_with("uint") => {
                                value.as_f64().is_some_and(|v| v.fract() == 0.)
                            }
                            _ => false,
                        };
                        if !compatible {
                            row.as_object_mut().unwrap().shift_remove("value");
                            row["error"] = json!("value_type_mismatch");
                            row["stale"] = json!(true);
                        }
                    }
                    if row["cached"] != true && seen.insert(k) {
                        self.samples.observe(row);
                    }
                    if row["cached"] == true {
                        stats[3] += 1;
                    }
                    if let Some(entry) = row["list"]
                        .as_array()
                        .and_then(|items| items.iter().find(|v| v["value"] == row["value"]))
                    {
                        row["label"] = entry["description"].clone();
                    }
                }
                if row.get("error").is_some() || row.get("value").is_none() {
                    stats[2] += 1;
                    complete = false;
                } else if row["stale"] == true {
                    stats[1] += 1;
                    complete = false;
                }
                if let Some(fields) = row.as_object_mut() {
                    fields.shift_remove("list");
                }
            }
        }
        let count = devices.len();
        report["count"] = json!(count);
        report["scope"] = json!(if focus {
            "key_state"
        } else if graph.is_some() {
            "rule"
        } else {
            "selection"
        });
        report["omittedProperties"] = json!(omitted);
        report["complete"] = json!(complete);
        report["readAt"] = json!(now);
        report["summary"] = json!({"requested":stats[0],"fresh":stats[0]-stats[1]-stats[2],"stale":stats[1],"failed":stats[2],"cached":stats[3]});
        let diagnostics = self.samples.diagnostics(&report, args, now);
        report["diagnostics"] = diagnostics;
        if save {
            let id = self.samples.save(&report, now)?;
            report["snapshotId"] = json!(id);
        }
        if args["onlyIssues"] == true {
            let affected: HashSet<_> = ["lowBattery", "issues"]
                .iter()
                .flat_map(|field| {
                    report["diagnostics"][field]
                        .as_array()
                        .into_iter()
                        .flatten()
                })
                .filter_map(|d| d["did"].as_str().map(str::to_owned))
                .collect();
            report["devices"].as_array_mut().unwrap().retain(|d| {
                d.get("error").is_some()
                    || d["online"] != true
                    || d["did"].as_str().is_some_and(|id| affected.contains(id))
                    || d["properties"].as_array().is_some_and(|props| {
                        props
                            .iter()
                            .any(|p| p["stale"] == true || p.get("error").is_some())
                    })
            });
        }
        Ok(report)
    }

    pub fn compare(&self, args: &Value) -> Result<Value> {
        self.samples.compare(args)
    }
    pub fn history(&self, args: &Value) -> Result<Value> {
        self.samples.history(args, self.clock.millis())
    }

    pub async fn events(&self, inventory: &Inventory, cursor: &str) -> Result<String> {
        let reader = self
            .source
            .as_ref()
            .ok_or(Error::Unavailable("property provider"))?;
        let reply = reader.fetch(json!({"op":"events","cursor":cursor})).await?;
        let roster = inventory.devices(&[]).await?;
        let now = self.clock.millis();
        for (did, d) in roster.iter() {
            if let Some(online) = d["online"].as_bool() {
                self.samples.online(did, online, now)
            }
        }
        let items = reply["items"].as_array().ok_or(Error::Protocol("events"))?;
        for v in items.iter().take(1024) {
            let Some((did, siid, piid)) = key(v) else {
                continue;
            };
            let Some(raw) = roster.get(&did) else {
                continue;
            };
            if v["source"] != "hub_event" {
                continue;
            }
            let mut p = Self::normalize(v, false, now);
            if p.get("error").is_some() {
                continue;
            }
            p["did"] = json!(did);
            p["siid"] = json!(siid);
            p["piid"] = json!(piid);
            if let Some(urn) = raw["urn"].as_str()
                && let Some(spec) = inventory.cached_definition(urn).await
                && let Some(prop) = spec["properties"].as_array().and_then(|props| {
                    props
                        .iter()
                        .find(|r| r["siid"] == siid && r["piid"] == piid)
                })
            {
                for name in ["name", "unit", "desc", "dtype", "range"] {
                    if let Some(value) = prop.get(name) {
                        p[name] = value.clone();
                    }
                }
            }
            // An unmapped text event can contain opaque private data.
            if p["value"].is_string() && p.get("name").is_none() {
                continue;
            }
            self.samples.observe(&p);
        }
        reply["cursor"]
            .as_str()
            .filter(|s| s.len() < 100)
            .map(str::to_owned)
            .ok_or(Error::Protocol("event cursor"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broad_queries_prioritize_state_over_static_information() {
        let mut devices = vec![json!({"properties":[
            {"name":"manufacturer","serviceName":"device-information"},
            {"name":"serial-no"},{"name":"firmware-revision"},{"name":"custom-debug"},
            {"name":"brightness"},{"name":"on","serviceName":"indicator-light"},
            {"name":"on","serviceName":"light"}
        ]})];
        assert_eq!(focus_state(&mut devices), 5);
        assert_eq!(devices[0]["properties"][0]["serviceName"], "light");
        assert_eq!(devices[0]["properties"][1]["name"], "brightness");
        assert_eq!(devices[0]["omittedProperties"], 5);
    }

    #[test]
    fn explicit_ha_fallback_only_maps_unambiguous_declared_labels() {
        let mut row = json!({"source":"ha_cache","dtype":"uint8","value":"idle","stale":true,
            "list":[{"value":22,"description":"Busy"},{"value":7,"description":"Idle"}]});
        assert_eq!(cached_enum(&row), Some(json!(7)));
        assert_eq!(row["stale"], true);
        row["source"] = json!("hub");
        assert_eq!(cached_enum(&row), None);
        row["source"] = json!("ha_cache");
        row["value"] = json!("Id");
        assert_eq!(cached_enum(&row), None);
        row["value"] = json!("Idle");
        row["list"][0]["description"] = json!("Idle");
        assert_eq!(cached_enum(&row), None);
    }

    #[test]
    fn strict_local_reads_reject_fallback_and_unknown_sources() {
        let cached = json!({"source":"ha_cache","observedAt":70,"value":0});
        assert_eq!(
            Telemetry::normalize(&cached, false, 100)["error"],
            "untrusted_source"
        );
        assert_eq!(Telemetry::normalize(&cached, true, 100)["value"], 0);
        let cloud = json!({"source":"cloud","observedAt":70,"value":false});
        assert_eq!(
            Telemetry::normalize(&cloud, true, 100)["error"],
            "untrusted_source"
        );
        assert_eq!(
            Telemetry::normalize(&json!({"source":"hub_event","value":false}), false, 100)["error"],
            "missing_timestamp"
        );
    }
}
