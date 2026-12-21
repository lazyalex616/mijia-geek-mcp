//! Accept explicit MIoT actions only. Never turn missing conditions into a scene.
use super::*;
use crate::cli::analyze;
use ring::digest::{SHA256, digest};
use std::collections::{BTreeMap, BTreeSet};

fn id(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(str::to_owned)
        .or_else(|| v.as_u64().map(|n| n.to_string()))
}
fn only(v: &Value, fields: &[&str]) -> bool {
    v.as_object()
        .is_some_and(|m| m.keys().all(|k| fields.contains(&k.as_str())))
}
fn decode(scene: &Value) -> Result<Value> {
    let mut obj = scene.clone();
    if scene.get("raw_data").is_some() {
        if !only(
            scene,
            &["scene_id", "name", "home_id", "raw_data", "cached_at"],
        ) {
            return Err(BAD);
        }
        obj = scene["raw_data"].clone();
        for key in ["scene_id", "home_id", "name"] {
            if let Some(val) = scene.get(key) {
                if !obj.is_object() || obj.get(key).is_some_and(|v| id(v) != id(val)) {
                    return Err(BAD);
                }
                obj[key] = val.clone()
            }
        }
    }
    if !only(
        &obj,
        &[
            "scene_id",
            "id",
            "name",
            "home_id",
            "actions",
            "action_list",
        ],
    ) {
        return Err(BAD);
    }
    if obj.get("id").is_some()
        && obj.get("scene_id").is_some()
        && id(&obj["id"]) != id(&obj["scene_id"])
    {
        return Err(BAD);
    }
    if obj.get("actions").is_some() && obj.get("action_list").is_some() {
        return Err(BAD);
    }
    let actions = obj
        .get("actions")
        .or_else(|| obj.get("action_list"))
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty() && v.len() <= 32)
        .ok_or(BAD)?;
    let mut normalized = vec![];
    for row in actions {
        let value = if only(row, &["method", "params"]) {
            match row["method"].as_str() {
                Some("set_properties") => {
                    let Some([one]) = row["params"].as_array().map(Vec::as_slice) else {
                        return Err(BAD);
                    };
                    if one.get("piid").is_none() {
                        return Err(BAD);
                    }
                    one
                }
                Some("action") if row["params"].get("aiid").is_some() => &row["params"],
                _ => return Err(BAD),
            }
        } else {
            row
        };
        let mut step = value.clone();
        if let Some(n) = step["did"].as_u64() {
            step["did"] = json!(n.to_string())
        }
        normalized.push(step);
    }
    let out = json!({"name":obj["name"],"scene_id":obj.get("scene_id").unwrap_or(&obj["id"]),"home_id":obj["home_id"],"actions":normalized});
    if plans::inspect(&out)?["convertible"] != true {
        return Err(BAD);
    }
    Ok(out)
}
fn entries(v: &Value) -> Result<&[Value]> {
    let items = if v.is_array() {
        v.as_array()
    } else if only(v, &["scenes"]) {
        v["scenes"].as_array()
    } else if v.is_object() {
        return Ok(std::slice::from_ref(v));
    } else {
        None
    };
    items
        .filter(|a| !a.is_empty() && a.len() <= 512)
        .map(Vec::as_slice)
        .ok_or(BAD)
}
fn ids(v: &Value) -> (Option<String>, Option<String>) {
    let inner = v.get("raw_data").unwrap_or(v);
    (
        id(&v["home_id"]).or_else(|| id(&inner["home_id"])),
        id(&v["scene_id"])
            .or_else(|| id(&inner["scene_id"]))
            .or_else(|| id(&inner["id"])),
    )
}
pub(super) fn inventory(v: &Value) -> Result<Value> {
    let mut counts = BTreeMap::new();
    let mut views = vec![];
    for entry in entries(v)? {
        let (home, scene) = ids(entry);
        let decoded = decode(entry);
        let mut devices = BTreeSet::new();
        let mut digest_key = None;
        let mut steps = None;
        if let Ok(x) = &decoded {
            for s in x["actions"].as_array().ok_or(BAD)? {
                if let Some(d) = s["did"].as_str() {
                    devices.insert(d.to_owned());
                }
            }
            steps = x["actions"].as_array().map(Vec::len);
            let canon =
                mijia_rules::revision::canonical(&json!([home, x["actions"]])).map_err(|_| BAD)?;
            let key = hex::encode(digest(&SHA256, canon.as_bytes()));
            *counts.entry(key.clone()).or_insert(0usize) += 1;
            digest_key = Some(key);
        }
        let named = home.is_some() && scene.is_some();
        views.push(json!({"name":entry["name"],"home":home,"id":scene,"devices":devices,"actionCount":steps,
            "fingerprint":digest_key,"readyForLocalPreflight":decoded.is_ok()&&named,
            "status":if !named{"missing_identity"}else if decoded.is_ok(){"needs_local_preflight"}else if entry.get("actions").is_none()&&entry.get("action_list").is_none()&&entry.get("raw_data").is_none(){"inventory_only"}else{"unresolved_conditions_or_actions"}}));
    }
    for item in &mut views {
        item["duplicate"] = json!(item["fingerprint"].as_str().is_some_and(|k| counts[k] > 1));
    }
    Ok(json!({"scenes":views,"execute":false,"cloud":false}))
}
pub(super) async fn import(
    c: &dyn Tools,
    input: &Value,
    home: &str,
    scene: &str,
    out: &str,
) -> Result<Value> {
    let choices: Vec<_> = entries(input)?
        .iter()
        .filter(|s| ids(s) == (Some(home.to_owned()), Some(scene.to_owned())))
        .collect();
    let [one] = choices.as_slice() else {
        return Err(Error::Invalid("select exactly one exported scene and home"));
    };
    let selected = decode(one)
        .map_err(|_| Error::Invalid("unresolved scene, missing actions or conditions"))?;
    if ids(&selected) != ids(one) {
        return Err(BAD);
    }
    let hub = analyze::verified_hub(c).await?;
    let check = plans::inspect(&selected)?;
    let validation = crate::cli::scenario::validate(c, &check["plan"]).await?;
    if analyze::verified_hub(c).await? != hub {
        return Err(Error::Replaced);
    }
    let ok = validation["complete"] == true && validation["execute"] == false;
    if ok {
        save(out, &check["plan"])?;
    }
    Ok(
        json!({"saved":ok,"execute":false,"hubKey":hub,"exportHome":home,"scene":scene,"orderPreserved":true,
        "stepCount":selected["actions"].as_array().map(Vec::len),"preflight":validation,"homeMatch":"operator_selected","cloud":false}),
    )
}
pub(super) async fn group(
    c: &dyn Tools,
    verb: &str,
    name: &str,
    did: &str,
    tail: &[&str],
) -> Result<Value> {
    let hub = analyze::verified_hub(c).await?;
    let pref = c
        .call("mijia_device_preferences", json!({"action":"list"}))
        .await?;
    let before = pref["groups"][name]["dids"]
        .as_array()
        .ok_or(Error::Invalid("choose an existing static group"))?;
    let add = verb == "add";
    let mut after = before.clone();
    if add {
        if after.iter().any(|v| v == did)
            || after.len() >= 512
            || plans::device(c, did).await?["did"] != did
        {
            return Err(BAD);
        }
        after.push(json!(did));
    } else {
        after.retain(|v| v != did);
        if after.is_empty() || after.len() + 1 != before.len() {
            return Err(BAD);
        }
    }
    let args = json!({"action":"edit_group","expected_dids":before,"name":name,"add":add,"did":did,"hub_key":hub});
    let plan = hex::encode(digest(&SHA256, args.to_string().as_bytes()));
    if analyze::verified_hub(c).await? != hub {
        return Err(Error::Replaced);
    }
    let executed = match tail {
        [] | ["--dry-run"] => false,
        ["--execute", "--plan", a] if *a == plan => {
            let result = c.call("mijia_device_preferences", args).await?;
            if result["groups"][name]["dids"] != json!(after) {
                return Err(Error::Conflict("group needs reconciliation"));
            }
            true
        }
        _ => return Err(BAD),
    };
    Ok(
        json!({"name":name,"before":before,"after":after,"plan":plan,"executed":executed,"deviceActions":0}),
    )
}
#[test]
fn never_flattens_conditions_or_multi_property_commands() {
    let step =
        json!({"method":"set_properties","params":[{"did":123,"siid":2,"piid":1,"value":true}]});
    let mut scene = json!({"home_id":1,"scene_id":2,"name":"lamp","action_list":[step]});
    assert_eq!(decode(&scene).unwrap()["actions"][0]["did"], "123");
    assert_eq!(
        inventory(&json!([scene, scene])).unwrap()["scenes"][1]["duplicate"],
        true
    );
    scene["conditions"] = json!([]);
    assert!(decode(&scene).is_err());
    assert_eq!(
        inventory(&json!([{"home_id":1,"scene_id":2,"name":"test"}])).unwrap()["scenes"][0]["status"],
        "inventory_only"
    );
    assert!(decode(&json!({"home_id":2,"raw_data":{"home_id":1,"actions":[step]}})).is_err());
    assert!(decode(&json!({"actions":[{"method":"set_properties","params":[{},{}]}]})).is_err());
}
