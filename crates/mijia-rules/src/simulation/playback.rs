//! Convert local scalar measurements and direct events into an isolated scenario.
//! Never treat a device command or a log link as a reported device state.
use super::*;

pub fn replay_input(data: &Value, seed: &Value) -> Result<Value> {
    prepare(data, seed, false)
}

pub(super) const MAX_RECORDS: usize = 100_000;
pub(super) fn check_recording_size(data: &Value) -> Result<()> {
    bounded_tree(data, 32 * 1024 * 1024, 1_600_000, MAX_RECORDS)
}

/// Replay a measured journal with a single deterministic clock. The larger
/// budget is reserved for sanitized measurements, never arbitrary scenarios.
pub fn replay_recording(
    g: &Value,
    before: Option<&Value>,
    data: &Value,
    seed: &Value,
) -> Result<Value> {
    let mut input = prepare(data, seed, true)?;
    let s = &input["scenario"];
    let mut result = match before {
        Some(old) => compare_mode(old, g, s, true)?,
        None => simulate_mode(g, s, true)?,
    };
    if input["recording"]["complete"] != true {
        result["complete"] = json!(false);
        if before.is_some() {
            result["equivalent"] = Value::Null;
            for h in ["before", "after"] {
                result[h]["assertions"]["passed"] = Value::Null
            }
        } else {
            result["assertions"]["passed"] = Value::Null
        }
    }
    result["recording"] = input["recording"].take();
    result["inputsOnly"] = json!(true);
    result["causalityProven"] = json!(false);
    Ok(result)
}

fn prepare(data: &Value, seed: &Value, extended: bool) -> Result<Value> {
    if extended {
        check_recording_size(data)?;
    } else {
        bounded(data, 8 * 1024 * 1024)?;
    }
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
        || to - from
            > if extended {
                90 * clock::DAY
            } else {
                31 * clock::DAY
            }
    {
        return Err("expected Unix milliseconds within the supported recording window".into());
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
    let max = if extended { MAX_RECORDS } else { LIMIT_EVENTS };
    if rows.len() > max {
        // A cut at the event limit cannot justify running timers into an
        // unobserved future. Stop the clock at the final accepted event.
        rows.truncate(max);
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
    let unknown = data["signalCoverageUnknown"] == true;
    let limited = clipped || data["truncated"] == true || data["retentionLimited"] == true;
    let gaps = data["gaps"].as_u64().unwrap_or_default();
    let complete = !rows.is_empty()
        && !unknown
        && !limited
        && discarded == 0
        && invalidated == 0
        && gaps == 0
        && data["complete"] != false;
    let count = rows.len();
    s["events"] = Value::Array(rows);
    let mut prepared = json!({"recording":{"complete":complete,"from":from,"to":to,"events":count,"baselines":baselines,
        "discarded":discarded,"invalidated":invalidated,"gaps":gaps,"truncated":limited,
        "timestampTies":ties,"pages":count.div_ceil(LIMIT_EVENTS),"signalCoverageUnknown":unknown,"syntheticInitial":seed.get("initial").is_some(),
        "scope":"Local measurements only. First unseeded values establish baselines, not trigger edges."}});
    prepared["scenario"] = s;
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measured_limit_includes_last_edge_and_rejects_an_extra_input() {
        let t = 1_704_124_800_000u64;
        let graph = json!({"nodes":[
            {"id":"s","type":"deviceInput","props":{"did":"d","siid":2,"piid":1,"operator":"=","v1":true},"outputs":{"output":["on.trigger"]}},
            {"id":"on","type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"value":true}}
        ]});
        let mut data = json!({"from":t,"to":t+90*clock::DAY});
        let sample = json!({"at":t,"did":"d","siid":2,"piid":1,"value":false});
        let mut samples = vec![sample; MAX_RECORDS];
        samples[MAX_RECORDS - 1]["at"] = data["to"].clone();
        samples[MAX_RECORDS - 1]["value"] = json!(true);
        data["readings"] = Value::Array(samples);
        let out = replay_recording(&graph, None, &data, &json!({})).unwrap();
        assert_eq!(out["recording"]["pages"], 25);
        assert_eq!(out["recording"]["events"], MAX_RECORDS);
        assert_eq!(out["actions"][0]["at"], 90 * clock::DAY);
        data["readings"].as_array_mut().unwrap().push(Value::Null);
        assert!(replay_recording(&graph, None, &data, &json!({})).is_err());
    }
    #[test]
    fn journal_pages_preserve_timers_and_limits_for_synthetic_input() {
        let graph = json!({"nodes":[
            {"id":"s","type":"deviceInput","props":{"did":"d","siid":2,"eiid":1},"outputs":{"output":["wait.input"]}},
            {"id":"wait","type":"delay","props":{"timeout":100},"outputs":{"output":["off.trigger"]}},
            {"id":"off","type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"value":false}}
        ]});
        let t = 1_704_124_800_000u64;
        let mut rows = vec![json!({"at":t,"did":"d","siid":2,"eiid":1}); LIMIT_EVENTS];
        rows.push(json!({"at":t+100,"did":"d","siid":2,"eiid":1}));
        let mut source = json!({"from":t,"to":t+90*clock::DAY,"events":rows});
        let r = replay_recording(&graph, None, &source, &json!({})).unwrap();
        assert_eq!(r["recording"]["pages"], 2);
        assert_eq!(r["actionCount"], 1);
        assert_eq!(r["actions"][0]["at"], 200);
        assert_eq!(r["recording"]["complete"], true);
        assert_eq!(r["timelineTruncated"], true);
        source["to"] = json!(t + 90 * clock::DAY + 1);
        assert!(replay_recording(&graph, None, &source, &json!({})).is_err());
        source["to"] = json!(t + 200);
        let s = replay_input(&source, &json!({})).unwrap();
        assert_eq!(s["recording"]["truncated"], true);
        assert_eq!(s["scenario"]["untilMs"], 0);
        source["complete"] = json!(false);
        let r = replay_recording(&graph, Some(&graph), &source, &json!({})).unwrap();
        assert_eq!(r["equivalent"], Value::Null);
        assert_eq!(r["complete"], false);
    }
}
