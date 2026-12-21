//! Integrate explicitly metered watt readings only; never bill brightness or rated power.
use super::*;
use std::collections::BTreeMap;
const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
const MAX_GAP: u64 = 10 * 60_000;
#[derive(Default)]
struct Totals {
    wh: f64,
    ms: u64,
    cost: f64,
    standby: f64,
}
type Group<'a> = BTreeMap<(&'a str, u64, u64, &'a str), Vec<(u64, f64)>>;
fn summary(t: &Totals, tariff: bool) -> Value {
    json!({"meteredKwh":t.wh/1000.,"observedHours":t.ms as f64/HOUR as f64,
        "estimatedCost":tariff.then_some(t.cost),"lowLoadKwh":t.standby/1000.})
}
fn analyze(data: &[Value], rates: Option<&[f64]>, hourly: bool) -> Result<Value> {
    if rates.is_some_and(|r| {
        r.len() != 24
            || r.iter()
                .any(|n| !n.is_finite() || !(0.0..=1000.).contains(n))
    }) {
        return Err(BAD);
    }
    let mut ports: Group<'_> = BTreeMap::new();
    let mut rejected = 0;
    for p in data {
        let unit = match (p["name"].as_str(), p["unit"].as_str()) {
            (Some("electric-power" | "active-power"), Some("W" | "watt" | "watts")) => "W",
            (
                Some("power-consumption" | "electric-energy" | "energy-consumption"),
                Some("kWh" | "kilowatt-hour" | "kilowatt-hours"),
            ) => "kWh",
            (
                Some("power-consumption" | "electric-energy" | "energy-consumption"),
                Some("Wh" | "watt-hour"),
            ) => "Wh",
            _ => {
                rejected += 1;
                continue;
            }
        };
        let Some(value) = p["value"].as_f64().filter(|n| (0.0..=1.0e10).contains(n)) else {
            rejected += 1;
            continue;
        };
        let at = p["observedAt"]
            .as_u64()
            .filter(|n| *n < 253402300800000)
            .ok_or(BAD)?;
        let did = p["did"].as_str().ok_or(BAD)?;
        let key = (
            did,
            p["siid"].as_u64().ok_or(BAD)?,
            p["piid"].as_u64().ok_or(BAD)?,
            unit,
        );
        ports.entry(key).or_default().push((at, value));
    }
    let mut meters = vec![];
    for ((did, siid, piid, unit), mut series) in ports {
        series.sort_by_key(|(at, _)| *at);
        let mut subtotal = Totals::default();
        let mut buckets = BTreeMap::<u64, Totals>::new();
        let mut months = BTreeMap::<u64, Totals>::new();
        let mut skipped = 0;
        let mut reset = 0;
        let mut jumps = 0;
        let period = if hourly { HOUR } else { DAY };
        for pair in series.windows(2) {
            let [(a, x), (b, y)] = pair else {
                unreachable!()
            };
            let delta = b - a;
            if delta == 0 || delta > MAX_GAP {
                skipped += 1;
                continue;
            }
            if unit != "W" && y < x {
                reset += 1;
                continue;
            }
            let wh = if unit == "W" {
                if (y - x).abs() >= 1000. {
                    jumps += 1
                }
                x * delta as f64 / HOUR as f64
            } else {
                (y - x) * if unit == "kWh" { 1000. } else { 1. }
            };
            if wh * HOUR as f64 / delta as f64 > 100_000. {
                skipped += 1;
                continue;
            }
            let mut t = *a;
            while t < *b {
                let end = ((t / HOUR + 1) * HOUR).min(*b);
                let hour = ((t / HOUR + 8) % 24) as usize;
                let start = ((t + 8 * HOUR) / period * period).saturating_sub(8 * HOUR);
                let portion = wh * (end - t) as f64 / delta as f64;
                let month = mijia_service::samples::month_start(t).ok_or(BAD)?;
                for total in [
                    &mut subtotal,
                    buckets.entry(start).or_default(),
                    months.entry(month).or_default(),
                ] {
                    total.wh += portion;
                    total.ms += end - t;
                    if unit == "W" && *x > 0. && *x <= 5. {
                        total.standby += portion
                    }
                    if let Some(prices) = rates {
                        total.cost += portion / 1000. * prices[hour]
                    }
                }
                t = end;
            }
        }
        let groups = buckets
            .iter()
            .map(|(at, b)| json!({"start":at,"values":summary(b,rates.is_some())}))
            .collect::<Vec<_>>();
        let monthly = months
            .iter()
            .map(|(at, b)| json!({"start":at,"values":summary(b,rates.is_some())}))
            .collect::<Vec<_>>();
        let last = series
            .last()
            .filter(|_| unit == "W")
            .map(|(at, w)| json!({"at":at,"watts":w}));
        meters.push(json!({"did":did,"siid":siid,"piid":piid,"unit":unit,"samples":series.len(),"estimatedFromWattSamples":unit=="W",
        "total":(subtotal.ms>0).then(||summary(&subtotal,rates.is_some())),"periods":groups,"monthly":monthly,"lastPowerSample":last,"skippedIntervals":skipped,"meterResets":reset,"jumpsOver1kW":jumps}));
    }
    Ok(
        json!({"meters":meters,"unverifiedSamples":rejected,"period":if hourly{"hour"}else{"day"},"timezone":"UTC+08:00","maxGapMs":MAX_GAP,
        "scope":"Separate meter channels. Do not add cumulative and watt channels. Low load means 0–5 W, not proven standby. No readings means unknown."}),
    )
}
fn options(a: &[&str]) -> Result<(Option<Vec<f64>>, bool)> {
    let mut rates = None;
    let mut by_hour = false;
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        match *arg {
            "--hourly" if !by_hour => by_hour = true,
            "--tariff" if rates.is_none() => {
                rates = Some(serde_json::from_value(file(it.next().ok_or(BAD)?)?).map_err(|_| BAD)?)
            }
            _ => return Err(BAD),
        }
    }
    Ok((rates, by_hour))
}
pub(super) fn offline(v: &Value, a: &[&str]) -> Result<Value> {
    let (rates, hourly) = options(a)?;
    let mut out = analyze(
        v["readings"].as_array().ok_or(BAD)?,
        rates.as_deref(),
        hourly,
    )?;
    out["source"] = json!("supplied_file");
    out["from"] = v["from"].clone();
    out["to"] = v["to"].clone();
    coverage(&mut out);
    out["truncated"] = v["truncated"].clone();
    Ok(out)
}
pub(super) async fn run(c: &dyn Tools, mut a: &[&str]) -> Result<Value> {
    let mut days = 7;
    if let ["--days", n, rest @ ..] = a {
        days = n
            .parse::<u64>()
            .ok()
            .filter(|n| (1..=90).contains(n))
            .ok_or(BAD)?;
        a = rest;
    }
    let (rates, hourly) = options(a)?;
    let r = journal::collect(c, "energy", days * 1440, None, 60_000, None).await?;
    let mut report = analyze(r["items"].as_array().ok_or(BAD)?, rates.as_deref(), hourly)?;
    for k in ["from", "to", "truncated", "retentionLimited"] {
        report[k] = r[k].clone();
    }
    coverage(&mut report);
    let roster = c
        .call("mijia_get_devices", json!({"response_format":"json"}))
        .await?;
    for m in report["meters"].as_array_mut().ok_or(BAD)? {
        if let Some(d) = roster["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["did"] == m["did"])
        {
            m["room"] = d["roomName"].clone();
            m["device"] = d["name"].clone();
        }
    }
    let mut rooms = BTreeMap::<String, Vec<Value>>::new();
    for m in report["meters"].as_array().ok_or(BAD)? {
        let room = m["room"].as_str().unwrap_or("").to_owned();
        rooms.entry(room).or_default().push(json!({"did":m["did"],"siid":m["siid"],"piid":m["piid"],"unit":m["unit"],"total":m["total"]}));
    }
    report["rooms"] = json!(rooms);
    report["days"] = json!(days);
    report["source"] = json!("local_archive");
    Ok(report)
}
#[test]
fn splits_price_and_day_and_excludes_holes() {
    let v = |t: u64| json!({"did":"x","siid":2,"piid":3,"observedAt":t,"value":1200,"name":"electric-power","unit":"watt"});
    let mut prices = [1.; 24];
    prices[0] = 2.;
    let x = analyze(
        &[v(16 * HOUR - 300000), v(16 * HOUR + 300000), v(22 * HOUR)],
        Some(&prices),
        false,
    )
    .unwrap();
    let meter = &x["meters"][0];
    assert_eq!(meter["periods"].as_array().unwrap().len(), 2);
    assert_eq!(meter["skippedIntervals"], 1);
    assert_eq!(meter["monthly"][0]["values"]["meteredKwh"], json!(0.2));
    let cutoff = 31 * DAY - 8 * HOUR;
    let jan = analyze(&[v(cutoff - 300000), v(cutoff + 300000)], None, true).unwrap();
    let months = jan["meters"][0]["monthly"].as_array().unwrap();
    assert_eq!(months.len(), 2);
    assert_eq!(months[1]["values"]["meteredKwh"], json!(0.1));
    assert!((meter["total"]["estimatedCost"].as_f64().unwrap() - 0.3).abs() < 1e-8);
    assert_eq!(meter["total"]["meteredKwh"], json!(0.2));
    assert!(analyze(&[], Some(&[1.; 2]), false).is_err());
}
#[test]
fn resets_never_bill_negative_or_unknown_energy() {
    let points=(0..4).map(|n|json!({"did":"d","siid":1,"piid":2,"observedAt":n*60000,"name":"power-consumption","unit":"Wh","value":([100,0,20,30][n])})).collect::<Vec<_>>();
    let d = analyze(&points, None, true).unwrap();
    assert_eq!(d["meters"][0]["meterResets"], 1);
    assert_eq!(d["meters"][0]["total"]["meteredKwh"], json!(0.03));
    assert_eq!(
        analyze(
            &[json!({"name":"power-consumption","value":1})],
            None,
            false
        )
        .unwrap()["unverifiedSamples"],
        1
    )
}

fn coverage(report: &mut Value) {
    let Some(len) = report["to"]
        .as_u64()
        .zip(report["from"].as_u64())
        .and_then(|(to, from)| to.checked_sub(from))
        .filter(|n| *n > 0)
    else {
        return;
    };
    for meter in report["meters"].as_array_mut().into_iter().flatten() {
        let ms = meter["total"]["observedHours"].as_f64().unwrap_or(0.) * HOUR as f64;
        let fraction = (ms / len as f64).clamp(0., 1.);
        meter["coveragePercent"] = json!((1000. * fraction).round() / 10.);
        meter["unobservedHours"] = json!((len as f64 - ms).max(0.) / HOUR as f64);
        meter["advice"] = json!(if fraction < 0.9 {
            "覆盖不足，缺失时段不按零用电计算"
        } else if meter["meterResets"] != 0 {
            "检查计量器重置时段"
        } else {
            "仅统计已覆盖时段"
        });
    }
}
pub(super) async fn sample(c: &dyn Tools) -> Result<Value> {
    let mut readings = vec![];
    let mut unavailable = vec![];
    for name in [
        "electric-power",
        "active-power",
        "electric-energy",
        "energy-consumption",
        "power-consumption",
    ] {
        let result=c.call("mijia_get_properties",json!({"properties":[name],"capability":format!("read:{name}"),"allowHa":false,"maxAgeSeconds":0})).await;
        let Ok(v) = result else {
            unavailable.push(name);
            continue;
        };
        for d in v["devices"].as_array().into_iter().flatten() {
            for p in d["properties"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["name"] == name)
            {
                if p["source"] == "hub"
                    && p["transport"] == "native_mips"
                    && p["stale"] == false
                    && p["cached"] != true
                    && p["value"].is_number()
                {
                    readings.push(json!({"did":d["did"],"name":name,"siid":p["siid"],"piid":p["piid"],"unit":p["unit"],"value":p["value"],"observedAt":p["readAt"]}))
                }
            }
        }
    }
    let report = analyze(&readings, None, false)?;
    Ok(
        json!({"readings":readings,"unavailableFilters":unavailable,"recognized":report["meters"].as_array().map(Vec::len),"execute":false,"localOnly":true}),
    )
}
#[test]
fn coverage_distinguishes_no_usage_and_no_data() {
    let mut v =
        json!({"from":0,"to":7200000,"meters":[{"total":{"observedHours":1.}},{"total":null}]});
    coverage(&mut v);
    assert_eq!(v["meters"][0]["coveragePercent"], 50.);
    assert_eq!(v["meters"][1]["coveragePercent"], 0.);
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Ratings {
    hub_key: String,
    devices: Vec<Rating>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Rating {
    did: String,
    siid: u32,
    piid: u32,
    rated_watts: f64,
}

// Only consecutive, timestamped relay observations bound an estimate.
// A rejected reading interrupts both adjacent intervals.
pub(super) fn estimate(book: &Value, profiles: &Value) -> Result<Value> {
    let ratings: Ratings = serde_json::from_value(profiles.clone()).map_err(|_| BAD)?;
    if ratings.hub_key.len() != 64
        || !ratings.hub_key.bytes().all(|c| c.is_ascii_hexdigit())
        || book["hubKey"] != ratings.hub_key
    {
        return Err(Error::Replaced);
    }
    let start = book["from"].as_u64().ok_or(BAD)?;
    let end = book["to"].as_u64().ok_or(BAD)?;
    if !(1..=128).contains(&ratings.devices.len())
        || end <= start
        || end - start > 90 * DAY
        || book["measurement"] != "observations_only"
        || book["localOnly"] != true
        || book["execute"] != false
    {
        return Err(BAD);
    }
    let mut series = BTreeMap::new();
    for p in &ratings.devices {
        if p.siid == 0
            || p.piid == 0
            || p.did.is_empty()
            || p.did.len() > 128
            || !p
                .did
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_:.-".contains(&c))
            || !(p.rated_watts > 0. && p.rated_watts <= 100_000.)
            || series
                .insert(
                    (p.did.as_str(), u64::from(p.siid), u64::from(p.piid)),
                    BTreeMap::new(),
                )
                .is_some()
        {
            return Err(BAD);
        }
    }
    let gap_count = book["gaps"].as_u64().ok_or(BAD)?;
    let gaps = book["gapDetails"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut breaks = std::collections::BTreeSet::new();
    for g in gaps {
        let t = g["at"]
            .as_u64()
            .filter(|n| (start..=end).contains(n))
            .ok_or(BAD)?;
        if !matches!(g["source"].as_str(), Some("logs" | "signals")) {
            breaks.insert(t);
        }
    }
    let unknown_gaps = gap_count != gaps.len() as u64;
    for row in book["readings"].as_array().ok_or(BAD)? {
        let Some(did) = row["did"].as_str() else {
            continue;
        };
        let key = (
            did,
            row["siid"].as_u64().unwrap_or(0),
            row["piid"].as_u64().unwrap_or(0),
        );
        let Some(points) = series.get_mut(&key) else {
            continue;
        };
        let at = row["observedAt"]
            .as_u64()
            .filter(|t| (start..=end).contains(t))
            .ok_or(BAD)?;
        let value = row["value"].as_bool().filter(|_| {
            row["name"] == "on"
                && row
                    .get("source")
                    .is_none_or(|v| v == "hub" || v == "hub_event")
                && row.get("transport").is_none_or(|v| v == "native_mips")
                && row.get("cached").is_none_or(|v| v == false)
                && row.get("stale").is_none_or(|v| v == false)
                && row["error"].is_null()
        });
        points
            .entry(at)
            .and_modify(|old| {
                if *old != value {
                    *old = None
                }
            })
            .or_insert(value);
    }
    let mut estimates = vec![];
    for p in &ratings.devices {
        let points = &series[&(p.did.as_str(), u64::from(p.siid), u64::from(p.piid))];
        let (mut on, mut covered, mut skipped) = (0u64, 0u64, 0usize);
        for ((a, x), (b, y)) in points.iter().zip(points.iter().skip(1)) {
            let delta = b - a;
            if delta > MAX_GAP
                || x.is_none()
                || y.is_none()
                || unknown_gaps
                || breaks.range(*a..=*b).next().is_some()
            {
                skipped += 1;
                continue;
            }
            covered += delta;
            if *x == Some(true) {
                on += delta
            }
        }
        estimates.push(json!({"did":p.did,"siid":p.siid,"piid":p.piid,"ratedWatts":p.rated_watts,
            "estimatedKwh":(covered>0).then(||p.rated_watts*on as f64/HOUR as f64/1000.),
            "estimatedOnMs":(covered>0).then_some(on),"coveredMs":covered,"unobservedMs":end-start-covered,
            "coveragePercent":(1000.*covered as f64/(end-start) as f64).round()/10.,"skippedIntervals":skipped,
            "observations":points.values().filter(|v|v.is_some()).count()}));
    }
    Ok(
        json!({"source":"rated_power_estimate","from":start,"to":end,"maxGapMs":MAX_GAP,
        "estimates":estimates,"gaps":gap_count,"unknownGapTimes":unknown_gaps,"truncated":book["truncated"],
        "retentionLimited":book["retentionLimited"],"execute":false,"localOnly":true,
        "scope":"估算按已观察的开关区间和固定额定功率计算。缺测不补零，禁止与电表读数相加。"}),
    )
}

#[test]
fn estimates_use_only_matching_relay_intervals_and_never_mix_in_a_meter() {
    let profile = json!({"hubKey":"a".repeat(64),"devices":[{"did":"lamp","siid":2,"piid":1,"ratedWatts":600}]});
    let mut book = json!({"hubKey":"a".repeat(64),"from":0,"to":2*HOUR,"gaps":0,"localOnly":true,
        "measurement":"observations_only","execute":false,"readings":[]});
    let point = |t: u64, on: bool| json!({"did":"lamp","siid":2,"piid":1,"observedAt":t,"name":"on","value":on});
    book["readings"] = json!([point(600_000,false),point(0,true),point(HOUR,true),
        {"did":"lamp","siid":2,"piid":2,"observedAt":100,"name":"electric-power","value":200,"unit":"W"}]);
    let result = estimate(&book, &profile).unwrap();
    assert_eq!(result["estimates"][0]["estimatedKwh"], json!(0.1));
    assert_eq!(result["estimates"][0]["coveredMs"], 600000);
    assert!(result.get("meters").is_none());
    book["gaps"] = json!(1);
    book["gapDetails"] = json!([{"at":300_000}]);
    assert!(estimate(&book, &profile).unwrap()["estimates"][0]["estimatedKwh"].is_null());
    book["gapDetails"][0]["source"] = json!("logs");
    book["readings"][1]["value"] = json!(false);
    assert_eq!(
        estimate(&book, &profile).unwrap()["estimates"][0]["estimatedKwh"],
        json!(0.)
    );
    for field in ["cached", "stale"] {
        let mut b = book.clone();
        b["readings"][0][field] = json!(true);
        assert!(estimate(&b, &profile).unwrap()["estimates"][0]["estimatedKwh"].is_null());
    }
    book["readings"]
        .as_array_mut()
        .unwrap()
        .push(point(0, true));
    assert!(estimate(&book, &profile).unwrap()["estimates"][0]["estimatedKwh"].is_null());
    let mut duplicate = profile.clone();
    duplicate["devices"]
        .as_array_mut()
        .unwrap()
        .push(profile["devices"][0].clone());
    assert!(estimate(&book, &duplicate).is_err());
    book["hubKey"] = json!("b".repeat(64));
    assert!(estimate(&book, &profile).is_err());
}
