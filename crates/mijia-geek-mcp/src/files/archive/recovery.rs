//! Select complete rules from the captured snapshot. References never imply
//! permission to roll back a device, variable, or a different graph.
use super::*;
use selection::{Filter, devices_in};

fn same_hub(old: &Value, new: &Value) -> Result<()> {
    if old["hubKey"] != new["hubKey"] {
        return Err(Error::Conflict("snapshots belong to different hubs"));
    }
    Ok(())
}

fn changes(a: &Value, b: &Value, ids: &BTreeSet<String>, narrow: bool) -> Result<Value> {
    same_hub(a, b)?;
    let (mut left, mut right) = (a.clone(), b.clone());
    for image in [&mut left, &mut right] {
        bundle::subset(image, ids, false)?;
    }
    if narrow {
        // Compare definitions on the union of both reference sets. Removing a
        // consumer alone is not proof that its variable definition disappeared.
        let mut fields = BTreeSet::new();
        for view in [&left, &right] {
            for (s, k, ..) in references(view)? {
                fields.insert((s, k));
            }
        }
        let scopes = ids
            .iter()
            .map(|id| format!("R{id}"))
            .collect::<BTreeSet<_>>();
        for view in [&mut left, &mut right] {
            let vars = view["variables"].as_object_mut().ok_or(BAD)?;
            for (s, defs) in vars.iter_mut() {
                if !scopes.contains(s) {
                    defs.as_object_mut()
                        .ok_or(BAD)?
                        .retain(|k, _| fields.contains(&(s.clone(), k.clone())));
                }
            }
            vars.retain(|_, v| v.as_object().is_some_and(|x| !x.is_empty()));
        }
    }
    let tmp = tempfile::tempdir().map_err(|_| IO)?;
    let l = tmp.path().join("a.json");
    let r = tmp.path().join("b.json");
    history::persist(&l, left.to_string().as_bytes(), false)?;
    history::persist(&r, right.to_string().as_bytes(), false)?;
    let mut report = crate::cli::snapshot_diff(&json!(["diff", l, r]))?;
    report["references"] = affected(&left, &right)?;
    report["selected"] = json!(ids);
    report["execute"] = json!(false);
    Ok(report)
}
fn partial(body: &Value) -> bool {
    body["snapshot"]["selection"].is_object() && body["snapshot"]["selection"]["all"] != true
}
fn diff(a: &Value, b: &Value, filter: &Filter) -> Result<Value> {
    let mut ids = filter.select(a)?;
    let right = filter.select(b)?;
    if !partial(a) {
        ids.extend(right);
    }
    if partial(b) {
        ids.retain(|id| b["rules"].get(id).is_some());
    }
    filter.require(&ids)?;
    let mut result = changes(
        a,
        b,
        &ids,
        partial(a) || partial(b) || !matches!(filter, Filter::All),
    )?;
    result["limitedSelection"] = json!(partial(a) || partial(b));
    Ok(result)
}
pub(super) fn offline(first: &Path, second: &Path, filter: &Filter) -> Result<Value> {
    let (a, _) = bundle::open(first)?;
    let (b, _) = bundle::open(second)?;
    diff(&a, &b, filter)
}
pub(super) async fn compare(
    c: &dyn Tools,
    hub: &str,
    path: &Path,
    filter: &Filter,
) -> Result<Value> {
    let (old, _) = bundle::open(path)?;
    if old["hubKey"] != hub {
        return Err(Error::Replaced);
    }
    diff(&old, &bundle::live(c, hub).await?, filter)
}

fn variable_issues(image: &Value, old: &Value, now: &Value) -> Result<Vec<Value>> {
    let mut issues = Vec::new();
    for r in mijia_rules::validation::references(image["graph"]["nodes"].as_array().ok_or(BAD)?) {
        let before = &old["variables"][r.scope][r.id];
        let after = &now["variables"][r.scope][r.id];
        if !before.is_object() || before != after || r.expected.is_some_and(|t| after["type"] != t)
        {
            issues.push(
                json!({"scope":r.scope,"id":r.id,"card":r.node["id"],"missingOrChanged":true}),
            );
        }
    }
    Ok(issues)
}
async fn confirm_variables(c: &dyn Tools, old: &Value, id: &str) -> Result<()> {
    let image = &old["rules"][id];
    let mut actual = json!({});
    let scopes =
        mijia_rules::validation::references(image["graph"]["nodes"].as_array().ok_or(BAD)?)
            .into_iter()
            .map(|r| r.scope)
            .collect::<BTreeSet<_>>();
    for scope in scopes {
        let reply = c
            .call(
                "mijia_get_variables",
                json!({"scope":scope,"response_format":"json"}),
            )
            .await?;
        let rows = reply["variables"].as_array().ok_or(BAD)?;
        if reply["count"] != rows.len() || reply["truncated"] == true || reply["scope"] != scope {
            return Err(BAD);
        }
        for v in rows {
            let k = v["id"].as_str().ok_or(BAD)?;
            if actual["variables"][scope].get(k).is_some() {
                return Err(BAD);
            }
            actual["variables"][scope][k] = json!({"type":v["type"],"scope":v["scope"],"name":v["userData"]["name"].as_str().or_else(||v["name"].as_str())});
        }
    }
    if !variable_issues(image, old, &actual)?.is_empty() {
        return Err(Error::Conflict("variable definition changed after preview"));
    }
    Ok(())
}

