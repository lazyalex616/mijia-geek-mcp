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
fn numbers(rows: &[Value]) -> Value {
    let mut n = 0;
    let mut sum = 0.;
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut transitions = 0;
    let mut previous = None;
    let mut dur = 0;
    let mut span = 0;
    let mut first = None;
    let mut last = None;
    for row in rows {
        let Some(t) = row["observedAt"]
            .as_u64()
            .or_else(|| row["readAt"].as_u64())
        else {
            continue;
        };
        let Some(v) = row["value"]
            .as_f64()
            .or_else(|| row["value"].as_bool().map(|b| if b { 1. } else { 0. }))
        else {
            continue;
        };
        first.get_or_insert((t, v));
        last = Some((t, v));
        if let Some((at, old)) = previous {
            if v != old {
                transitions += 1
            }
            if row["value"].is_boolean() && t >= at && t - at <= 300000 {
                span += t - at;
                if old == 1. {
                    dur += t - at
                }
            }
        }
        previous = Some((t, v));
        min = min.min(v);
        max = max.max(v);
        sum += v;
        n += 1;
    }
    let trend = first
        .zip(last)
        .and_then(|((s, x), (t, y))| (t > s).then(|| (y - x) * 86400000. / (t - s) as f64));
    json!({"samples":n,"sampleMean":(n>0).then(||sum/n as f64),"min":min.is_finite().then_some(min),"max":max.is_finite().then_some(max),
        "observedChanges":transitions,"changePerDay":trend,"coveredBoolMs":span,"observedOnMs":dur})
}
fn history_metrics(v: &Value) -> Value {
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for row in v["readings"].as_array().into_iter().flatten() {
        let key = format!(
            "{}/{} {}",
            row["siid"],
            row["piid"],
            row["name"].as_str().unwrap_or("")
        );
        groups.entry(key).or_default().push(row.clone());
    }
    let mut out = json!({});
    for (k, mut rows) in groups {
        rows.sort_by_key(|r| r["observedAt"].as_u64().or_else(|| r["readAt"].as_u64()));
        let mut metrics = numbers(&rows);
        if k.ends_with(" battery-level")
            && let Some(last) = rows.last()
        {
            metrics["lowBattery"] = json!(last["value"].as_f64().is_some_and(|n| n <= 20.));
            let span = rows
                .first()
                .and_then(|v| v["readAt"].as_u64())
                .zip(last["readAt"].as_u64())
                .map(|(a, b)| b.saturating_sub(a))
                .unwrap_or(0);
            if span >= 7 * 86400000
                && rows.len() >= 8
                && let Some(rate) = metrics["changePerDay"].as_f64().filter(|v| *v < 0.)
                && let Some(n) = last["value"].as_f64().filter(|v| *v > 20.)
            {
                metrics["linearEstimateDaysTo20"] = json!(((n - 20.) / -rate).round());
            }
        }
        out[k] = metrics;
    }
    json!({"properties":out,"minutes":v["minutes"],"truncated":v["truncated"],"retentionLimited":v["retentionLimited"],"observationsOnly":true,"total":v["total"]})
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
            let mut query =
                json!({"did":first,"minutes":args["minutes"].as_u64().unwrap_or(1440),"limit":500});
            if let Some(prop) = second {
                super::select_property(client, &mut query, prop).await?;
            }
            Ok(history_metrics(
                &client.call("mijia_get_history", query).await?,
            ))
        }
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
            data["session"] = client.call("mijia_status", json!({"verify":true})).await?;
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
        Some("automation") if first == "conflicts" => analyze::conflicts(client).await,
        Some("automation") if first == "replay" => client
            .call(
                "mijia_trace",
                json!({"id":second,"minutes":args["minutes"].as_u64().unwrap_or(60),"limit":100}),
            )
            .await,
        _ => Err(Error::Invalid("local command")),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
    #[test]
    fn outages_are_excluded() {
        let r = numbers(&[
            json!({"value":true,"readAt":1}),
            json!({"value":false,"readAt":60001}),
            json!({"value":true,"readAt":900000}),
        ]);
        assert_eq!(r["observedOnMs"], 60000);
        assert_eq!(r["coveredBoolMs"], 60000);
    }
}
