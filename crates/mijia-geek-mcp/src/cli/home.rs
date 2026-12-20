//! Local CLI reports use the authenticated service. Unknown evidence remains unknown.
use super::{Error, Result, Tools, Value, analyze, control, json};
use std::{collections::BTreeMap, path::Path, time::Instant};

pub(super) fn file_value(path: &Value) -> Result<Value> {
    let raw = control::load(
        Path::new(path.as_str().ok_or(Error::Invalid("file"))?),
        false,
    )
    .map_err(Error::Invalid)?;
    serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|_| Error::Invalid("UTF-8 JSON file"))
}
pub(super) async fn status(client: &dyn Tools, args: Value) -> Result<Value> {
    client
        .call("mijia_status", args)
        .await?
        .get_mut("local")
        .filter(|v| v.is_object())
        .map(Value::take)
        .ok_or(Error::Protocol("missing local status"))
}
pub(super) fn ble(raw: Value) -> Result<Value> {
    const BAD: Error = Error::Invalid("local BLE observation format");
    if raw["source"] != "local_ble"
        || raw["version"] != 1
        || !matches!(raw["mode"].as_str(), Some("stdin" | "listen" | "self-test"))
    {
        return Err(BAD);
    }
    let items = raw["items"]
        .as_array()
        .filter(|a| a.len() <= 1024)
        .ok_or(BAD)?;
    let mut rows = vec![];
    for i in items {
        let name = i["device"]
            .as_str()
            .filter(|s| s.len() <= 128 && !s.chars().any(char::is_control))
            .ok_or(BAD)?;
        if i["source"] != "local_ble"
            || !i["observedAt"].is_u64()
            || !matches!(
                i["property"].as_str(),
                Some("temperature" | "humidity" | "battery" | "contact" | "motion")
            )
            || !(i["value"].is_number() || i["value"].is_boolean())
        {
            return Err(BAD);
        }
        rows.push(
            json!({"device":name,"property":i["property"],"value":i["value"],"at":i["observedAt"]}),
        )
    }
    Ok(
        json!({"source":"local_ble","mode":raw["mode"],"readOnly":true,"items":rows,"verifiedByServer":false}),
    )
}
const DAY_MINUTES: u64 = 1440;

fn interval(minutes: u64) -> &'static str {
    if minutes <= 2 * DAY_MINUTES {
        "hour"
    } else if minutes <= 90 * DAY_MINUTES {
        "day"
    } else {
        "month"
    }
}

// Statistics in the service are computed on the entire retained series,
// before raw-reading and bucket display limits. Keep the prior CLI indexing.
fn history_metrics(mut report: Value) -> Result<Value> {
    let mut indexed = json!({});
    let props = report["properties"]
        .as_array_mut()
        .ok_or(Error::Protocol("missing property statistics"))?;
    for p in props {
        let key = format!(
            "{}/{} {}",
            p["siid"],
            p["piid"],
            p["name"].as_str().unwrap_or("")
        );
        if !p.is_object()
            || !p["siid"].is_u64()
            || !p["piid"].is_u64()
            || indexed.get(&key).is_some()
        {
            return Err(Error::Protocol("invalid property statistics"));
        }
        let mut metrics = p.take();
        for (new, old) in [
            ("samples", "valid"),
            ("sampleMean", "mean"),
            ("observedChanges", "changes"),
        ] {
            if let Some(v) = metrics.get(old) {
                metrics[new] = v.clone();
            }
        }
        let times = &metrics["estimatedDurationsMs"];
        if times["on"].is_u64() || times["off"].is_u64() {
            let on = times["on"].as_u64().unwrap_or(0);
            let off = times["off"].as_u64().unwrap_or(0);
            metrics["observedOnMs"] = json!(on);
            metrics["coveredBoolMs"] = json!(on.saturating_add(off));
        }
        let trend = metrics["batteryTrend"].clone();
        if trend["lowAtLastSample"].is_boolean() {
            metrics["lowBattery"] = trend["lowAtLastSample"].clone();
        }
        // Never project a replacement, a gap with bad readings, or less than
        // one week of supporting evidence into a remaining-life estimate.
        if let Some(rate) = trend["dailyDrop"].as_f64().filter(|n| *n > 0.)
            && let Some(latest) = trend["latest"].as_f64().filter(|v| *v > 20. && *v <= 100.)
            && metrics["valid"].as_u64().is_some_and(|n| n >= 8)
            && metrics["firstAt"]
                .as_u64()
                .zip(trend["lastValidAt"].as_u64())
                .is_some_and(|(a, b)| b.saturating_sub(a) >= 7 * 86400000)
            && metrics["mixedUnits"] == false
            && metrics["suspectSamples"] == 0
            && metrics["errors"] == 0
            && metrics["stale"] == 0
            && trend["possibleReplacements"] == 0
        {
            metrics["linearEstimateDaysTo20"] = json!(((latest - 20.) / rate).round());
        }
        indexed[key] = metrics;
    }
    report["properties"] = indexed;
    if let Some(obj) = report.as_object_mut() {
        obj.shift_remove("readings");
        obj.shift_remove("count");
    }
    Ok(report)
}

