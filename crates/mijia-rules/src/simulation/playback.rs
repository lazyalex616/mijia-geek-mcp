//! Convert local scalar measurements and direct events into an isolated scenario.
//! Never treat a device command or a log link as a reported device state.
use super::*;

pub fn replay_input(data: &Value, seed: &Value) -> Result<Value> {
    bounded(data, 8 * 1024 * 1024)?;
    bounded(seed, 2 * 1024 * 1024)?;
    if seed.as_object().is_none_or(|s| {
        s.keys()
            .any(|k| !matches!(k.as_str(), "calendar" | "initial" | "expect" | "onLoad"))
    }) {
        return Err("seed must contain only calendar, initial, expect or onLoad".into());
    }
    let from = data["from"].as_u64().ok_or("expected start timestamp")?;
    let to = data["to"].as_u64().ok_or("expected end timestamp")?;
    if !(31_536_000_000..=7_258_089_599_999).contains(&from)
        || to < from
        || to - from > 31 * clock::DAY
    {
        return Err("expected Unix milliseconds and at most 31 days".into());
    }
    let local = from + 8 * 3_600_000;
    let (y, m, d) = clock::ymd((local / clock::DAY) as i64);
    let mut s = seed.clone();
    s["date"] = json!(format!("{y:04}-{m:02}-{d:02}"));
    s["start"] = json!(format!(
        "{:02}:{:02}:{:02}",
        local / 3600000 % 24,
        local / 60000 % 60,
        local / 1000 % 60
    ));
    s["startMs"] = json!(from % 1000);
    s["untilMs"] = json!(to - from);
    if s.get("onLoad").is_none() {
        s["onLoad"] = json!(false)
    }
    let mut rows = vec![];
    let mut discarded = 0;
    let mut invalidated = 0;
    let mut clipped = false;
    for key in ["readings", "events"] {
        if data.get(key).is_none() {
            continue;
        }
        for item in data[key].as_array().ok_or("invalid recording array")? {
            let Some(t) = ["observedAt", "at", "readAt"]
                .iter()
                .find_map(|key| item[*key].as_u64())
            else {
                discarded += 1;
                continue;
            };
            if !(from..=to).contains(&t) {
                discarded += 1;
                continue;
            }
            if item["cached"] == true
                || item.get("source").is_some_and(|src| {
                    !matches!(
                        src.as_str(),
                        Some("hub" | "hub_signal" | "hub_event" | "native_mips" | "local_ble")
                    )
                })
            {
                discarded += 1;
                continue;
            }
            let mut row = json!({"at":t-from});
            let good = item["error"].is_null() && item["stale"] != true;
            if let Some((d, iid, prop)) = address(item, "piid") {
                let val = &item["value"];
                if good && !(val.is_boolean() || val.is_number()) {
                    discarded += 1;
                    continue;
                }
                row["did"] = json!(d);
                row["siid"] = json!(iid);
                row["piid"] = json!(prop);
                if !good {
                    invalidated += 1
                }
                row["value"] = if good { val.clone() } else { Value::Null };
            } else if good && let Some((d, iid, event)) = address(item, "eiid") {
                row["did"] = json!(d);
                row["siid"] = json!(iid);
                row["eiid"] = json!(event);
                if let Some(args) = item.get("arguments") {
                    let mut safe = vec![];
                    for arg in args.as_array().ok_or("invalid event arguments")? {
                        if arg["value"].is_number() || arg["value"].is_boolean() {
                            safe.push(json!({"piid":port(&arg["piid"]).ok_or("missing event property")?,"value":arg["value"]}));
                        } else {
                            discarded += 1
                        }
                    }
                    row["arguments"] = json!(safe)
                }
            } else if good
                && let (Some(did), Some(online)) = (short(&item["did"]), item["online"].as_bool())
            {
                row["did"] = json!(did);
                row["online"] = json!(online)
            } else {
                discarded += 1;
                continue;
            }
            rows.push(row);
        }
    }
    rows.sort_by_key(|row| row["at"].as_u64());
    if rows.len() > LIMIT_EVENTS {
        // A cut at the event limit cannot justify running timers into an
        // unobserved future. Stop the clock at the final accepted event.
        rows.truncate(LIMIT_EVENTS);
        clipped = true;
        s["untilMs"] = rows.last().unwrap()["at"].clone();
    }
    let mut known = s["initial"]["properties"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| address(p, "piid"))
        .collect::<BTreeSet<_>>();
    let mut baselines = 0;
    let mut ties = 0;
    let mut last = None;
    for e in &mut rows {
        let t = e["at"].as_u64();
        if t == last {
            ties += 1
        }
        last = t;
        if let Some(online) = e["online"].as_bool() {
            if !online {
                known.retain(|(did, _, _)| e["did"] != "*" && e["did"] != *did)
            }
        } else if let Some(k) = address(e, "piid") {
            if e["value"].is_null() {
                known.remove(&k);
            } else if known.insert(k) {
                e["baseline"] = json!(true);
                baselines += 1;
            }
        }
    }
    let limited = clipped || data["truncated"] == true || data["retentionLimited"] == true;
    let gaps = data["gaps"].as_u64().unwrap_or_default();
    let complete = !rows.is_empty()
        && !limited
        && discarded == 0
        && invalidated == 0
        && gaps == 0
        && data["complete"] != false;
    let count = rows.len();
    s["events"] = Value::Array(rows);
    Ok(
        json!({"scenario":s,"recording":{"complete":complete,"from":from,"to":to,"events":count,"baselines":baselines,
        "discarded":discarded,"invalidated":invalidated,"gaps":gaps,"truncated":limited,
        "timestampTies":ties,"syntheticInitial":seed.get("initial").is_some(),
        "scope":"Local measurements only. First unseeded values establish baselines, not trigger edges."}}),
    )
}
