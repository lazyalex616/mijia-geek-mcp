//! Shared local observability. Only measured numeric and boolean fields are
//! archived. A device key is scoped to both the verified hub and the VRF child.
use super::{Arc, Duration, Error, Mutex, Operations, Reader, Result, Value, json};
use mijia_service::samples::{ArchivedPoint, FaultMapping, HistoryQuery};
use std::collections::BTreeMap;
const FIELDS: [(&str, u32, u32); 6] = [
    ("power", 2, 1),
    ("mode", 2, 2),
    ("temperature", 2, 4),
    ("fan", 3, 2),
    ("fault", 2, 3),
    ("roomTemperature", 4, 2),
];
const MINUTE: u64 = 60000;
#[derive(Default)]
pub(super) struct Observations {
    latest: Mutex<BTreeMap<String, Value>>,
    archive_error: std::sync::atomic::AtomicBool,
    // Only report a loss after this process saw a confirmed online state.
    seen_online: Mutex<std::collections::HashSet<String>>,
    cooling: Mutex<BTreeMap<String, (u64, u64, f64, f64)>>,
}
impl Observations {
    fn weak(&self, key: &str, d: &Value, now: u64) -> bool {
        let Ok(mut map) = self.cooling.lock() else {
            return false;
        };
        let Some((room, target)) = d["roomTemperature"]
            .as_f64()
            .zip(d["temperature"].as_f64())
            .filter(|(room, target)| {
                d["power"] == true && d["mode"] == 0 && d["online"] == true && room - target >= 2.0
            })
        else {
            map.remove(key);
            return false;
        };
        let e = map
            .entry(key.to_owned())
            .or_insert((now, now, room, target));
        if now.checked_sub(e.1).is_none_or(|gap| gap > 5 * MINUTE)
            || e.3 != target
            || room <= e.2 - 1.0
        {
            *e = (now, now, room, target)
        }
        e.1 = now;
        now.saturating_sub(e.0) >= 60 * MINUTE
    }
}
// A completed native plan contains per-unit readbacks. Never archive a desired
// value, an unreconciled preflight snapshot or an unrelated unit as a readback.
fn confirmed(reply: &Value, unit: &Value) -> bool {
    if reply["execute"] != true {
        return true;
    }
    if reply["complete"] != true {
        return false;
    }
    let mut seen = false;
    for item in reply
        .get("change")
        .into_iter()
        .chain(reply["changes"].as_array().into_iter().flatten())
        .filter(|c| c["deviceKey"] == unit["deviceKey"])
    {
        let Some(p) = item["property"].as_str() else {
            return false;
        };
        if !matches!(item["status"].as_str(), Some("verified" | "unchanged"))
            || item["readbackTransport"] != "native_miio"
            || item["actual"].is_null()
            || item["actual"] != unit[p]
            || item["actual"] != item["value"]
        {
            return false;
        }
        seen = true;
    }
    seen
}
fn points(reply: &Value, now: u64) -> Vec<ArchivedPoint> {
    let mut rows = vec![];
    if reply["transport"] != "native_miio" || reply["localOnly"] != true {
        return rows;
    }
    for d in reply["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["online"] == true && d["transport"] == "native_miio" && confirmed(reply, d))
    {
        let Some(id) = d["deviceKey"]
            .as_str()
            .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            continue;
        };
        for (name, siid, piid) in FIELDS {
            if !d[name].is_number() && !d[name].is_boolean() {
                continue;
            }
            rows.push(ArchivedPoint {
                did: format!("vrf:{id}"),
                siid,
                piid,
                read_at: now,
                observed_at: None,
                event: false,
                name: Some(name.to_owned()),
                unit: matches!(name, "temperature" | "roomTemperature").then(|| "°C".into()),
                value: d[name].clone(),
                fault_mapping: FaultMapping::None,
            });
        }
    }
    rows
}
fn summarize(mut rows: Vec<ArchivedPoint>, limit: usize) -> Value {
    rows.sort_by_key(|r| r.read_at);
    let stats = super::climate_stats::stats(&rows);
    let mut runtime = 0;
    let mut covered = 0;
    let mut prev = None;
    let mut min: f64 = f64::INFINITY;
    let mut max: f64 = f64::NEG_INFINITY;
    let mut faults = 0;
    let mut data = vec![];
    for p in &rows {
        if p.name.as_deref() == Some("power") {
            if let Some((start, on)) = prev {
                let elapsed = p.read_at.saturating_sub(start);
                if elapsed <= 35 * MINUTE {
                    covered += elapsed;
                    if on {
                        runtime += elapsed
                    }
                }
            }
            prev = p.value.as_bool().map(|v| (p.read_at, v));
        }
        if p.name.as_deref() == Some("fault") && p.value.as_u64().is_some_and(|n| n > 0) {
            faults += 1
        }
        if p.name.as_deref() == Some("roomTemperature")
            && let Some(t) = p.value.as_f64()
        {
            min = min.min(t);
            max = max.max(t)
        }
    }
    for p in rows.iter().rev().take(limit) {
        data.push(json!({"at":p.read_at,"property":p.name,"value":p.value}));
    }
    json!({"transport":"native_miio","stats":stats,"count":rows.len(),"truncated":rows.len()>limit,"items":data,
       "estimatedOnMinutes":runtime/MINUTE,"observedPowerMinutes":covered/MINUTE,
       "roomMin":min.is_finite().then_some(min),"roomMax":max.is_finite().then_some(max),"faultSamples":faults})
}
impl Operations {
    pub(super) async fn record_climate(&self, r: &dyn Reader, reply: &Value) {
        let now = self.clock.millis();
        if reply["transport"] != "native_miio" || reply["localOnly"] != true {
            return;
        }
        if let Ok(mut latest) = self.observations.latest.lock() {
            for d in reply["devices"].as_array().into_iter().flatten() {
                if let Some(key) = d["deviceKey"].as_str() {
                    if !confirmed(reply, d) {
                        latest.remove(key);
                        continue;
                    }
                    let weak = self.observations.weak(key, d, now);
                    latest.insert(
                        key.to_owned(),
                        json!({"at":now,"unit":d,"coolingWeak":weak}),
                    );
                }
            }
        }
        let Some(db) = self.state.archive() else {
            return;
        };
        let rows = points(reply, now);
        if rows.is_empty() {
            return;
        }
        let id = r.identity();
        let failed = !matches!(
            tokio::task::spawn_blocking(move || db.append(id, rows, now)).await,
            Ok(Ok(()))
        );
        self.observations
            .archive_error
            .store(failed, std::sync::atomic::Ordering::Relaxed);
    }
    fn recent_roster(&self, r: &dyn Reader) -> bool {
        let now = self.clock.millis();
        let Some(roster) = r.native_vrf() else {
            return false;
        };
        self.observations.latest.lock().is_ok_and(|cache| {
            roster.units.iter().all(|u| {
                cache
                    .get(&u.device_key(r.identity()))
                    .and_then(|v| v["at"].as_u64())
                    .and_then(|t| now.checked_sub(t))
                    .is_some_and(|gap| gap < MINUTE)
            })
        })
    }
    pub(super) async fn watch_climate(self: Arc<Self>) {
        loop {
            if let Some(r) = self.reader.as_deref()
                && self.native_allowed(r).is_ok()
                && !self.recent_roster(r)
                && let Ok(_turn) = self.native.climate.try_read()
            {
                match mijia_service::control::climate::native(r, &json!({})).await {
                    Ok(reply) => self.record_climate(r, &reply).await,
                    Err(_) => {
                        if let Ok(mut latest) = self.observations.latest.lock() {
                            latest.clear()
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(120)).await;
        }
    }
    async fn ac_history(&self, r: &dyn Reader, args: &Value) -> Result<Value> {
        let roster = r.native_vrf().ok_or(Error::Unavailable("native VRF"))?;
        let name = args["device"]
            .as_str()
            .ok_or(Error::Invalid("VRF device"))?;
        let mut selected = roster
            .units
            .iter()
            .filter(|d| d.name == name || d.name.strip_suffix("空调") == Some(name));
        let unit = selected
            .next()
            .filter(|_| selected.next().is_none())
            .ok_or(Error::Invalid("unknown or ambiguous VRF unit"))?;
        let id = r.identity();
        let mut input = args.clone();
        input["did"] = json!(format!("vrf:{}", unit.device_key(id)));
        let query = HistoryQuery::parse(&input, self.clock.millis())?;
        let limit = args["limit"].as_u64().unwrap_or(48) as usize;
        let db = self
            .state
            .archive()
            .ok_or(Error::Unavailable("history disabled"))?;
        let history = tokio::task::spawn_blocking(move || db.load(id, &query))
            .await
            .map_err(|_| Error::Storage("VRF history"))??;
        let mut result = summarize(history.points, limit);
        result["retentionLimited"] = json!(history.retention_limited);
        result["device"] = json!(unit.name);
        Ok(result)
    }
    async fn room_temperatures(&self) -> Option<Value> {
        let s = self.native.standby()?;
        let request = json!({"category":"temperature-humidity-sensor","properties":["temperature"],"maxAgeSeconds":0});
        let report = s
            .telemetry
            .snapshot(&s.inventory, &s.preferences().await.ok()?, &request, false)
            .await
            .ok()?;
        let mut out = vec![];
        for d in report["devices"].as_array()? {
            let p = &d["properties"][0];
            let value = p["value"].as_f64().filter(|v| {
                (-50.0..=100.0).contains(v)
                    && p["transport"] == "native_mips"
                    && p["source"] == "hub"
                    && p["cached"] != true
                    && p["stale"] != true
            });
            out.push(json!({"name":d["name"],"room":d["roomName"],"temperature":value,"fresh":value.is_some(),"did":d["did"],"siid":p["siid"],"piid":p["piid"]}))
        }
        Some(Value::Array(out))
    }
    async fn inspect_data(&self, args: &Value) -> Result<Value> {
        let section = args["section"].as_str().ok_or(Error::Invalid("section"))?;
        if section == "bridge" {
            return self.bridge_status(args).await;
        }
        let reader = self
            .reader
            .as_deref()
            .ok_or(Error::Unavailable("native access disabled"))?;
        self.native_allowed(reader)?;
        if matches!(section, "journal" | "energy") {
            let db = self
                .state
                .archive()
                .ok_or(Error::Unavailable("history disabled"))?;
            let hub = reader.identity();
            let args = args.clone();
            let now = self.clock.millis();
            let mut page = tokio::task::spawn_blocking(move || db.timeline(hub, &args, now))
                .await
                .map_err(|_| Error::Storage("activity window"))??;
            self.native_allowed(reader)?;
            page["hubKey"] = json!(hub.0.iter().map(|b| format!("{b:02x}")).collect::<String>());
            return Ok(page);
        }
        if section == "network" {
            return reader.fetch(json!({"op":"network_audit"})).await;
        }
        if section == "certDoctor" {
            return reader.fetch(json!({"op":"cert_doctor"})).await;
        }
        if section == "inspect" {
            if args.get("op").is_none() {
                return Err(Error::Invalid("missing automation inspection operation"));
            }
            return self.automation_inspect(args).await;
        }
        if section == "metrics" {
            return self.metrics(args).await;
        }
        if section == "automation" {
            return self.automation_status().await;
        }
        if section == "acHistory" {
            return self.ac_history(reader, args).await;
        }
        if section == "events" {
            if !reader.native_hub() {
                return Err(Error::Unavailable("native events unavailable"));
            }
            let mut page = reader
                .fetch(json!({"op":"signals","cursor":args["cursor"].as_str().unwrap_or("")}))
                .await?;
            let session = self.device_session()?;
            if session.inventory.lease().hub.identity() != Some(reader.identity()) {
                return Err(Error::Replaced);
            }
            let roster = session.inventory.devices(&[]).await?;
            if let Some(items) = page["items"].as_array_mut() {
                items.retain_mut(|item| {
                    let Some(d) = item["did"].as_str().and_then(|id| roster.get(id)) else {
                        return false;
                    };
                    item["name"] = d["name"].clone();
                    true
                });
            }
            self.native_allowed(reader)?;
            return Ok(page);
        }
        let now = self.clock.millis();
        let routes = reader.fetch(json!({"op":"routes"})).await?;
        let mut hub = routes["nativeHub"].clone();
        if let Some(expires) = hub["certificateExpiresAt"].as_u64().filter(|t| *t > 0) {
            hub["remainingSeconds"] = json!(expires.saturating_sub(now / 1000));
            hub["renewalWindowAt"] = json!(expires.saturating_sub(259200));
        }
        if section == "cert" {
            return if hub.is_object() {
                Ok(hub)
            } else {
                Err(Error::Unavailable("native certificate unavailable"))
            };
        }
        if section == "offline" {
            let mut view = json!({"geekConnected":self.connections.active().is_some(),"standbyRoster":self.native.has_roster(),"hub":hub,"hubTransport":routes["hubTransport"],"vrfTransport":routes["vrfTransport"],"boundUnits":reader.native_vrf().map(|r|r.units.len()).unwrap_or(0),"usesGeekForProbe":false});
            if let Some(s) = self.native.standby() {
                if let Ok(mapped) = s.inventory.refresh_devices().await {
                    view["matchedDevices"] = json!(mapped.len());
                    view["onlineConfirmed"] =
                        json!(mapped.values().filter(|v| v["online"] == true).count());
                }
                if let Some(device) = args["device"].as_str() {
                    let prop = args["property"]
                        .as_str()
                        .ok_or(Error::Invalid("property"))?;
                    view["probe"] = s
                        .telemetry
                        .snapshot(
                            &s.inventory,
                            &s.preferences().await?,
                            &json!({"device":device,"properties":[prop],"maxAgeSeconds":0}),
                            false,
                        )
                        .await?;
                }
            } else if args.get("device").is_some() {
                return Err(Error::Unavailable("no trusted local roster"));
            }
            return Ok(view);
        }
        let mut faults = vec![];
        let (excluded, monitored, metering) = self.monitored(reader.identity()).await;
        self.native_allowed(reader)?;
        if metering.iter().any(|d| d["status"] == "fault") {
            faults.push("meter_fault")
        }
        let mut lost = 0usize;
        let mut sensors = Value::Null;
        let mut units = vec![];
        if reader.native_hub() {
            if routes["connected"] != true {
                faults.push("hub_offline")
            } else {
                if section == "health" {
                    sensors = self.room_temperatures().await.unwrap_or(Value::Null);
                    if sensors
                        .as_array()
                        .is_some_and(|a| a.iter().any(|d| d["fresh"] == false))
                    {
                        faults.push("temperature_stale");
                    }
                }
                let mut seen = self
                    .observations
                    .seen_online
                    .lock()
                    .map_err(|_| Error::Unavailable("health baseline"))?;
                for row in routes["devices"].as_array().into_iter().flatten() {
                    if let Some(did) = row["did"].as_str() {
                        if row["online"] == true && seen.len() < 2048 {
                            seen.insert(did.to_string());
                        } else if row["online"] == false
                            && seen.contains(did)
                            && !excluded.contains(did)
                        {
                            lost += 1
                        }
                    }
                }
                if lost > 0 {
                    faults.push("device_offline")
                }
            }
            if hub["renewal"] == "renewal_failed"
                || hub["remainingSeconds"].as_u64().is_some_and(|s| s <= 86400)
            {
                faults.push("certificate")
            }
            if hub["subscriptionsVerified"] == false {
                faults.push("subscriptions")
            }
        }
        let bindings = self.automation_status().await.unwrap_or_default();
        if let Some(roster) = reader.native_vrf() {
            let latest = self
                .observations
                .latest
                .lock()
                .map_err(|_| Error::Unavailable("VRF cache"))?;
            for unit in roster.units {
                let row = latest.get(&unit.device_key(reader.identity()));
                let age = row
                    .and_then(|v| v["at"].as_u64())
                    .and_then(|at| now.checked_sub(at));
                let stale = age.is_none_or(|a| a > 5 * MINUTE);
                let data = row.map(|v| v["unit"].clone()).unwrap_or_default();
                if stale || data["online"] != true {
                    faults.push("vrf_unavailable")
                } else if data["fault"].as_u64().is_some_and(|f| f > 0) {
                    faults.push("vrf_fault")
                }
                let weak = row.is_some_and(|v| v["coolingWeak"] == true) && !stale;
                if weak {
                    faults.push("cooling_weak")
                }
                // A room containing multiple thermometers is ambiguous. Never infer
                // a binding for it. The automation file uses exact property addresses.
                let pinned = bindings["thermometers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|b| b["device"] == unit.name)
                    .map(|b| &b["sensor"]);
                let mut candidates =
                    sensors
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|s| match pinned {
                            Some(p) => ["did", "siid", "piid"]
                                .into_iter()
                                .all(|k| !p[k].is_null() && p[k] == s[k]),
                            None => s["room"] == unit.room,
                        });
                let ext = candidates
                    .next()
                    .filter(|_| candidates.next().is_none())
                    .and_then(|s| s["temperature"].as_f64());
                let delta = ext
                    .zip(data["roomTemperature"].as_f64())
                    .filter(|_| !stale)
                    .map(|(a, b)| ((a - b) * 10.).round() / 10.);
                units.push(json!({"name":unit.name,"ageMs":age,"stale":stale,"reading":data,"externalTemperature":ext,"sensorPinned":pinned.is_some(),"differenceC":delta,"coolingWeak":weak}));
            }
        }
        if self
            .observations
            .archive_error
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            faults.push("archive")
        }
        let automation = self
            .automation_status()
            .await
            .unwrap_or(json!({"mode":"invalid"}));
        if automation["mode"] == "invalid"
            || automation.get("error").is_some()
            || automation["blocked"] == true
        {
            faults.push("automation")
        }
        let metrics = self
            .metrics(&json!({"summaryOnly":true}))
            .await
            .unwrap_or_default();
        if metrics["issues"].as_array().is_some_and(|a| {
            a.iter().any(|v| {
                matches!(
                    v.as_str(),
                    Some("measurements_unavailable" | "device_read_failures")
                )
            })
        }) {
            faults.push("quality");
        }
        faults.sort_unstable();
        faults.dedup();
        Ok(
            json!({"at":now,"monitoring":monitored,"metering":metering,"issues":faults,"metrics":metrics["summary"],"newlyOffline":lost,"thermometers":sensors,"nativeHub":hub,"hubTransport":routes["hubTransport"],
         "vrfTransport":routes["vrfTransport"],"vrf":units,"subscriptions":routes["subscriptions"],
         "geekConnected":self.connections.active().is_some(),"standbyRoster":self.native.has_roster(),
         "automation":automation,"history":self.state.archive().is_some()}),
        )
    }
    pub(super) async fn inspect_local(&self, args: &Value) -> Result<Value> {
        let data = self.inspect_data(args).await?;
        let mut out = super::status(self.connections.as_ref(), args["verify"] == true).await;
        out["local"] = data;
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_verified_readbacks_survive_writes() {
        let d = json!({"deviceKey":"abcdef0123456789abcdef0123456789","online":true,"transport":"native_miio","power":false});
        let mut input = json!({"transport":"native_miio","localOnly":true,"execute":true,"complete":true,"devices":[d],
           "changes":[{"deviceKey":d["deviceKey"],"status":"unchanged","property":"power","value":false,"actual":false,"readbackTransport":"native_miio"}]});
        assert_eq!(points(&input, 1).len(), 1);
        input["changes"][0]["status"] = json!("verified");
        assert_eq!(points(&input, 2).len(), 1);
        input["changes"][0]["actual"] = json!(true);
        assert!(points(&input, 3).is_empty());
        input["changes"][0]["actual"] = json!(false);
        input["complete"] = json!(false);
        assert!(points(&input, 4).is_empty());
    }
    #[test]
    fn weak_cooling_requires_an_unbroken_hour() {
        let s = Observations::default();
        let mut d =
            json!({"online":true,"mode":0,"power":true,"temperature":25,"roomTemperature":29});
        for i in 0..60 {
            assert!(!s.weak("a", &d, i * MINUTE))
        }
        assert!(s.weak("a", &d, 60 * MINUTE));
        d["roomTemperature"] = json!(28);
        assert!(!s.weak("a", &d, 61 * MINUTE));
        assert!(!s.weak("a", &d, 200 * MINUTE));
    }
    #[test]
    fn bounded_duration_omits_gaps_and_writes() {
        let mut input = json!({"transport":"native_miio","localOnly":true,"devices":[{"deviceKey":"abcdef0123456789abcdef0123456789","online":true,"transport":"native_miio","power":true,"roomTemperature":25}]});
        let mut all = vec![];
        for stamp in [1, 6, 60] {
            all.extend(points(&input, stamp * MINUTE));
        }
        let result = summarize(all, 3);
        assert_eq!(result["estimatedOnMinutes"], 5);
        assert_eq!(result["roomMax"], 25.0);
        assert_eq!(result["truncated"], true);
        input["execute"] = json!(true);
        assert!(points(&input, 0).is_empty());
    }
}
