//! Join observed changes to receipts on the same output card and address.
//! A matching receipt is circumstantial evidence, never proof of origin.
use super::*;
use crate::cli::analyze;
use std::collections::{BTreeMap, BTreeSet};
fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn port(v: &Value) -> Option<(&str, u64, u64)> {
    Some((v["did"].as_str()?, v["siid"].as_u64()?, v["piid"].as_u64()?))
}
fn timeline(book: &Value, graphs: &Value, devices: &Value, filter: Option<&str>) -> Result<Value> {
    let directory = rows(&devices["devices"])
        .map(|d| (field(d, "did"), d))
        .collect::<BTreeMap<_, _>>();
    let selected = filter
        .map(|q| {
            let matches = directory
                .iter()
                .filter(|(id, d)| {
                    **id == q
                        || d["name"] == q
                        || format!("{}/{}", field(d, "roomName"), field(d, "name")) == q
                })
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            if matches.len() != 1 {
                return Err(Error::Invalid("select a unique device ID"));
            }
            Ok(matches[0])
        })
        .transpose()?;
    let mut writers = BTreeMap::new();
    let mut enabled = BTreeSet::new();
    let mut duplicates = BTreeMap::<String, Vec<&str>>::new();
    let mut disconnected = vec![];
    for (id, g) in graphs.as_object().ok_or(BAD)? {
        if g["graph"]["cfg"]["enable"] != true {
            continue;
        }
        enabled.insert(id.as_str());
        let nodes = &g["graph"]["nodes"];
        let mut logic = vec![];
        for node in rows(nodes).filter(|n| n["type"] != "nop") {
            let p = &node["props"];
            let label = field(node, "id");
            logic.push(json!([label, node["type"], p, node["outputs"]]));
            if node["type"] == "deviceOutput" {
                writers.insert((id.as_str(), label), p);
            }
            if matches!(
                field(node, "type"),
                "delay"
                    | "deviceInput"
                    | "varChange"
                    | "onLoad"
                    | "alarmClock"
                    | "condition"
                    | "loop"
            ) && node["outputs"].as_object().is_some_and(|m| {
                m.values()
                    .all(|w| w.as_array().is_some_and(|a| a.is_empty()))
            }) {
                disconnected.push(json!({"rule":id,"node":label,"type":node["type"]}));
            }
        }
        if !logic.is_empty() {
            duplicates
                .entry(json!(logic).to_string())
                .or_default()
                .push(id)
        }
    }
    let mut receipts = BTreeMap::<_, Vec<_>>::new();
    let mut activity = BTreeMap::<&str, (u64, u64, usize)>::new();
    let mut repeats = Vec::new();
    let mut actions = BTreeMap::new();
    for row in rows(&book["activity"]) {
        let id = field(row, "rule");
        let t = row["at"].as_u64().ok_or(BAD)?;
        let span = activity.entry(id).or_insert((t, t, 0));
        span.1 = t;
        if row["kind"] != "receipt" {
            continue;
        }
        span.2 += 1;
        let n = field(row, "nodeId");
        let Some(p) = writers.get(&(id, n)) else {
            continue;
        };
        if let Some(key) = port(p) {
            if !p["value"].is_null() {
                receipts
                    .entry((key, p["value"].to_string()))
                    .or_default()
                    .push((t, id, n));
            }
        } else if p["aiid"].is_number() {
            let key = (field(p, "did"), p["siid"].as_u64(), p["aiid"].as_u64());
            if let Some(last) = actions.insert(key, t)
                && t.saturating_sub(last) <= 30000
                && repeats.len() < 64
            {
                repeats.push(json!({"rule":id,"node":n,"did":key.0,"at":t,"prior":last}));
            }
        }
    }
    for records in receipts.values_mut() {
        records.sort_by_key(|e| e.0);
    }
    let mut occupancy = BTreeMap::new();
    let mut last = BTreeMap::new();
    let mut transitions = vec![];
    let mut counts = BTreeMap::<&str, u64>::new();
    let mut candidates = vec![];
    for r in rows(&book["readings"]) {
        let Some(key) = port(r) else { continue };
        let Some(d) = directory.get(key.0) else {
            continue;
        };
        let room = field(d, "roomName");
        let at = r["observedAt"].as_u64().ok_or(BAD)?;
        let value = &r["value"];
        if !room.is_empty()
            && r["name"] == "occupancy-status"
            && d["category"] == "occupancy-sensor"
        {
            occupancy.insert(
                key,
                (
                    room,
                    at,
                    value.as_bool().or_else(|| match value.as_u64() {
                        Some(1) => Some(true),
                        Some(0) => Some(false),
                        _ => None,
                    }),
                ),
            );
        }
        if selected.is_some_and(|did| did != key.0) || selected.is_none() && r["name"] != "on" {
            continue;
        }
        let Some((before, prev)) = last.insert(key, (at, value)) else {
            continue;
        };
        if value == prev {
            continue;
        }
        let mut links = vec![];
        let mut matching = 0;
        if let Some(records) = receipts.get(&(key, value.to_string())) {
            let start = records.partition_point(|e| e.0 < at.saturating_sub(10000));
            let end = records.partition_point(|e| e.0 <= at.saturating_add(2000));
            matching = end - start;
            for &(t, id, n) in records[start..end].iter().take(16) {
                links.push(json!({"rule":id,"name":graphs[id]["name"],"node":n,"at":t,"offsetMs":t as i64-at as i64}));
            }
        }
        let signal = match matching {
            0 => "unattributed",
            1 => "matching_receipt",
            _ => "multiple_receipts",
        };
        *counts.entry(signal).or_default() += 1;
        let occupied = occupancy
            .values()
            .any(|(rm, t, b)| *rm == room && *b == Some(true) && at.saturating_sub(*t) <= 180000);
        let row = json!({"at":at,"previousAt":before,"did":key.0,"device":d["name"],"room":room,"property":r["name"],"siid":key.1,"piid":key.2,"before":prev,"value":value,"recentPresenceIndication":occupied,"matchingReceiptCount":matching,"receiptsTruncated":matching>links.len(),"matchingReceipts":links,"evidence":signal,"observationGap":at.saturating_sub(before)>600000});
        if occupied
            && r["name"] == "on"
            && value == false
            && matches!(field(d, "category"), "light" | "ceiling-light" | "switch")
            && candidates.len() < 64
        {
            candidates.push(row.clone())
        }
        transitions.push(row);
    }
    let quiet = enabled
        .iter()
        .filter(|v| !activity.contains_key(**v))
        .map(|id| json!({"id":id,"name":graphs[*id]["name"]}))
        .collect::<Vec<_>>();
    let summary = journal::review(&book["readings"], book["activity"].as_array().ok_or(BAD)?);
    let total = transitions.len();
    let limit = if selected.is_some() { 500 } else { 50 };
    if total > limit {
        transitions.drain(..total - limit);
    }
    let mut result = json!({"from":book["from"],"to":book["to"],"gapDetails":book["gapDetails"],"truncated":book["truncated"],"retentionLimited":book["retentionLimited"],
    "changes":total,"recent":transitions,"omittedChanges":total.saturating_sub(limit),"byEvidence":counts,"offNearPresence":candidates,
    "ruleActivity":summary["rules"],"switchChatter":summary["switchChatter"],"rapidReceipts":summary["rapidReceipts"],"longOn":summary["longOn"],"advice":summary["advice"],
    "enabledWithoutEvidence":quiet,"duplicateLogic":duplicates.values().filter(|a|a.len()>1).collect::<Vec<_>>(),"unconnectedOutputs":disconnected,
    "repeatedActionCandidates":repeats,"causalityProven":false,"currentGraphMapping":true,"execute":false,
    "note":"按当前规则和房间匹配。回执、最近有人、快速开关都仅供排查。缺失回执不能判为手动，未见活动不能判为失效。"});
    if let Some(selected) = selected {
        for k in [
            "ruleActivity",
            "enabledWithoutEvidence",
            "unconnectedOutputs",
            "duplicateLogic",
            "advice",
        ] {
            result.as_object_mut().unwrap().shift_remove(k);
        }
        for k in ["switchChatter", "longOn", "repeatedActionCandidates"] {
            if let Some(items) = result[k].as_array_mut() {
                items.retain(|v| v["did"] == selected)
            }
        }
        result
            .as_object_mut()
            .unwrap()
            .shift_remove("rapidReceipts");
    }
    Ok(result)
}
pub(super) async fn run(c: &dyn Tools, device: Option<&str>, args: &[&str]) -> Result<Value> {
    let (mut days, mut ignore, mut out) = ("1", None, None);
    for pair in args.chunks(2) {
        match pair {
            ["--days", d] if (1..=90).contains(&d.parse::<u64>().map_err(|_| BAD)?) => days = d,
            ["--ignore", p] if device.is_none() => ignore = Some(file(p)?),
            ["--out", p] => out = Some(*p),
            _ => return Err(BAD),
        }
    }
    let key = analyze::verified_hub(c).await?;
    let graphs = analyze::graphs(c).await?;
    let devices = c
        .call("mijia_get_devices", json!({"response_format":"json"}))
        .await?;
    let history = journal::run(c, "export", &["--days", days]).await?;
    if history["hubKey"] != key || devices["truncated"] == true {
        return Err(Error::Replaced);
    }
    let mut report = timeline(&history, &graphs, &devices, device)?;
    if device.is_none() {
        report["conflicts"] = analyze::reviewed(analyze::offline_audit(&graphs)?, ignore.as_ref())?;
        report["rulesScanned"] = json!(graphs.as_object().ok_or(BAD)?.len());
        report["health"] = c
            .call(
                "mijia_health_check",
                json!({"enabledOnly":true,"includeBackups":false}),
            )
            .await?;
        report["localConflicts"] = home::status(c, json!({"section":"inspect","op":"conflicts"}))
            .await
            .unwrap_or_default();
    }
    if analyze::verified_hub(c).await? != key {
        return Err(Error::Replaced);
    }
    if let Some(path) = out {
        save(path, &report)?;
        return Ok(
            json!({"file":path,"changes":report["changes"],"issues":report["conflicts"]["count"],"gaps":history["gaps"],"truncated":history["truncated"],"execute":false}),
        );
    }
    Ok(report)
}
#[test]
fn matches_only_exact_ports_and_preserves_ambiguity() {
    let devices = json!({"devices":[{"did":"a","name":"A","category":"light","roomName":"R"},{"did":"p","category":"occupancy-sensor","roomName":"R"}]});
    let graph = json!({"graph":{"cfg":{"enable":true},"nodes":[{"id":"out","type":"deviceOutput","props":{"did":"a","siid":2,"piid":1,"value":false}}]}});
    let graphs = json!({"x":graph,"y":graph,"z":graph});
    let mut book = json!({"activity":[{"kind":"receipt","rule":"x","nodeId":"out","at":1500},{"kind":"receipt","rule":"y","nodeId":"out","at":1600},{"kind":"receipt","rule":"z","nodeId":"out","at":90000}],"readings":[{"did":"p","siid":2,"piid":1,"observedAt":0,"name":"occupancy-status","value":1},{"did":"a","siid":2,"piid":1,"observedAt":1,"name":"on","value":true},{"did":"a","siid":2,"piid":1,"observedAt":2000,"name":"on","value":false}]});
    let v = timeline(&book, &graphs, &devices, Some("a")).unwrap();
    assert_eq!(v["offNearPresence"][0]["evidence"], "multiple_receipts");
    book["readings"][1]["piid"] = json!(3);
    assert_eq!(
        timeline(&book, &graphs, &devices, None).unwrap()["changes"],
        0
    );
}

