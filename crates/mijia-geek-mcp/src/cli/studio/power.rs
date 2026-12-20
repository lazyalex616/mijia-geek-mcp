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
