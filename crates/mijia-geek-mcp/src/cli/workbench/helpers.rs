use super::*;
use mijia_rules::nodes::WireIndex;
use std::collections::{BTreeMap, BTreeSet};

fn localize(v: &mut Value, prefix: &str) {
    match v {
        Value::Object(map) => {
            if let Some(s) = map.get_mut("scope")
                && s.as_str().is_some_and(|k| k == "rule" || k == "$R")
            {
                *s = json!(prefix)
            }
            for x in map.values_mut() {
                localize(x, prefix)
            }
        }
        Value::Array(items) => {
            for x in items {
                localize(x, prefix)
            }
        }
        _ => {}
    }
}
/// Merge card IDs, keep global variables shared and scope unbound local variables.
pub(super) fn rehearse(graphs: &[Value], events: &Value) -> Result<Value> {
    let mut net = vec![];
    let mut seen = BTreeSet::new();
    let mut index = BTreeMap::new();
    let mut disabled = vec![];
    for (i, g) in graphs.iter().enumerate() {
        let prefix = format!("g{i}");
        let rule = g["id"].as_str().unwrap_or(&prefix);
        if !seen.insert(rule.to_string()) {
            return Err(Error::Invalid("duplicate rule in rehearsal"));
        }
        if g["cfg"]["enable"] == false {
            disabled.push(rule.to_string());
            continue;
        }
        let nodes = g["nodes"].as_array().ok_or(BAD)?;
        let hash = simulation::revision(g);
        let ix = WireIndex::new(nodes);
        for n in nodes {
            let mut card = n.clone();
            let name = format!("{prefix}_{}", n["id"].as_str().ok_or(BAD)?);
            card["id"] = json!(name);
            index.insert(name, json!({"rule":rule,"hash":hash,"card":n["id"]}));
            localize(&mut card["props"], &format!("R{rule}"));
            if let Some(outputs) = card.get_mut("outputs").and_then(Value::as_object_mut) {
                for wires in outputs.values_mut() {
                    for w in wires.as_array_mut().ok_or(BAD)? {
                        let raw = w.as_str().ok_or(BAD)?;
                        if ix.destination(raw).is_none() {
                            return Err(BAD);
                        }
                        *w = json!(format!("{prefix}_{raw}"));
                    }
                }
            }
            net.push(card);
            if net.len() > 2048 {
                return Err(BAD);
            }
        }
    }
    if net.is_empty() {
        return Err(Error::Invalid("no enabled rules to simulate"));
    }
    let mut out = simulation::simulate(&json!({"nodes":net}), events)
        .map_err(|_| Error::Invalid("invalid combined graph or scenario"))?;
    for k in ["actions", "timeline", "warnings", "timers"] {
        for row in out[k].as_array_mut().into_iter().flatten() {
            if let Some(info) = row["node"].as_str().and_then(|id| index.get(id)) {
                row["rule"] = info["rule"].clone();
                row["hash"] = info["hash"].clone();
                row["node"] = info["card"].clone();
            }
        }
    }
    out["disabledRules"] = json!(disabled);
    out["rules"] = json!(graphs.len());
    out["assumptions"] = json!(
        "Same clock. Simultaneous triggers use input order. Commands do not imply a device response."
    );
    Ok(out)
}
pub(super) async fn suggest(c: &dyn Tools, t: &Value, room: &str) -> Result<Value> {
    if t["format"] != "mijia-room-v1" || room.trim().is_empty() {
        return Err(BAD);
    }
    let mut slots: BTreeMap<&str, Vec<(&str, &Value)>> = BTreeMap::new();
    for card in t["nodes"]
        .as_array()
        .filter(|a| a.len() <= 512)
        .ok_or(BAD)?
    {
        let Some(id) = card["id"].as_str() else {
            return Err(BAD);
        };
        let hint = &t["capabilities"][id];
        if hint.is_null() {
            continue;
        }
        let p = &card["props"];
        let field = if p["aiid"].is_number() {
            "actions"
        } else if p["eiid"].is_number() {
            "events"
        } else {
            "properties"
        };
        slots
            .entry(hint["device"].as_str().ok_or(BAD)?)
            .or_default()
            .push((field, hint));
    }
    let roster = c
        .call("mijia_get_devices", json!({"response_format":"json"}))
        .await?;
    let list = roster["devices"].as_array().ok_or(BAD)?;
    if roster["truncated"] == true || roster["count"] != list.len() {
        return Err(BAD);
    }
    let mut candidates = json!({});
    for k in slots.keys() {
        candidates[k] = json!([])
    }
    let mut missing = vec![];
    for d in list.iter().filter(|d| d["roomName"] == room) {
        let resp = c
            .call(
                "mijia_get_device",
                json!({"dids":[d["did"]],"detail":"full","response_format":"json"}),
            )
            .await?;
        let model = &resp["devices"][0];
        if resp["truncated"] == true
            || model["did"] != d["did"]
            || model["found"] != true
            || !model["specError"].is_null()
        {
            missing.push(&d["did"]);
            continue;
        }
        for (slot, features) in &slots {
            if features.iter().all(|(k, cap)| {
                model[k]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| crate::files::compatible_port(model, p, cap))
                    .count()
                    == 1
            }) {
                candidates[slot]
                    .as_array_mut()
                    .ok_or(BAD)?
                    .push(json!({"did":d["did"],"name":d["name"],"online":d["online"]}));
            }
        }
    }
    let mut bindings = json!({"devices":{},"variables":{},"values":{}});
    for k in slots.keys() {
        let entries = candidates[k].as_array().ok_or(BAD)?;
        let mut selected = Value::Null;
        if let [only] = entries.as_slice()
            && only["online"] == true
            && missing.is_empty()
            && slots
                .keys()
                .filter(|other| {
                    candidates[other][0]["did"] == only["did"]
                        && candidates[other].as_array().is_some_and(|a| a.len() == 1)
                })
                .count()
                == 1
        {
            selected = only["did"].clone();
        }
        bindings["devices"][k] = selected;
    }
    for group in ["variables", "values"] {
        for key in t[group].as_object().ok_or(BAD)?.keys() {
            bindings[group][key] = Value::Null;
        }
    }
    Ok(
        json!({"execute":false,"room":room,"unavailable":missing,"candidates":candidates,"bindings":bindings,"next":"Fill unresolved nulls in bindings and preview rules copy."}),
    )
}
#[test]
fn isolated_nodes_and_blocked_control() {
    let graph = json!({"nodes":[{"id":"s","type":"deviceInput","props":{"did":"button","siid":2,"eiid":1},"outputs":{"output":["lamp.trigger"]}},{"id":"lamp","type":"deviceOutput","props":{"did":"light","siid":2,"piid":1,"value":true}}]});
    let mut s = json!({"untilMs":1000,"events":[{"at":0,"did":"button","siid":2,"eiid":1}]});
    let a = rehearse(&[graph.clone(), graph.clone()], &s).unwrap();
    assert_eq!(a["actions"].as_array().unwrap().len(), 2);
    assert_ne!(a["actions"][0]["rule"], a["actions"][1]["rule"]);
    s["events"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"at":0,"did":"*","online":false}));
    s["events"][0]["did"] = json!("light");
    let b = rehearse(&[graph], &s).unwrap();
    assert_eq!(b["actions"].as_array().unwrap().len(), 0);
    assert_eq!(b["warnings"][0]["code"], "device_offline");
}
pub(super) async fn archive(src: &mut Source, dir: &Path) -> Result<Value> {
    crate::files::daily_archive(src.service().await?, dir).await
}