#[test]
fn receipt_limit_applies_after_matching_the_value() {
    let devices = json!({"devices":[{"did":"a","name":"Lamp"}]});
    let graph = |value: bool| json!({"graph":{"cfg":{"enable":true},"nodes":[{"id":"out","type":"deviceOutput","props":{"did":"a","siid":2,"piid":1,"value":value}}]}});
    let graphs = json!({"off":graph(false),"on":graph(true)});
    for count in [1, 17] {
        let events=(0..16+count).map(|n|json!({"at":1500+n,"kind":"receipt","rule":if n<16 {"off"}else{"on"},"nodeId":"out"})).collect::<Vec<_>>();
        let book = json!({"activity":events,"readings":[{"did":"a","siid":2,"piid":1,"observedAt":1,"name":"on","value":false},{"did":"a","siid":2,"piid":1,"observedAt":2000,"name":"on","value":true}]});
        let report = timeline(&book, &graphs, &devices, Some("a")).unwrap();
        let row = &report["recent"][0];
        assert_eq!(row["matchingReceiptCount"], count);
        assert_eq!(
            row["matchingReceipts"].as_array().unwrap().len(),
            count.min(16) as usize
        );
        assert_eq!(row["receiptsTruncated"], count > 16);
        assert_eq!(row["matchingReceipts"][0]["rule"], "on");
        assert_eq!(
            row["evidence"],
            if count == 1 {
                "matching_receipt"
            } else {
                "multiple_receipts"
            }
        );
    }
}
