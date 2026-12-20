//! Restore material stays on the invoking machine and never contains a gateway
//! credential, the private policy, or a command to apply changes.
use super::{Error, Result, Tools, Value, home, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::Path,
};
const BAD: Error = Error::Protocol("incomplete rule export");
const FILE: Error = Error::Storage("private snapshot file, use an unused filename");
const MAX: usize = 32 * 1024 * 1024;
async fn graphs(client: &dyn Tools) -> Result<Value> {
    let listing = client
        .call("mijia_get_graphs", json!({"response_format":"json"}))
        .await?;
    let entries = listing["graphs"].as_array().ok_or(BAD)?;
    if listing["truncated"] == true || listing["count"].as_u64() != Some(entries.len() as u64) {
        return Err(BAD);
    }
    let mut out = json!({});
    for d in entries {
        let name = d["name"].as_str().ok_or(BAD)?.trim();
        if name.to_ascii_uppercase().ends_with("BAK") || name.ends_with("备份") {
            continue;
        }
        let id = d["id"].as_str().ok_or(BAD)?;
        if out.get(id).is_some() {
            return Err(BAD);
        }
        let mut v = client
            .call(
                "mijia_get_graph",
                json!({"id":id,"detail":"full","format":"json"}),
            )
            .await?;
        if v["graph"]["id"] != id
            || v["graph"]["cfg"]["enable"] != d["enable"]
            || !v["graph"]["nodes"].is_array()
            || !v["hash"].is_string()
            || !v["layoutHash"].is_string()
        {
            return Err(BAD);
        }
        v["name"] = json!(name);
        out[id] = v;
    }
    Ok(out)
}
fn var_defs(input: &Value) -> Result<Value> {
    let rows = input["variables"].as_array().ok_or(BAD)?;
    if input["truncated"] == true || input["count"].as_u64() != Some(rows.len() as u64) {
        return Err(BAD);
    }
    let mut result = json!({});
    for r in rows {
        let id = r["id"].as_str().ok_or(BAD)?;
        result[id] = json!({"type":r["type"],"name":r["name"],"scope":r["scope"]});
    }
    Ok(result)
}
pub(super) async fn backup(client: &dyn Tools, path: &Path) -> Result<Value> {
    if path.try_exists().map_err(|_| FILE)? {
        return Err(FILE);
    }
    let rules = graphs(client).await?;
    let scopes = client
        .call(
            "mijia_call_api",
            json!({"method":"getVarScopeList","params":{}}),
        )
        .await?;
    let available = scopes["result"]["scopes"]
        .as_array()
        .filter(|_| scopes["truncated"] != true)
        .ok_or(BAD)?;
    let mut defs = json!({});
    for scope in std::iter::once("global".to_owned()).chain(
        rules
            .as_object()
            .ok_or(BAD)?
            .keys()
            .map(|k| format!("R{k}")),
    ) {
        if !available.iter().any(|v| v == &scope) {
            continue;
        }
        let data = client
            .call(
                "mijia_get_variables",
                json!({"scope":scope,"response_format":"json"}),
            )
            .await?;
        defs[scope] = var_defs(&data)?;
    }
    let mut out = json!({"format":"mijia-rules-v1","rules":rules,"variables":defs});
    let encoded = serde_json::to_vec(&out).map_err(|_| FILE)?;
    if encoded.len() > MAX {
        return Err(FILE);
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| FILE)?;
    tmp.write_all(&encoded)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| FILE)?;
    tmp.persist_noclobber(path).map_err(|_| FILE)?;
    let count = out["rules"].take().as_object().ok_or(BAD)?.len();
    Ok(
        json!({"file":path,"graphs":count,"bytes":encoded.len(),"includesLiveValues":false,"includesBackups":false}),
    )
}
fn open(p: &Value) -> Result<Value> {
    let path = Path::new(p.as_str().ok_or(FILE)?);
    let meta = path.symlink_metadata().map_err(|_| FILE)?;
    if !meta.is_file() || meta.len() > MAX as u64 {
        return Err(FILE);
    }
    let mut raw = vec![];
    std::fs::File::open(path)
        .map_err(|_| FILE)?
        .take(MAX as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| FILE)?;
    let v: Value = serde_json::from_slice(&raw).map_err(|_| FILE)?;
    if v["format"] != "mijia-rules-v1" || !v["variables"].is_object() || !v["rules"].is_object() {
        return Err(FILE);
    }
    Ok(v)
}
pub(super) fn diff(w: &Value) -> Result<Value> {
    let left = open(&w[1])?;
    let right = open(&w[2])?;
    let a = left["rules"].as_object().ok_or(FILE)?;
    let b = right["rules"].as_object().ok_or(FILE)?;
    let mut items = vec![];
    for k in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        let (l, r) = (&left["rules"][k], &right["rules"][k]);
        if l != r {
            items.push(json!({"id":k,"added":l.is_null(),"removed":r.is_null(),"logic":l["hash"]!=r["hash"],"layout":l["layoutHash"]!=r["layoutHash"],"renamed":l["name"]!=r["name"],"enabledChanged":l["graph"]["cfg"]["enable"]!=r["graph"]["cfg"]["enable"]}));
        }
    }
    Ok(json!({"changes":items,"variablesChanged":left["variables"]!=right["variables"]}))
}
fn inspect(rules: &Value) -> Value {
    let mut writers: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut readers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut revisions: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut clocks: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (id, r) in rules.as_object().into_iter().flatten() {
        if r["graph"]["cfg"]["enable"] != true {
            continue;
        }
        let name = r["name"].as_str().unwrap_or(id);
        if let Some(h) = r["hash"].as_str() {
            revisions
                .entry(h.into())
                .or_default()
                .push(name.to_string());
        }
        for n in r["graph"]["nodes"].as_array().into_iter().flatten() {
            let p = &n["props"];
            let var = || {
                format!(
                    "variable/{}/{}",
                    p["scope"].as_str().unwrap_or(id),
                    p["id"].as_str().unwrap_or("")
                )
            };
            let key = match n["type"].as_str() {
                Some("deviceOutput") if p.get("piid").is_some() => {
                    format!("device/{}/{}/{}", p["did"], p["siid"], p["piid"])
                }
                Some("varSetNumber" | "varSetString" | "deviceInputSetVar" | "deviceGetSetVar") => {
                    var()
                }
                Some("varChange") => {
                    readers.entry(var()).or_default().insert(name.into());
                    continue;
                }
                Some("alarmClock") => {
                    clocks
                        .entry(p.to_string())
                        .or_default()
                        .insert(name.to_string());
                    continue;
                }
                _ => continue,
            };
            let constant = p["value"]
                .as_bool()
                .map(Value::Bool)
                .or_else(|| p["value"].as_f64().map(|v| json!(v)));
            writers
                .entry(key)
                .or_default()
                .push(json!({"rule":name,"node":n["id"],"constant":constant}));
        }
    }
    let mut alerts = vec![];
    for r in rules
        .as_object()
        .into_iter()
        .flat_map(|v| v.values())
        .filter(|v| v["graph"]["cfg"]["enable"] == true)
    {
        for n in r["graph"]["nodes"].as_array().into_iter().flatten() {
            let p = &n["props"];
            if matches!(
                n["type"].as_str(),
                Some("deviceGet" | "varGet" | "varChange" | "deviceInput")
            ) && p["operator"] == "between"
                && p["v1"]
                    .as_f64()
                    .zip(p["v2"].as_f64())
                    .is_some_and(|(lo, hi)| lo > hi)
            {
                alerts.push(json!({"type":"inverted_range","rule":r["name"],"node":n["id"]}));
            }
        }
    }
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (address, rows) in writers {
        let names = rows
            .iter()
            .filter_map(|r| r["rule"].as_str())
            .collect::<BTreeSet<_>>();
        if let Some(dest) = readers.get(&address) {
            for n in &names {
                edges
                    .entry(n.to_string())
                    .or_default()
                    .extend(dest.iter().cloned());
            }
        }
        if names.len() > 1 {
            let opposing = rows
                .iter()
                .filter(|i| !i["constant"].is_null())
                .map(|i| i["constant"].to_string())
                .collect::<BTreeSet<_>>()
                .len()
                > 1;
            alerts.push(json!({"type":if opposing{"different_values"}else{"shared_target"},"target":address,"writers":rows}))
        }
    }
    for (from, next) in &edges {
        for to in next {
            if from <= to && edges.get(to).is_some_and(|e| e.contains(from)) {
                alerts.push(json!({"type":"potential_feedback","rules":[from,to]}))
            }
        }
    }
    for names in revisions.values().filter(|v| v.len() > 1) {
        alerts.push(json!({"type":"same_revision","rules":names}))
    }
    for names in clocks.values().filter(|v| v.len() > 1) {
        alerts.push(json!({"type":"same_clock","rules":names}))
    }
    json!({"count":alerts.len(),"candidates":alerts,"staticOnly":true,"note":"Shared targets and possible cycles need review. Guard conditions can be exclusive."})
}
pub(super) async fn conflicts(client: &dyn Tools) -> Result<Value> {
    let raw = graphs(client).await?;
    let mut out = inspect(&raw);
    out["scanned"] = json!(raw.as_object().ok_or(BAD)?.len());
    out["local"] = home::status(client, json!({"section":"inspect","op":"conflicts"}))
        .await
        .unwrap_or(json!({"available":false}));
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn graph_analysis_is_static_and_ignores_disabled() {
        let node = |v: bool, enabled: bool| json!({"graph":{"cfg":{"enable":enabled},"nodes":[{"type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"value":v}}]}});
        let r = inspect(&json!({"a":node(true,true),"b":node(false,true),"c":node(false,false)}));
        assert_eq!(r["count"], 1);
        assert_eq!(r["candidates"][0]["type"], "different_values");
        assert_eq!(r["candidates"][0]["writers"].as_array().unwrap().len(), 2);
    }
    #[test]
    fn exported_definitions_have_no_live_values() {
        assert!(
            !var_defs(
                &json!({"count":1,"variables":[{"id":"x","type":"string","value":"private"}]})
            )
            .unwrap()
            .to_string()
            .contains("private")
        )
    }
}
