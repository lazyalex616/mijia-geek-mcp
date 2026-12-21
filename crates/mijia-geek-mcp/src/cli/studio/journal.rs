use super::*;
use std::collections::BTreeMap;
pub(super) async fn collect(
    c: &dyn Tools,
    kind: &str,
    minutes: u64,
    did: Option<&str>,
    max: usize,
    end: Option<u64>,
) -> Result<Value> {
    let energy = kind == "energy";
    let mut rows = vec![];
    let mut since = 0;
    let mut until = 0;
    let mut partial = false;
    // Reuse the first page boundary across sample and event queries.
    let mut token = end
        .map(|at| format!("{at}.{at}.{}", i64::MAX))
        .unwrap_or_default();
    let mut truncated = false;
    let mut hub = None;
    loop {
        let mut req = json!({"section":if energy{"energy"}else{"journal"},"minutes":minutes,"property":kind,"limit":500});
        if let Some(d) = did {
            req["device"] = json!(d)
        }
        if !token.is_empty() {
            req["cursor"] = json!(token)
        }
        let mut page = home::status(c, req).await?;
        let key = page["hubKey"]
            .as_str()
            .ok_or(Error::Protocol("journal identity missing"))?
            .to_owned();
        if hub.as_ref().is_some_and(|h| h != &key) {
            return Err(Error::Replaced);
        }
        hub = Some(key);
        if until == 0 {
            since = page["from"].as_u64().ok_or(BAD)?;
            until = page["to"].as_u64().ok_or(BAD)?
        }
        if page["from"] != since || page["to"] != until {
            return Err(Error::Protocol("history page changed"));
        }
        partial |= page["retentionLimited"] == true;
        let page_rows = page["items"].as_array_mut().ok_or(BAD)?;
        if page_rows.len() > 500 {
            return Err(BAD);
        }
        rows.append(page_rows);
        let Some(next) = page["cursor"].as_str() else {
            break;
        };
        if rows.len() >= max {
            truncated = true;
            break;
        }
        if next.is_empty() || token == next || rows.is_empty() {
            return Err(BAD);
        }
        token = next.to_owned();
        if rows.len() % 500 != 0 {
            return Err(Error::Protocol("short journal page"));
        }
    }
    rows.reverse();
    Ok(
        json!({"hubKey":hub,"from":since,"to":until,"items":rows,"truncated":truncated,"retentionLimited":partial}),
    )
}
pub(super) async fn run(c: &dyn Tools, verb: &str, args: &[&str]) -> Result<Value> {
    let mut days = None;
    let mut file = None;
    let mut did = None;
    for pair in args.chunks(2) {
        match pair {
            ["--days", s] if days.is_none() => {
                days = Some(
                    s.parse::<u64>()
                        .ok()
                        .filter(|n| (1..=90).contains(n))
                        .ok_or(BAD)?,
                )
            }
            ["--out", s] if file.is_none() => file = Some(*s),
            ["--did", s] if did.is_none() => did = Some(*s),
            _ => return Err(BAD),
        }
    }
    let minutes = days.unwrap_or(1) * 1440;
    let mut samples = collect(c, "samples", minutes, did, 60_000, None).await?;
    let end = samples["to"].as_u64().ok_or(BAD)?;
    let mut events = collect(c, "events", minutes, did, 40_000, Some(end)).await?;
    if samples["from"] != events["from"] || samples["to"] != events["to"] {
        return Err(Error::Protocol("journal windows did not match"));
    }
    if samples["hubKey"] != events["hubKey"] {
        return Err(Error::Replaced);
    }
    let mut detail = Vec::new();
    let mut signals = vec![];
    let mut activity = vec![];
    for e in events["items"].as_array_mut().ok_or(BAD)?.drain(..) {
        match e["kind"].as_str() {
            Some("gap") => detail.push(e),
            Some("signal") => signals.push(e),
            Some("link" | "input" | "receipt") => activity.push(e),
            _ => return Err(BAD),
        }
    }
    let gaps = detail.len();
    let truncated = events["truncated"] == true || samples["truncated"] == true;
    let mut result = json!({"hubKey":samples["hubKey"],"from":samples["from"],"to":events["to"],"gaps":gaps,"truncated":truncated,
        "retentionLimited":samples["retentionLimited"]==true||events["retentionLimited"]==true,
        "gapDetails":detail,"sampleRetentionLimited":samples["retentionLimited"],"eventRetentionLimited":events["retentionLimited"],
        "samplesTruncated":samples["truncated"],"eventsTruncated":events["truncated"],"measurement":"observations_only","parametersStored":false,"localOnly":true,"execute":false});
    let rows = samples["items"].take();
    let counts = json!({"readings":rows.as_array().ok_or(BAD)?.len(),"events":signals.len(),"activity":activity.len()});
    result["counts"] = counts.clone();
    if verb == "report" {
        result["analysis"] = review(&rows, &activity);
        if did.is_none() {
            let roster = c
                .call("mijia_get_graphs", json!({"response_format":"json"}))
                .await?;
            let status = c.call("mijia_status", json!({"verify":true})).await?;
            if status["hubKey"] != samples["hubKey"] {
                return Err(Error::Replaced);
            }
            if roster["truncated"] != true
                && let Some(graphs) = roster["graphs"].as_array()
            {
                let active = activity
                    .iter()
                    .filter_map(|e| e["rule"].as_str())
                    .collect::<std::collections::BTreeSet<_>>();
                result["analysis"]["enabledWithoutLogEvidence"] = json!(
                    graphs
                        .iter()
                        .filter(|g| g["enable"] == true)
                        .filter_map(|g| g["id"].as_str().or_else(|| g["graphId"].as_str()))
                        .filter(|k| !active.contains(*k))
                        .collect::<Vec<_>>()
                );
            }
        }
    } else {
        result["readings"] = rows;
        result["events"] = json!(signals);
        result["activity"] = json!(activity);
    }
    if let Some(f) = file {
        save(f, &result)?;
        return Ok(
            json!({"file":f,"counts":counts,"gaps":gaps,"truncated":truncated,"retentionLimited":result["retentionLimited"]}),
        );
    }
    Ok(result)
}