fn environmental(p: &Value) -> bool {
    matches!(
        p["name"].as_str(),
        Some(
            "temperature"
                | "relative-humidity"
                | "humidity"
                | "illumination"
                | "illumination-degree"
                | "pm2.5-density"
                | "co2-density"
                | "air-quality"
                | "occupancy-status"
        )
    )
}

fn environment_series(mut report: Value) -> Result<Value> {
    let mut data = json!({});
    for key in [
        "sampledFrom",
        "sampledTo",
        "retentionLimited",
        "truncated",
        "archiveUnavailable",
        "historySource",
        "complete",
    ] {
        if let Some(v) = report.get(key) {
            data[key] = v.clone();
        }
    }
    let properties = report["properties"]
        .as_array_mut()
        .ok_or(Error::Protocol("missing history properties"))?;
    properties.retain(environmental);
    if properties.is_empty() {
        data["complete"] = json!(false);
    }
    data["properties"] = report["properties"].take();
    let buckets = report["buckets"]["items"]
        .as_array_mut()
        .ok_or(Error::Protocol("missing daily buckets"))?;
    buckets.retain(environmental);
    data["buckets"] = report["buckets"].take();
    data["buckets"]["count"] = json!(data["buckets"]["items"].as_array().map(Vec::len));
    Ok(data)
}

