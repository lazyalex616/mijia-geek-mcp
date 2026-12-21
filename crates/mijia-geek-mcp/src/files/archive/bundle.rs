//! Two independently checked copies of restore material. The detached graph
//! versions plus the small index can reconstruct a lost JSON backup and vice versa.
use super::*;
use selection::{Filter, devices_in};
const FORMAT: &str = "mijia-archive-v2";
pub(super) fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 112
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}
pub(super) fn safe_dir(dir: &Path) -> Result<()> {
    directory(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if dir.metadata().map_err(|_| IO)?.permissions().mode() & 0o077 != 0 {
            return Err(Error::Storage(
                "use a private archive directory with mode 0700",
            ));
        }
    }
    Ok(())
}
pub(super) fn relative(v: &Value) -> Result<PathBuf> {
    // Relative paths from 1.0 Windows archives also work after migration to Linux.
    let raw = v.as_str().ok_or(BAD)?.replace('\\', "/");
    let file = raw.strip_prefix(".mijia-history/").ok_or(BAD)?;
    if !file.ends_with(".json")
        || !file
            .bytes()
            .all(|c| c.is_ascii_hexdigit() || b"-json.".contains(&c))
    {
        return Err(BAD);
    }
    Ok(raw.into())
}
fn seal(v: &mut Value) {
    v["seal"] = json!(history::digest(v.to_string().as_bytes()));
}
pub(super) fn sealed(v: &Value) -> Result<()> {
    let mut body = v.clone();
    let seal = body
        .as_object_mut()
        .and_then(|m| m.shift_remove("seal"))
        .ok_or(BAD)?;
    if seal != history::digest(body.to_string().as_bytes()) {
        return Err(BAD);
    }
    Ok(())
}
pub(super) fn name(path: &Path) -> Result<&str> {
    let name = path.file_name().and_then(|n| n.to_str()).ok_or(BAD)?;
    if !name.strip_prefix("snap-").is_some_and(valid_name) && day(name).is_none() {
        return Err(BAD);
    }
    Ok(name)
}
fn day(name: &str) -> Option<u64> {
    let s = name.strip_prefix("day-")?;
    s.parse::<u64>().ok().filter(|n| s == n.to_string())
}
pub(super) fn validate(body: &Value, label: &str) -> Result<()> {
    sealed(body)?;
    let hub = body["hubKey"]
        .as_str()
        .filter(|v| history::valid_key(v))
        .ok_or(BAD)?;
    if body["format"] != "mijia-rules-v1"
        || body["snapshot"]["format"] != FORMAT
        || body["snapshot"]["label"] != label
        || !body["snapshot"]["devices"].is_object()
        || !body["variables"].is_object()
    {
        return Err(BAD);
    }
    for (id, r) in body["rules"].as_object().ok_or(BAD)? {
        check_id(id)?;
        history::check_graph(r, id, hub)?;
    }
    Ok(())
}
pub(super) fn check_pair(index: &Value, body: &Value, label: &str) -> Result<()> {
    if day(label).is_some_and(|n| index["day"] != n) {
        return Err(BAD);
    }
    if index.get("format").is_none() && body.get("snapshot").is_none() && day(label).is_some() {
        // Legacy backups have independently hashed graphs, no variable checksum.
        return Ok(());
    }
    sealed(index)?;
    validate(body, label)?;
    if index["format"] != FORMAT
        || index["backupSeal"] != body["seal"]
        || index["variables"] != body["variables"]
        || index["snapshot"] != body["snapshot"]
        || index["hubKey"] != body["hubKey"]
    {
        return Err(BAD);
    }
    Ok(())
}
fn projection(r: &Value) -> Value {
    json!({"hubKey":r["hubKey"], "name":r["graph"]["cfg"]["userData"]["name"],
           "hash":r["hash"], "layoutHash":r["layoutHash"], "graph":r["graph"]})
}
fn content(hub: &Value, rules: Value, vars: &Value, meta: &Value) -> Value {
    let mut body = json!({"format":"mijia-rules-v1","hubKey":hub,"rules":rules,"variables":vars,"snapshot":meta});
    seal(&mut body);
    body
}
pub(super) fn reconstruct(dir: &Path, label: &str) -> Result<Value> {
    let index: Value = serde_json::from_str(&read(&dir.join("index.json"))?).map_err(|_| BAD)?;
    sealed(&index)?;
    directory(&dir.join(".mijia-history"))?;
    let mut rules = json!({});
    for (id, file) in index["versions"].as_object().ok_or(BAD)? {
        let v = history::load(&dir.join(relative(file)?))?;
        if v["source"] != "archive" || v["graph"]["id"] != *id || v["hubKey"] != index["hubKey"] {
            return Err(BAD);
        }
        rules[id] = projection(&v);
    }
    let body = content(
        &index["hubKey"],
        rules,
        &index["variables"],
        &index["snapshot"],
    );
    check_pair(&index, &body, label)?;
    Ok(body)
}