pub(super) fn review(data: &Value, activity: &[Value]) -> Value {
    let mut rules = BTreeMap::<&str, [usize; 3]>::new();
    let mut repeats = BTreeMap::<(&str, &str), u64>::new();
    let mut rapid = vec![];
    let mut spans = BTreeMap::<&str, (u64, u64)>::new();
    for item in activity {
        let Some(id) = item["rule"].as_str() else {
            continue;
        };
        let kind = item["kind"].as_str();
        let index = match kind {
            Some("input") => 0,
            Some("receipt") => 1,
            _ => 2,
        };
        rules.entry(id).or_default()[index] += 1;
        if let Some(at) = item["at"].as_u64() {
            spans.entry(id).or_insert((at, at)).1 = at;
        }
        if index == 1
            && let (Some(node), Some(at)) = (item["nodeId"].as_str(), item["at"].as_u64())
            && let Some(prior) = repeats.insert((id, node), at)
            && at.saturating_sub(prior) < 3000
            && rapid.len() < 128
        {
            rapid.push(json!({"rule":id,"node":node,"at":at,"previous":prior}))
        }
    }
    let mut states = BTreeMap::new();
    let mut cycles = vec![];
    let mut longest = BTreeMap::new();
    let mut streaks = BTreeMap::new();
    for row in data.as_array().into_iter().flatten() {
        if row["name"] != "on" {
            continue;
        }
        let (Some(did), Some(s), Some(p), Some(at), Some(b)) = (
            row["did"].as_str(),
            row["siid"].as_u64(),
            row["piid"].as_u64(),
            row["observedAt"].as_u64(),
            row["value"].as_bool(),
        ) else {
            continue;
        };
        let port = (did, s, p);
        if b {
            let (begin, prior) = streaks.entry(port).or_insert((at, at));
            if at.saturating_sub(*prior) > 600000 {
                *begin = at;
            }
            *prior = at;
            let ms = at.saturating_sub(*begin);
            if ms >= 4 * 3600000 {
                let entry = longest.entry(port).or_insert(0);
                *entry = ms.max(*entry);
            }
        } else {
            streaks.remove(&port);
        }
        let (last, changed, count) = states.entry((did, s, p)).or_insert((b, at, 0));
        if *last == b {
            continue;
        }
        *count = if at.saturating_sub(*changed) <= 60_000 {
            *count + 1
        } else {
            1
        };
        if *count == 4 && cycles.len() < 128 {
            cycles.push(json!({"did":did,"siid":s,"piid":p,"at":at}))
        }
        *changed = at;
        *last = b;
    }
    let held = longest
        .iter()
        .map(|((d, s, p), ms)| json!({"did":d,"siid":s,"piid":p,"observedOnMs":ms}))
        .collect::<Vec<_>>();
    let mut advice = vec![];
    if !held.is_empty() {
        advice.push("发现连续四小时以上的开启样本。检查是否为常开设备及定时关闭条件。")
    }
    if !cycles.is_empty() {
        advice.push("核对同一端口的相反动作、阈值间隔及手动优先。")
    }
    if !rapid.is_empty() {
        advice.push("复核三秒内重复的同卡片回执，检查是否缺少重复触发限制。")
    }
    let overview = rules
        .iter()
        .map(|(rule, n)| json!({"rule":rule,"firstAndLastAt":spans.get(rule),"inputs":n[0],"receiptRecords":n[1],"links":n[2]}))
        .collect::<Vec<_>>();
    json!({"rules":overview,"longOn":held,"advice":advice,"rapidReceipts":rapid,"switchChatter":cycles,"causalityProven":false,"countsAreExecutions":false})
}
#[test]
fn repeats_are_per_rule_and_changes_per_port() {
    let data = (0..6)
        .map(
            |i| json!({"did":"d","siid":2,"piid":1,"name":"on","observedAt":i*3000,"value":i%2==0}),
        )
        .collect::<Vec<_>>();
    let repeat = (0..=24)
        .map(
            |i| json!({"did":"d","siid":2,"piid":1,"name":"on","observedAt":i*600000,"value":true}),
        )
        .collect::<Vec<_>>();
    assert_eq!(
        review(&json!(repeat), &[])["longOn"][0]["observedOnMs"],
        14_400_000
    );
    let mut gap = repeat.clone();
    gap.remove(2);
    assert_eq!(review(&json!(gap), &[])["longOn"], json!([]));
    let logs = ["a", "b", "a"]
        .into_iter()
        .enumerate()
        .map(|(i, r)| json!({"rule":r,"nodeId":"x","kind":"receipt","at":i*100}))
        .collect::<Vec<_>>();
    let r = review(&json!(data), &logs);
    assert_eq!(r["switchChatter"].as_array().unwrap().len(), 1);
    assert_eq!(r["rapidReceipts"].as_array().unwrap().len(), 1);
}
pub(in crate::cli) async fn check_activity(c: &dyn Tools) -> Result<Value> {
    let window = collect(c, "samples", 5, None, 1000, None).await?;
    let rows = &window["items"];
    let report = review(rows, &[]);
    Ok(
        json!({"rapidSwitches":report["switchChatter"].as_array().ok_or(BAD)?.len(),
        "complete":window["retentionLimited"]==false&&window["truncated"]==false&&rows.as_array().is_some_and(|a|a.iter().any(|v|v["name"]=="on"))}),
    )
}