async fn room_history(client: &dyn Tools, room: Option<&str>, minutes: u64) -> Result<Value> {
    if ![7, 30, 90].contains(&(minutes / DAY_MINUTES)) || !minutes.is_multiple_of(DAY_MINUTES) {
        return Err(Error::Invalid("room environment --days 7|30|90"));
    }
    let mut filter = json!({"category":"环境","response_format":"json"});
    if let Some(name) = room {
        filter["room"] = json!(name);
    }
    let roster = client.call("mijia_get_devices", filter).await?;
    let devices = roster["devices"]
        .as_array()
        .ok_or(Error::Protocol("missing room roster"))?;
    let mut groups = BTreeMap::<&str, Vec<Value>>::new();
    let mut complete = !devices.is_empty()
        && roster["truncated"] != true
        && roster["unresolved"].as_array().is_none_or(Vec::is_empty);
    let mut scanned = 0;
    // Bound work for a whole-home query. Missing devices and days are never
    // filled with zeros. A single per-device history failure stays visible.
    for d in devices.iter().take(64) {
        let name = d["roomName"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("未分组");
        if room.is_some_and(|n| n != name) {
            complete = false;
            continue;
        }
        let mut series = if let Some(id) = d["did"].as_str() {
            client
                .call(
                    "mijia_get_history",
                    json!({"did":id,"minutes":minutes,"bucket":"day"}),
                )
                .await
                .and_then(environment_series)
                .unwrap_or_else(|_| json!({"complete":false,"unavailable":true}))
        } else {
            json!({"complete":false,"unavailable":true})
        };
        complete &= series["complete"] == true;
        series["device"] = d["name"].clone();
        groups.entry(name).or_default().push(series);
        scanned += 1;
    }
    let truncated = devices.len() > 64 || roster["truncated"] == true;
    let rooms = groups
        .into_iter()
        .map(|(name, rows)| json!({"room":name,"sensors":rows}))
        .collect::<Vec<_>>();
    Ok(
        json!({"rooms":rooms,"days":minutes/DAY_MINUTES,"interval":"day","scanned":scanned,"truncated":truncated,
        "complete":complete&&!truncated,"observationsOnly":true,"readOnly":true,
        "scope":"environment sensor history by current room; empty periods omitted"}),
    )
}

fn route_advice(data: &Value, simulate: bool) -> Value {
    let routes = &data["offline"];
    let hub = &routes["hub"];
    let native = routes["hubTransport"] == "native_mips";
    let expired = hub["certificateWarning"] == "expired" || hub["remainingSeconds"] == 0;
    let vrf = routes["vrfTransport"] == "native_miio"
        && routes["boundUnits"].as_u64().is_some_and(|n| n > 0);
    let geek = data["session"]["connected"] == true && data["session"]["responsive"] == true;
    let mut steps = vec![];
    let state = if !native {
        steps.push("未确认中枢直连，先检查 mijia sources 和本机证书配置。");
        "unverified"
    } else if expired || simulate {
        steps.push("将证书直连视为不可用。先用 mijia cert doctor 检查有效期、续签来源和权限。");
        if hub["issuanceAllowedByPolicy"] == false {
            steps.push("当前网络策略不允许签发，保持策略并按离线流程导入已授权证书。");
        }
        "certificate_expired"
    } else if hub["connection"] != "ready" {
        steps.push("中枢连接未就绪。检查局域网发现、地址和证书，避免重复登录。");
        "not_ready"
    } else {
        if hub["subscriptionsVerified"] != true {
            steps.push("中枢连接已建立，订阅尚未核实，暂不依赖事件触发。");
        }
        steps.push("优先从本地中枢读取，按 mijia routes 逐设备核对可用通道。");
        "connected"
    };
    if vrf {
        steps.push("已配置独立空调网关。先用 mijia ac comfort 核对在线状态，再决定是否操作。");
    }
    if geek {
        steps.push("极客版会话有响应。可复用它检查规则，备用控制限已配置的映射。");
    } else {
        steps.push("未确认极客版会话可用。先检查 mijia status，避免重复登录。");
    }
    json!({"simulation":simulate,"assumedExpired":simulate,"hub":state,"nativeVrfConfigured":vrf,
        "geekSessionResponsive":geek,"steps":steps,"readOnly":true,
        "certificateChanged":false,"renewalRequested":false,"automaticFailover":false})
}
fn occupancy(devices: &[Value]) -> Value {
    let mut signals = Vec::new();
    let mut occupied = false;
    let mut unknown = false;
    for d in devices {
        let sample = d["properties"]
            .as_array()
            .and_then(|ps| ps.iter().find(|p| p["name"] == "occupancy-status"));
        let p = sample.unwrap_or(&Value::Null);
        let active = if d["online"] != false
            && p["stale"] != true
            && p.get("error").is_none()
            && matches!(p["source"].as_str(), Some("hub" | "hub_event"))
        {
            match p["label"].as_str() {
                Some("Has One" | "有人") => Some(true),
                Some("No One" | "无人") => Some(false),
                _ => p["value"].as_bool(),
            }
        } else {
            None
        };
        occupied |= active == Some(true);
        unknown |= active.is_none();
        signals.push(json!({"name":d["name"],"present":active,"readAt":p["readAt"],"observedAt":p["observedAt"]}));
    }
    let state = if occupied {
        "present"
    } else if unknown || signals.is_empty() {
        "unknown"
    } else {
        "no_presence_reported"
    };
    json!({"state":state,"signals":signals,"safeForAutoOff":false})
}
fn recent_presence(history: &Value, now: u64) -> Option<&'static str> {
    // Absence needs uninterrupted measurements. Motion alone cannot establish it.
    let mut seen = Vec::new();
    for row in history["readings"].as_array()? {
        let t = row["observedAt"]
            .as_u64()
            .or_else(|| row["readAt"].as_u64())?;
        if t > now || row["name"] != "occupancy-status" {
            return None;
        }
        let present = match row["value"].as_u64() {
            Some(0) => false,
            Some(1) => true,
            _ => row["value"].as_bool()?,
        };
        seen.push((t, present));
    }
    seen.sort_unstable();
    if seen.iter().rev().any(|(t, b)| *b && now - t <= 180_000) {
        return Some("recent_activity");
    }
    if seen.last().is_none_or(|(t, _)| now - t > 300_000) {
        return None;
    }
    let mut last = now;
    for &(t, active) in seen.iter().rev() {
        if active || last - t > 300_000 {
            break;
        }
        if now - t >= 900_000 {
            return Some("sustained_no_presence");
        }
        last = t
    }
    None
}
async fn rooms(client: &dyn Tools, room: Option<&str>) -> Result<Value> {
    let mut req =
        json!({"category":"occupancy-sensor","properties":["occupancy-status"],"maxAgeSeconds":0});
    if let Some(name) = room {
        req["room"] = json!(name);
    }
    let current = client.call("mijia_get_properties", req).await;
    let h = status(client, json!({"section":"health"})).await?;
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    if let Ok(ref v) = current {
        for d in v["devices"].as_array().into_iter().flatten() {
            groups
                .entry(d["roomName"].as_str().unwrap_or("unknown").into())
                .or_default()
                .push(d.clone());
        }
    }
    for unit in h["vrf"].as_array().into_iter().flatten() {
        if let Some(n) = unit["reading"]["roomName"].as_str() {
            groups.entry(n.into()).or_default();
        }
    }
    if let Some(n) = room {
        groups.entry(n.into()).or_default();
    }
    let mut data = vec![];
    for (name, devices) in groups {
        if room.is_some_and(|n| n != name) {
            continue;
        }
        let units = h["vrf"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["reading"]["roomName"] == name)
            .collect::<Vec<_>>();
        let mut presence = occupancy(&devices);
        if presence["state"] == "no_presence_reported" && devices.len() <= 16 {
            let mut sustained = true;
            for d in &devices {
                let p = &d["properties"][0];
                if p["name"] != "occupancy-status"
                    || !matches!(p["label"].as_str(), Some("No One" | "无人"))
                {
                    sustained = false;
                    continue;
                }
                let request = json!({"did":d["did"],"siid":p["siid"],"piid":p["piid"],"minutes":20,"limit":100});
                let samples = client
                    .call("mijia_get_history", request)
                    .await
                    .unwrap_or_default();
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;
                match recent_presence(&samples, now) {
                    Some("sustained_no_presence") => {}
                    Some("recent_activity") => {
                        presence["state"] = json!("recent_activity");
                        sustained = false;
                        break;
                    }
                    _ => sustained = false,
                }
            }
            if sustained {
                presence["state"] = json!("sustained_no_presence");
            }
        }
        data.push(json!({"room":name,"presence":presence,"vrf":units}))
    }
    Ok(
        json!({"rooms":data,"sensorReadAvailable":current.is_ok(),"basis":"gateway room assignment; unknown never implies vacant"}),
    )
}
// Keep each unit and timestamp separate. An air conditioner inlet and an
// external thermometer in the same room do not measure the same thing.
fn local_reading(device: &Value, property: &Value) -> bool {
    device["online"] != false
        && device["error"].is_null()
        && property["stale"] == false
        && property["error"].is_null()
        && matches!(property["source"].as_str(), Some("hub" | "hub_event"))
        && property["readAt"].is_u64()
}