pub(super) fn stage(root: &Path, label: &str, body: &Value) -> Result<tempfile::TempDir> {
    safe_dir(root)?;
    validate(body, label)?;
    let stage = tempfile::Builder::new()
        .prefix(".incomplete-")
        .tempdir_in(root)
        .map_err(|_| IO)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o700)).map_err(|_| IO)?;
    }
    let raw = body.to_string();
    if raw.len() > 32 * 1024 * 1024 {
        return Err(BAD);
    }
    history::persist(&stage.path().join("backup.json"), raw.as_bytes(), false)?;
    history::folder(stage.path(), true)?;
    let mut versions = json!({});
    for (id, img) in body["rules"].as_object().ok_or(BAD)? {
        let path = save_revision(stage.path(), img)?;
        versions[id] = json!(format!(
            ".mijia-history/{}",
            path.file_name().and_then(|v| v.to_str()).ok_or(BAD)?
        ));
    }
    let mut index = json!({"format":FORMAT,"day":day(label),"timezone":"UTC+08:00","hubKey":body["hubKey"],
        "versions":versions,"variables":body["variables"],"snapshot":body["snapshot"],"backupSeal":body["seal"]});
    seal(&mut index);
    history::persist(
        &stage.path().join("index.json"),
        index.to_string().as_bytes(),
        false,
    )?;
    inspect(stage.path(), label)?;
    Ok(stage)
}
pub(super) fn open(path: &Path) -> Result<(Value, Value)> {
    let label = name(path)?;
    let record = inspect(path, label)?;
    let index = read(&path.join("index.json"))?;
    let body = read_snapshot(&path.join("backup.json"))?;
    let data: Value = serde_json::from_str(&index).map_err(|_| BAD)?;
    check_pair(&data, &body, label)?;
    if record.hub != body["hubKey"] {
        return Err(BAD);
    }
    Ok((body, data))
}
async fn roster(c: &dyn Tools) -> Result<Value> {
    let v = c
        .call(
            "mijia_get_devices",
            json!({"response_format":"json","refresh":true}),
        )
        .await?;
    let rows = v["devices"].as_array().ok_or(BAD)?;
    if v["truncated"] == true || v["count"] != rows.len() {
        return Err(BAD);
    }
    let mut devices = BTreeMap::new();
    for row in rows {
        let id = row["did"].as_str().filter(|v| !v.is_empty()).ok_or(BAD)?;
        if devices
            .insert(id, json!({"room":row["roomName"],"model":row["model"]}))
            .is_some()
        {
            return Err(BAD);
        }
    }
    Ok(json!(devices))
}

pub(super) async fn live(c: &dyn Tools, hub: &str) -> Result<Value> {
    let tmp = tempfile::tempdir().map_err(|_| IO)?;
    let file = tmp.path().join("backup.json");
    let devices = roster(c).await?;
    crate::cli::snapshot_backup(c, &file).await?;
    let mut current = read_snapshot(&file)?;
    if current["hubKey"] != hub || devices != roster(c).await? {
        return Err(Error::Conflict("inventory changed during backup"));
    }
    workflow::recheck(c, hub).await?;
    for (id, r) in current["rules"].as_object_mut().ok_or(BAD)? {
        history::check_graph(r, id, hub)?;
        *r = projection(r);
    }
    current["snapshot"] = json!({"format":FORMAT,"devices":devices});
    Ok(current)
}

