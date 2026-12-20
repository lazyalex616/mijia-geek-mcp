//! Restore material stays on the invoking machine and never contains a gateway
//! credential, the private policy, or a command to apply changes.
mod evidence;
mod review;
use super::conflict::inspect;
use super::{Error, Result, Tools, Value, home, json};
pub(super) use review::reviewed;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::Path,
};
const BAD: Error = Error::Protocol("incomplete rule export");
const FILE: Error = Error::Storage("private snapshot file, use an unused filename");
const MAX: usize = 32 * 1024 * 1024;
pub(super) async fn graphs(client: &dyn Tools) -> Result<Value> {
    let listing = client
        .call("mijia_get_graphs", json!({"response_format":"json"}))
        .await?;
    let entries = listing["graphs"].as_array().ok_or(BAD)?;
    if listing["truncated"] == true || listing["count"].as_u64() != Some(entries.len() as u64) {
        return Err(BAD);
    }
    let mut out = json!({});
    let mut hub = None;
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
        if v["truncated"] == true
            || v["graph"]["id"] != id
            || v["graph"]["cfg"]["enable"] != d["enable"]
            || !v["graph"]["nodes"].is_array()
            || !v["hash"].is_string()
            || !v["layoutHash"].is_string()
        {
            return Err(BAD);
        }
        if let Some(key) = v.get("hubKey") {
            if hub.as_ref().is_some_and(|prev| prev != key) {
                return Err(Error::Replaced);
            }
            hub = Some(key.clone());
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
        if result.get(id).is_some() {
            return Err(BAD);
        }
        result[id] = json!({"type":r["type"],"name":r["userData"]["name"].as_str().or_else(||r["name"].as_str()),"scope":r["scope"]});
    }
    Ok(result)
}
fn valid_hub(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}
pub(super) async fn verified_hub(client: &dyn Tools) -> Result<String> {
    let status = client.call("mijia_status", json!({"verify":true})).await?;
    if status["responsive"] != true || status["connected"] != true {
        return Err(Error::Disconnected);
    }
    status["hubKey"]
        .as_str()
        .filter(|k| valid_hub(k))
        .map(str::to_owned)
        .ok_or(BAD)
}
async fn definitions(client: &dyn Tools, rules: &Value) -> Result<Value> {
    let scopes = client
        .call(
            "mijia_call_api",
            json!({"method":"getVarScopeList","params":{}}),
        )
        .await?;
    let available = scopes["result"]
        .get("scopes")
        .unwrap_or(&scopes["result"])
        .as_array()
        .filter(|_| scopes["truncated"] != true)
        .ok_or(BAD)?;
    if available
        .iter()
        .any(|s| s.as_str().is_none_or(|k| k.trim().is_empty()))
    {
        return Err(BAD);
    }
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
    Ok(defs)
}
pub(crate) async fn backup(client: &dyn Tools, path: &Path) -> Result<Value> {
    if path.try_exists().map_err(|_| FILE)? {
        return Err(FILE);
    }
    let hub = verified_hub(client).await?;
    let rules = graphs(client).await?;
    if !rules
        .as_object()
        .ok_or(BAD)?
        .values()
        .all(|g| g["hubKey"] == hub)
    {
        return Err(BAD);
    }
    let defs = definitions(client, &rules).await?;
    let again = graphs(client).await?;
    if !mijia_rules::same_value(&rules, &again)
        || verified_hub(client).await? != hub
        || !mijia_rules::same_value(&defs, &definitions(client, &again).await?)
        || verified_hub(client).await? != hub
    {
        return Err(Error::Conflict(
            "rules, variable definitions or hub changed during backup",
        ));
    }
    let mut out = json!({"format":"mijia-rules-v1","hubKey":hub,"rules":rules,"variables":defs});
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
    if raw.len() > MAX
        || v.get("hubKey")
            .is_some_and(|k| k.as_str().is_none_or(|s| !valid_hub(s)))
        || v["format"] != "mijia-rules-v1"
        || !v["variables"].is_object()
        || !v["rules"].is_object()
    {
        return Err(FILE);
    }
    Ok(v)
}
pub(crate) fn diff(w: &Value) -> Result<Value> {
    let left = open(&w[1])?;
    let right = open(&w[2])?;
    if left["hubKey"].is_string()
        && right["hubKey"].is_string()
        && left["hubKey"] != right["hubKey"]
    {
        return Err(Error::Conflict("backups from different hubs"));
    }
    let a = left["rules"].as_object().ok_or(FILE)?;
    let b = right["rules"].as_object().ok_or(FILE)?;
    let mut items = vec![];
    for k in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        let (l, r) = (&left["rules"][k], &right["rules"][k]);
        // 0.8 snapshots predate hubKey. An envelope change, output formatting
        // or a last-opened timestamp does not constitute an automation edit.
        let old = l["graph"]["nodes"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let new = r["graph"]["nodes"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if (!l.is_null() && !l["graph"]["nodes"].is_array())
            || (!r.is_null() && !r["graph"]["nodes"].is_array())
        {
            return Err(FILE);
        }
        let changes = mijia_rules::diff::Changes::between(old, new).map_err(|_| BAD)?;
        let renamed = l["name"] != r["name"];
        let enabled = l["graph"]["cfg"]["enable"] != r["graph"]["cfg"]["enable"];
        let logic = l["hash"] != r["hash"];
        let layout = l["layoutHash"] != r["layoutHash"];
        if !(changes.any() || renamed || enabled || logic || layout || l.is_null() != r.is_null()) {
            continue;
        }
        let prior: BTreeMap<_, _> = old
            .iter()
            .filter_map(|n| Some((n["id"].as_str()?, n)))
            .collect();
        let changed = changes
            .changed
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let mut edits = vec![];
        for card in new {
            let id = card["id"].as_str().ok_or(BAD)?;
            if !changed.contains(id) {
                continue;
            }
            let previous = prior.get(id).ok_or(BAD)?;
            let mut fields = json!({});
            let keys = previous
                .as_object()
                .ok_or(BAD)?
                .keys()
                .chain(card.as_object().ok_or(BAD)?.keys())
                .collect::<BTreeSet<_>>();
            for field in keys {
                let (mut a, mut b) = (previous[field].clone(), card[field].clone());
                if field == "cfg" {
                    for cfg in [&mut a, &mut b] {
                        if let Some(obj) = cfg.as_object_mut() {
                            obj.shift_remove("pos");
                        }
                    }
                }
                if !mijia_rules::same_value(&a, &b)
                    || previous.get(field).is_none() != card.get(field).is_none()
                {
                    fields[field] = json!({"before":a,"after":b});
                }
            }
            edits.push(json!({"id":id,"fields":fields}));
        }
        items.push(json!({"id":k,"cards":changes,"edits":edits,"added":l.is_null(),"removed":r.is_null(),"logic":logic,"layout":layout,"renamed":renamed,"enabledChanged":enabled}));
    }
    let mut variables = vec![];
    let (l, r) = (&left["variables"], &right["variables"]);
    for scope in l
        .as_object()
        .ok_or(FILE)?
        .keys()
        .chain(r.as_object().ok_or(FILE)?.keys())
        .collect::<BTreeSet<_>>()
    {
        let defs = |d: &Value| {
            d[scope]
                .as_object()
                .map(|m| m.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
        };
        for key in defs(l).into_iter().chain(defs(r)).collect::<BTreeSet<_>>() {
            if l[scope][&key] != r[scope][&key] {
                variables.push(
                    json!({"scope":scope,"id":key,"before":l[scope][&key],"after":r[scope][&key]}),
                )
            }
        }
    }
    Ok(
        json!({"changes":items,"variables":variables,"hubVerified":left["hubKey"].is_string()&&right["hubKey"]==left["hubKey"],"variablesChanged":left["variables"]!=right["variables"]}),
    )
}
pub(super) fn offline_audit(raw: &Value) -> Result<Value> {
    let mut out = inspect(raw);
    out["scanned"] = json!(raw.as_object().ok_or(BAD)?.len());
    review::label(raw, &mut out)?;
    Ok(out)
}
pub(super) async fn conflicts(client: &dyn Tools, evidence: bool) -> Result<Value> {
    let raw = graphs(client).await?;
    let mut out = offline_audit(&raw)?;
    if evidence {
        evidence::annotate(client, &raw, &mut out).await?;
    }
    out["local"] = home::status(client, json!({"section":"inspect","op":"conflicts"}))
        .await
        .unwrap_or(json!({"available":false}));
    Ok(out)
}
#[cfg(test)]
mod tests;