fn room_environment(room: Option<&str>, snapshot: &Value, health: &Value) -> Value {
    let mut groups = BTreeMap::<&str, Vec<&Value>>::new();
    for d in snapshot["devices"].as_array().into_iter().flatten() {
        groups
            .entry(
                d["roomName"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("未分组"),
            )
            .or_default()
            .push(d);
    }
    for unit in health["vrf"].as_array().into_iter().flatten() {
        if let Some(name) = unit["reading"]["roomName"].as_str() {
            groups.entry(name).or_default();
        }
    }
    if let Some(n) = room {
        groups.entry(n).or_default();
    }
    let mut data = Vec::new();
    for (name, devices) in groups {
        if room.is_some_and(|n| n != name) {
            continue;
        }
        let mut readings = vec![];
        let mut presence = vec![];
        let mut unknown = 0;
        for d in devices {
            if !d["error"].is_null() || !d["properties"].is_array() {
                unknown += 1;
            }
            let mut occupancy_sensor = d["category"] == "occupancy-sensor";
            for p in d["properties"].as_array().into_iter().flatten() {
                if p["name"] == "occupancy-status" {
                    occupancy_sensor = true;
                    continue;
                }
                if !matches!(
                    p["name"].as_str(),
                    Some(
                        "temperature"
                            | "relative-humidity"
                            | "humidity"
                            | "illumination"
                            | "illumination-degree"
                            | "pm2.5-density"
                            | "co2-density"
                            | "air-quality"
                    )
                ) {
                    continue;
                }
                let available = local_reading(d, p) && p["value"].is_number();
                unknown += usize::from(!available);
                readings.push(json!({"device":d["name"],"property":p["name"],"unit":p["unit"],
                    "value":available.then_some(&p["value"]),"source":p["source"],"available":available,
                    "readAt":p["readAt"],"observedAt":p["observedAt"]}));
            }
            if occupancy_sensor {
                let mut sensor = d.clone();
                if let Some(props) = sensor["properties"].as_array_mut() {
                    for p in props {
                        if p["name"] == "occupancy-status" && !local_reading(d, p) {
                            p["stale"] = json!(true);
                        }
                    }
                }
                presence.push(sensor);
            }
        }
        for unit in health["vrf"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|u| u["reading"]["roomName"] == name)
        {
            let value = &unit["reading"]["roomTemperature"];
            let available = unit["stale"] == false
                && unit["reading"]["online"] == true
                && unit["ageMs"].as_u64().is_some_and(|age| age <= 300000)
                && value.is_number();
            unknown += usize::from(!available);
            readings.push(json!({"device":unit["name"],"property":"roomTemperature","source":"vrf","unit":"°C",
                "value":available.then_some(value),"ageMs":unit["ageMs"],"available":available}));
        }
        data.push(json!({"room":name,"readings":readings,"unknownMeasurements":unknown,"presence":occupancy(&presence)}));
    }
    json!({"rooms":data,"sensorReadAvailable":snapshot["devices"].is_array(),"vrfReportAvailable":health["vrf"].is_array(),
        "readOnly":true,"scope":"environment sensors and separate VRF inlet measurements; no inference from missing data"})
}

async fn environment(client: &dyn Tools, room: Option<&str>) -> Result<Value> {
    let mut req = json!({"category":"环境","maxAgeSeconds":30,"allowHa":false});
    if let Some(name) = room {
        req["room"] = json!(name);
    }
    let current = client
        .call("mijia_get_properties", req)
        .await
        .unwrap_or_default();
    let health = status(client, json!({"section":"health"}))
        .await
        .unwrap_or_default();
    if !current["devices"].is_array() && !health["vrf"].is_array() {
        return Err(Error::Unavailable("room readings"));
    }
    Ok(room_environment(room, &current, &health))
}

fn battery_report(snapshot: &Value) -> Value {
    let mut seen = 0;
    let mut low = 0;
    let mut total = 0;
    for d in snapshot["devices"].as_array().into_iter().flatten() {
        total += 1;
        let Some([p]) = d["properties"].as_array().map(Vec::as_slice) else {
            continue;
        };
        if local_reading(d, p)
            && p["name"] == "battery-level"
            && (p["unit"].is_null()
                || matches!(
                    p["unit"].as_str(),
                    Some("percentage" | "percent" | "%" | "％")
                ))
            && let Some(level) = p["value"].as_f64().filter(|n| (0.0..=100.0).contains(n))
        {
            seen += 1;
            low += usize::from(level < 20.);
        }
    }
    json!({"belowPercent":20,"expected":total,"observed":seen,"low":low,
        "complete":snapshot["complete"]==true && total>0 && total==seen})
}

fn offline_report(health: &Value, audit: &Value) -> Value {
    let summary = &audit["summary"];
    let mut impacted = std::collections::BTreeSet::new();
    let exceptions = audit["exceptions"].as_array().cloned().unwrap_or_default();
    let count_kind = |k: &str| exceptions.iter().filter(|d| d["kind"] == k).count();
    for device in audit["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["status"] == "offline")
    {
        for g in device["graphs"].as_array().into_iter().flatten() {
            if g["enable"] == true
                && let Some(id) = g["graphId"].as_str()
            {
                impacted.insert(id);
            }
        }
    }
    let known = summary["deviceCount"].as_u64().is_some_and(|n| n > 0)
        && summary["offlineDevices"].is_u64();
    let lost = health["newlyOffline"].as_u64().unwrap_or(0);
    let offline = summary["offlineDevices"].as_u64().unwrap_or(0);
    let hub_ok = health["issues"]
        .as_array()
        .is_some_and(|a| !a.iter().any(|v| v == "hub_offline"));
    json!({"count":(known||lost>0).then_some(offline.max(lost)),
        "hubOnly":count_kind("local_unreachable"),"removable":count_kind("removable")+count_kind("metered_plug"),
        "eventOnly":count_kind("event_only"),"exceptions":exceptions,"appStateChecked":false,
        "complete":known && hub_ok && summary["unreportedDevices"]==0 && summary["missingDevices"]==0,
        "affectedEnabledRules":known.then_some(impacted.len()),
        "rulesComplete":known && audit["complete"]==true && lost<=offline})
}

// This heavier report is opt-in; the regular health command stays cheap.
// Neither an unavailable Geek session nor a failed read means an alarm cleared.
async fn health_report(client: &dyn Tools) -> Result<Value> {
    let mut h = status(client, json!({"section":"health"})).await?;
    let battery = client
        .call(
            "mijia_get_properties",
            json!({"properties":["battery-level"],
        "capability":"read:battery-level","maxAgeSeconds":60,"allowHa":false}),
        )
        .await
        .unwrap_or_default();
    let audit = if h["geekConnected"] == true {
        client
            .call(
                "mijia_health_check",
                json!({"enabledOnly":true,"includeBackups":false}),
            )
            .await
            .unwrap_or_default()
    } else {
        Value::Null
    };
    h["battery"] = battery_report(&battery);
    if h["history"] == true
        && let Ok(counts) = super::studio::journal::check_activity(client).await
    {
        h["activity"] = counts;
    }
    h["offline"] = offline_report(&h, &audit);
    if h["geekConnected"] == true
        && let Ok(b) = status(client, json!({"section":"bridge"})).await
        && b["configured"] == true
        && let Some(rows) = b["bindings"].as_array()
    {
        let drift = rows
            .iter()
            .filter(|r| {
                matches!(
                    r["reason"].as_str(),
                    Some(
                        "Geek bridge graph changed"
                            | "Geek bridge variable type or scope changed"
                            | "Geek bridge wiring or port mismatch"
                            | "Geek bridge device or property changed"
                            | "Geek bridge hub changed"
                    )
                )
            })
            .count();
        if drift > 0 || rows.iter().all(|r| r["ready"] == true) {
            h["bridgeProblems"] = json!(drift);
        }
    }
    Ok(h)
}
pub(super) async fn run(client: &dyn Tools, args: &Value) -> Result<Value> {
    let w = &args["words"];
    let first = w[0].as_str().unwrap_or_default();
    let second = w[1].as_str();
    match args["verb"].as_str() {
        Some("ac") => {
            let a = status(client, json!({"section":"automation"})).await?;
            let h = status(client, json!({"section":"health"})).await?;
            let rooms = h["vrf"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|v| {
                    second.is_none_or(|s| {
                        v["name"] == s
                            || v["name"].as_str().and_then(|n| n.strip_suffix("空调")) == Some(s)
                    })
                })
                .collect::<Vec<_>>();
            if second.is_some() && rooms.len() != 1 {
                return Err(Error::Invalid("unknown or ambiguous unit"));
            }
            Ok(
                json!({"units":rooms,"comfort":a["comfort"],"mode":a["mode"],"paused":a["paused"],"blocked":a["blocked"]}),
            )
        }
        Some("stats") => {
            let minutes = args["minutes"].as_u64().unwrap_or(365 * DAY_MINUTES);
            let mut query = json!({"did":first,"minutes":minutes,"bucket":interval(minutes)});
            if let Some(prop) = second {
                super::select_property(client, &mut query, prop).await?;
            }
            history_metrics(client.call("mijia_get_history", query).await?)
        }
        Some("room") if first == "environment" => match args["minutes"].as_u64() {
            Some(n) => room_history(client, second, n).await,
            None => environment(client, second).await,
        },
        Some("health") if first == "report" => health_report(client).await,
        Some("room") => rooms(client, second).await,
        Some("routes") => {
            let mut req = json!({});
            if !first.is_empty() {
                req["query"] = json!(first)
            }
            let v = client.call("mijia_get_data_sources", req).await;
            let paths = status(client, json!({"section":"offline"})).await?;
            let bridge = status(client, json!({"section":"bridge"}))
                .await
                .unwrap_or(json!({"available":false}));
            let mut rows = vec![];
            if let Ok(ref data) = v {
                for r in data["devices"].as_array().into_iter().flatten() {
                    rows.push(json!({"device":r["name"],"online":r["online"],"route":r["route"],"read":r["hubRead"],"push":r["hubPush"]}))
                }
            }
            Ok(
                json!({"eligible":rows,"rosterAvailable":v.is_ok(),"local":paths,"bridge":bridge,"fallbackWrites":false}),
            )
        }
        Some("alias") => {
            let devices = client
                .call("mijia_get_devices", json!({"response_format":"json"}))
                .await?;
            let mut aliases = devices["devices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|d| d["aliases"].as_array().is_some_and(|v| !v.is_empty()))
                .map(|d| json!({"name":d["name"],"aliases":d["aliases"]}))
                .collect::<Vec<_>>();
            if let Ok(v) = status(client, json!({"section":"health"})).await {
                for r in v["vrf"].as_array().into_iter().flatten() {
                    aliases.push(json!({"name":r["name"],"aliases":r["name"].as_str().and_then(|n|n.strip_suffix("空调")).into_iter().collect::<Vec<_>>() }))
                }
            }
            Ok(json!({"devices":aliases}))
        }
        Some("diagnose") => {
            let mut data = json!({});
            for section in [
                "certDoctor",
                "network",
                "health",
                "offline",
                "bridge",
                "metrics",
            ] {
                data[section] = status(client, json!({"section":section}))
                    .await
                    .unwrap_or(json!({"available":false}));
            }
            data["session"] = client
                .call("mijia_status", json!({"verify":true}))
                .await
                .unwrap_or(json!({"available":false}));
            data["routeAdvice"] = route_advice(&data, false);
            if args["expiredCert"] == true {
                data["expiredCertificateDrill"] = route_advice(&data, true);
            }
            Ok(data)
        }
        Some("benchmark") => {
            let n = if first.is_empty() {
                5
            } else {
                super::number(first, 20).map_err(Error::Invalid)?
            };
            let mut times = vec![];
            for _ in 0..n {
                let start = Instant::now();
                let result = client.call("mijia_status", json!({"verify":true})).await?;
                if result["responsive"] != true {
                    return Err(Error::Unavailable("gateway"));
                }
                times.push(start.elapsed().as_micros() as u64);
            }
            times.sort_unstable();
            Ok(
                json!({"scope":"shared MCP session plus live Geek probe","calls":n,"unit":"microseconds","median":times[times.len()/2],"p95":times[(times.len()*95).div_ceil(100)-1],"min":times[0],"max":times.last()}),
            )
        }
        Some("backup") => analyze::backup(client, Path::new(first)).await,
        Some("automation") if first == "conflicts" => {
            analyze::conflicts(client, args["evidence"] == true).await
        }
        _ => Err(Error::Invalid("local command")),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_environment_keeps_sources_and_unknowns_separate() {
        let snapshot = json!({"devices":[
            {"roomName":"A","online":true,"name":"sensor","properties":[
                {"name":"temperature","source":"hub","value":25,"stale":false,"readAt":123},
                {"name":"relative-humidity","source":"hub_event","value":55,"stale":true,"readAt":100},
                {"name":"occupancy-status","source":"ha_cache","value":false,"stale":false,"readAt":110}]},
            {"roomName":"B","properties":[]}
        ]});
        let health = json!({"vrf":[{"name":"ac","stale":false,"ageMs":3000,"reading":{"roomName":"A","roomTemperature":26,"online":true}}]});
        let report = room_environment(Some("A"), &snapshot, &health);
        assert_eq!(report["rooms"].as_array().unwrap().len(), 1);
        let room = &report["rooms"][0];
        assert_eq!(room["presence"]["state"], "unknown");
        assert_eq!(room["readings"][0]["value"], 25);
        assert!(room["readings"][1]["value"].is_null());
        assert_eq!(room["readings"][2]["value"], 26);
        assert_eq!(room["unknownMeasurements"], 1);
        assert!(
            room_environment(Some("C"), &snapshot, &health)["rooms"][0]["readings"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn battery_needs_fresh_native_percentages() {
        let prop = json!({"name":"battery-level","unit":"%","value":19,"source":"hub","readAt":123,"stale":false});
        let mut snap = json!({"complete":true,"devices":[{"online":true,"properties":[prop]}]});
        assert_eq!(battery_report(&snap)["low"], 1);
        snap["devices"][0]["properties"][0]["value"] = json!(20);
        assert_eq!(battery_report(&snap)["low"], 0);
        assert_eq!(battery_report(&snap)["complete"], true);
        for (k, v) in [
            ("source", json!("ha_cache")),
            ("unit", json!("V")),
            ("stale", json!(true)),
            ("value", json!(999)),
        ] {
            let mut damaged = snap.clone();
            damaged["devices"][0]["properties"][0][k] = v;
            assert_eq!(battery_report(&damaged)["complete"], false);
        }
        assert_eq!(
            battery_report(&json!({"devices":[],"complete":true}))["complete"],
            false
        );
    }

    #[test]
    fn offline_rules_are_deduplicated_and_never_echoed() {
        let h = json!({"issues":["device_offline"],"newlyOffline":1});
        let d = json!({"status":"offline","name":"secret","graphs":[{"graphId":"a","enable":true},{"graphId":"b","enable":false}]});
        let audit = json!({"summary":{"deviceCount":10,"offlineDevices":2,"unreportedDevices":0,"missingDevices":0},
            "devices":[d,d],"complete":true});
        let summary = offline_report(&h, &audit);
        assert_eq!(summary["count"], 2);
        assert_eq!(summary["affectedEnabledRules"], 1);
        assert!(!summary.to_string().contains("secret"));
        assert_eq!(offline_report(&h, &Value::Null)["complete"], false);
    }

    #[test]
    fn missing_is_never_absence() {
        assert_eq!(occupancy(&[])["state"], "unknown");
        let mut d = json!({"online":true,"properties":[{"name":"occupancy-status","label":"No One","source":"hub"}]});
        assert_eq!(occupancy(&[d.clone()])["state"], "no_presence_reported");
        d["properties"][0]["stale"] = json!(true);
        assert_eq!(occupancy(&[d.clone()])["state"], "unknown");
        d["properties"][0] = json!({"name":"occupancy-status","source":"hub_event","value":true});
        assert_eq!(occupancy(&[d])["state"], "present");
    }
    #[test]
    fn duration_needs_coverage() {
        let readings: Vec<Value> = (0..=5)
            .map(|i| json!({"readAt":i*180000,"name":"occupancy-status","value":0}))
            .collect();
        let mut data = json!({"readings":readings});
        assert_eq!(
            recent_presence(&data, 900000),
            Some("sustained_no_presence")
        );
        data["readings"].as_array_mut().unwrap().remove(2);
        assert_eq!(recent_presence(&data, 900000), None);
        data["readings"][3]["value"] = json!(1);
        assert_eq!(recent_presence(&data, 900000), Some("recent_activity"));
    }

    struct SyntheticTools;
    impl Tools for SyntheticTools {
        fn call<'a>(
            &'a self,
            name: &'a str,
            args: Value,
        ) -> mijia_service::ports::Operation<'a, Value> {
            Box::pin(async move {
                match name {
                    "mijia_get_devices" => {
                        assert_eq!(
                            args,
                            json!({"category":"环境","room":"Study","response_format":"json"})
                        );
                        Ok(json!({"devices":[{"name":"test","did":"demo","roomName":"Study"}]}))
                    }
                    "mijia_get_history" => {
                        assert_eq!(args["did"], "demo");
                        assert!(args.get("limit").is_none());
                        assert!(matches!(
                            (args["bucket"].as_str(), args["minutes"].as_u64()),
                            (Some("month"), Some(525600))
                                | (Some("day"), Some(10080 | 43200 | 129600))
                        ));
                        let temp = json!({"name":"temperature","siid":2,"piid":1,"count":2010,"valid":2000,"mean":21.3,
                            "errors":10,"suspectSamples":2});
                        let battery = json!({"name":"battery-level","siid":3,"piid":1,"count":300,"valid":300,
                            "batteryTrend":{"dailyDrop":null,"lowAtLastSample":false,"possibleReplacements":1}});
                        Ok(
                            json!({"total":2310,"readings":[],"count":0,"properties":[temp,battery],"retentionLimited":true,"complete":false,
                            "buckets":{"items":[temp,battery],"count":2}}),
                        )
                    }
                    "mijia_status" if args["section"] == "offline" => Ok(
                        json!({"local":{"hubTransport":"native_mips","hub":{"connection":"ready","subscriptionsVerified":true},
                            "vrfTransport":"native_miio","boundUnits":5}}),
                    ),
                    "mijia_status" if args["verify"] == true => {
                        Ok(json!({"connected":true,"responsive":true}))
                    }
                    "mijia_status" => Ok(json!({"local":{}})),
                    _ => panic!("unexpected write or live read"),
                }
            })
        }
    }

    #[tokio::test]
    async fn stats_use_full_window_instead_of_the_last_500_rows() {
        let stats = run(&SyntheticTools, &json!({"verb":"stats","words":["demo"]}))
            .await
            .unwrap();
        let temp = &stats["properties"]["2/1 temperature"];
        assert_eq!(stats["total"], 2310);
        assert_eq!(temp["samples"], 2000);
        assert_eq!(temp["sampleMean"], 21.3);
        assert_eq!(temp["suspectSamples"], 2);
        let b = &stats["properties"]["3/1 battery-level"];
        assert_eq!(b["batteryTrend"]["possibleReplacements"], 1);
        assert!(b.get("linearEstimateDaysTo20").is_none());
        assert_eq!(interval(DAY_MINUTES), "hour");
        assert_eq!(interval(30 * DAY_MINUTES), "day");
        assert_eq!(interval(365 * DAY_MINUTES), "month");
    }

    #[tokio::test]
    async fn historical_room_reports_use_only_stored_daily_environment_measurements() {
        for days in [7, 30, 90] {
            let report = run(
                &SyntheticTools,
                &json!({"verb":"room","words":["environment","Study"],"minutes":days*1440}),
            )
            .await
            .unwrap();
            assert_eq!(report["complete"], false);
            let sensor = &report["rooms"][0]["sensors"][0];
            assert_eq!(sensor["retentionLimited"], true);
            assert_eq!(sensor["buckets"]["count"], 1);
            assert_eq!(sensor["buckets"]["items"][0]["name"], "temperature");
            assert_eq!(sensor["properties"].as_array().unwrap().len(), 1);
        }
        assert!(room_history(&SyntheticTools, None, 8 * 1440).await.is_err());
    }

    #[tokio::test]
    async fn expired_certificate_drill_never_changes_real_status_or_triggers_renewal() {
        let report = run(
            &SyntheticTools,
            &json!({"verb":"diagnose","words":[],"expiredCert":true}),
        )
        .await
        .unwrap();
        assert_eq!(report["routeAdvice"]["hub"], "connected");
        assert_eq!(report["offline"]["hub"]["connection"], "ready");
        let simulation = &report["expiredCertificateDrill"];
        assert_eq!(simulation["simulation"], true);
        assert_eq!(simulation["hub"], "certificate_expired");
        assert_eq!(simulation["nativeVrfConfigured"], true);
        assert_eq!(simulation["renewalRequested"], false);
        assert_eq!(simulation["automaticFailover"], false);
        assert_eq!(route_advice(&Value::Null, true)["hub"], "unverified");
    }
}