pub(super) fn subset(body: &mut Value, ids: &BTreeSet<String>, narrow: bool) -> Result<()> {
    body["rules"]
        .as_object_mut()
        .ok_or(BAD)?
        .retain(|id, _| ids.contains(id));
    if !narrow {
        return Ok(());
    }
    let refs: BTreeSet<_> = references(body)?
        .into_iter()
        .map(|(s, id, ..)| (s, id))
        .collect();
    let scopes = ids
        .iter()
        .map(|id| format!("R{id}"))
        .collect::<BTreeSet<_>>();
    for (scope, defs) in body["variables"].as_object_mut().ok_or(BAD)? {
        if !scopes.contains(scope) {
            defs.as_object_mut()
                .ok_or(BAD)?
                .retain(|id, _| refs.contains(&(scope.clone(), id.clone())));
        }
    }
    body["variables"]
        .as_object_mut()
        .ok_or(BAD)?
        .retain(|_, d| d.as_object().is_some_and(|m| !m.is_empty()));
    let mut needed = BTreeSet::new();
    for r in body["rules"].as_object().ok_or(BAD)?.values() {
        needed.extend(devices_in(r)?.into_iter().map(str::to_owned));
    }
    if let Some(map) = body["snapshot"]["devices"].as_object_mut() {
        map.retain(|id, _| needed.contains(id));
    }
    Ok(())
}
pub(super) async fn capture(
    c: &dyn Tools,
    hub: &str,
    root: &Path,
    label: &str,
    filter: &Filter,
) -> Result<Value> {
    safe_dir(root)?;
    let target = root.join(label);
    if name(&target)? != label || target.try_exists().map_err(|_| IO)? {
        return Err(Error::Conflict("choose an unused snapshot name"));
    }
    let mut source = live(c, hub).await?;
    let ids = filter.select(&source)?;
    filter.require(&ids)?;
    subset(&mut source, &ids, !matches!(filter, Filter::All))?;
    let meta = &mut source["snapshot"];
    meta["label"] = json!(label);
    meta["selection"] = filter.description();
    meta["createdAtMs"] = json!(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| IO)?
            .as_millis() as u64
    );
    let body = content(
        &source["hubKey"],
        source["rules"].clone(),
        &source["variables"],
        &source["snapshot"],
    );
    let stage = stage(root, label, &body)?;
    if target.try_exists().map_err(|_| IO)? {
        return Err(BAD);
    }
    fs::rename(stage.path(), &target).map_err(|_| IO)?;
    let _ = stage.keep();
    inspect(&target, label)?;
    Ok(
        json!({"alreadySaved":false,"day":day(label),"path":target,"graphs":ids.len(),"verified":true,
        "includesBackups":false,"includesLiveValues":false,"selection":filter.description(),"seal":body["seal"]}),
    )
}

pub(crate) async fn daily_archive(c: &dyn Tools, root: &Path) -> Result<Value> {
    safe_dir(root)?;
    let day = current_day()?;
    let label = format!("day-{day}");
    let target = root.join(&label);
    let hub = workflow::identity(c).await?;
    if target.try_exists().map_err(|_| IO)? {
        let (data, _) = open(&target).map_err(|_| {
            Error::Conflict("daily archive damaged; run rules verify and review rules repair")
        })?;
        if data["hubKey"] != hub {
            return Err(Error::Conflict("archive belongs to another hub"));
        }
        return Ok(
            json!({"alreadySaved":true,"day":day,"verified":true,"sealed":data.get("seal").is_some(),"path":target}),
        );
    }
    capture(c, &hub, root, &label, &Filter::All).await
}