pub(super) async fn recover(
    c: &dyn Tools,
    hub: &str,
    path: &Path,
    filter: &Filter,
    expected: Option<&str>,
) -> Result<Value> {
    let (old, index) = bundle::open(path)?;
    if old["hubKey"] != hub {
        return Err(Error::Replaced);
    }
    let ids = filter.select(&old)?;
    filter.require(&ids)?;
    let live = bundle::live(c, hub).await?;
    let mut result = changes(
        &live,
        &old,
        &ids,
        partial(&old) || !matches!(filter, Filter::All),
    )?;
    result["direction"] = json!("live-to-archive");
    result["preserved"] = json!([
        "currentName",
        "enabled",
        "definitions",
        "variableValues",
        "otherRules",
        "deviceState"
    ]);
    result["executed"] = json!(false);
    let mut blocked = vec![];
    let mut proposals = vec![];
    let mut pending = vec![];
    let mut changed = vec![];
    let mut inputs = vec![];
    for id in &ids {
        let prior = &old["rules"][id];
        let current = &live["rules"][id];
        if current.is_null() {
            blocked.push(json!({"id":id,"reason":"missing_or_backup_rule"}));
            continue;
        }
        inputs.push(json!([
            id,
            current["hash"],
            current["layoutHash"],
            current["graph"]["cfg"]["userData"]["name"],
            current["graph"]["cfg"]["enable"]
        ]));
        if prior["hash"] == current["hash"] && prior["layoutHash"] == current["layoutHash"] {
            continue;
        }
        let mismatches = variable_issues(prior, &old, &live)?;
        let devices = devices_in(prior)?;
        let missing = devices
            .iter()
            .copied()
            .filter(|d| {
                let fresh = &live["snapshot"]["devices"][*d];
                let saved = &old["snapshot"]["devices"][*d];
                fresh.is_null()
                    || (old["snapshot"]["devices"].is_object()
                        && (saved.is_null()
                            || saved["model"] != fresh["model"]
                            || matches!(filter, Filter::Room(_)) && saved["room"] != fresh["room"]))
            })
            .collect::<Vec<_>>();
        if !missing.is_empty() || !mismatches.is_empty() {
            blocked.push(json!({"id":id,"reason":"dependency_changed","devices":missing,"variables":mismatches}));
            continue;
        }
        let file = path.join(bundle::relative(&index["versions"][id])?);
        let mut review = workflow::restore(c, hub, &file, None).await?;
        if review["base"] != json!([current["hash"], current["layoutHash"]])
            || review["preview"]["wouldCreateVariables"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
        {
            return Err(Error::Conflict("recovery preflight changed"));
        }
        review["devices"] = json!(devices);
        if review["base"] == json!([review["preview"]["hash"], review["preview"]["layoutHash"]]) {
            continue;
        }
        changed.push(id.clone());
        pending.push((file, review["plan"].as_str().ok_or(BAD)?.to_owned()));
        proposals.push(review);
    }
    workflow::recheck(c, hub).await?;
    result["blocked"] = json!(blocked);
    result["previews"] = json!(proposals);
    result["wholeRules"] = json!(true);
    result["ready"] = json!(blocked.is_empty());
    if !blocked.is_empty() || pending.is_empty() {
        if expected.is_some() {
            return Err(Error::Conflict("blocked or no changes left to restore"));
        }
        return Ok(result);
    }
    let digest = workflow::approval(
        hub,
        "recover",
        &json!([
            path.canonicalize().map_err(|_| IO)?,
            index,
            filter.description(),
            inputs,
            pending.iter().map(|x| &x.1).collect::<Vec<_>>()
        ]),
        expected,
    )?;
    result["plan"] = json!(digest);
    if expected.is_none() {
        return Ok(result);
    }
    if bundle::open(path)?.1 != index {
        return Err(BAD);
    }
    let root = history::parent(path);
    bundle::safe_dir(root)?;
    let mut backups = vec![];
    for id in &changed {
        let current = history::fetch(c, id, hub).await?;
        if current["graph"] != live["rules"][id]["graph"] {
            return Err(Error::Conflict("rule changed after preview"));
        }
        confirm_variables(c, &old, id).await?;
        backups.push(history::archive(
            root,
            &current,
            "rules recover",
            "Before selected rule recovery",
        )?);
    }
    let batch = batch::Batch::create(
        hub,
        "recover",
        &backups,
        &proposals.iter().map(|v| &v["preview"]).collect::<Vec<_>>(),
    )?;
    result["batch"] = json!(batch.path);
    let mut receipts = vec![];
    for (i, (file, key)) in pending.iter().enumerate() {
        let apply = async {
            confirm_variables(c, &old, &changed[i]).await?;
            batch.dispatched(i)?;
            let receipt =
                workflow::restore_checked(c, hub, file, Some(key), Some(&backups[i])).await?;
            if receipt["restored"] != true {
                return Err(Error::Unknown(format!("recovery of {}", changed[i])));
            }
            batch.confirmed(i)?;
            receipts.push(receipt);
            Ok(())
        };
        apply
            .await
            .map_err(|e| workflow::batch_error(&batch.path, &changed, i, e))?;
    }
    result["executed"] = json!(true);
    result["receipts"] = json!(receipts);
    Ok(result)
}
