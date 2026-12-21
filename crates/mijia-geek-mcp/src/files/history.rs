//! Local heads distinguish unsent edits from hub revisions. A saved version
//! contains the card graph and the hub binding, never the current variable table.
use super::*;
use mijia_rules::{diff::Changes, model::Graph};
use std::time::{SystemTime, UNIX_EPOCH};

const INVALID: Error = Error::Invalid("invalid rule version");
const PRIVATE: Error = Error::Storage("cannot access the private rule history");
const HISTORY: &str = ".mijia-history";

pub(super) fn digest(bytes: &[u8]) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, bytes))
}

pub(super) fn valid_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub(super) fn folder(dir: &Path, create: bool) -> Result<PathBuf> {
    let path = dir.join(HISTORY);
    if create {
        #[cfg(unix)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(not(unix))]
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if let Err(e) = builder.create(&path)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(PRIVATE);
        }
    }
    let meta = match path.symlink_metadata() {
        Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => return Ok(path),
        other => other.map_err(|_| PRIVATE)?,
    };
    if !meta.is_dir() {
        return Err(PRIVATE);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(PRIVATE);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(PRIVATE);
        }
    }
    if create && !path.join(".gitignore").try_exists().map_err(|_| PRIVATE)? {
        persist(&path.join(".gitignore"), b"*\n", false)?;
    }
    Ok(path)
}

pub(super) fn persist(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(parent(path)).map_err(|_| PRIVATE)?;
    tmp.write_all(bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| PRIVATE)?;
    if replace {
        tmp.persist(path).map_err(|_| PRIVATE)?;
    } else {
        tmp.persist_noclobber(path).map_err(|_| PRIVATE)?;
    }
    Ok(())
}

fn head(path: &Path, create: bool) -> Result<PathBuf> {
    let name = path.file_name().and_then(|v| v.to_str()).ok_or(PRIVATE)?;
    Ok(folder(parent(path), create)?.join(format!("{}.head", digest(name.as_bytes()))))
}

pub(super) fn record_head(path: &Path, rule: &Rule, hub: Option<&str>) -> Result<()> {
    let record = json!({"id":rule.id,"base":rule.base,"layout":rule.layout,"body":digest(rule.text.as_bytes()),"hubKey":hub.filter(|k|valid_key(k))});
    persist(&head(path, true)?, record.to_string().as_bytes(), true)
}

fn baseline(path: &Path, rule: &Rule, hub: Option<&str>) -> Result<Option<String>> {
    let path = head(path, false)?;
    if !path.try_exists().map_err(|_| PRIVATE)? {
        return Ok(None);
    }
    let meta: Value = serde_json::from_str(&read(&path)?).map_err(|_| INVALID)?;
    if meta["id"] != rule.id
        || hub.is_some_and(|k| !meta["hubKey"].is_null() && meta["hubKey"] != k)
    {
        return Err(Error::Conflict(
            "local file belongs to a different hub or rule",
        ));
    }
    if meta["base"] != rule.base || meta["layout"] != json!(rule.layout) {
        return Ok(None);
    }
    Ok(Some(
        meta["body"]
            .as_str()
            .filter(|v| valid_key(v))
            .ok_or(INVALID)?
            .to_owned(),
    ))
}

pub(super) fn check_origin(path: &Path, rule: &Rule, hub: &str) -> Result<()> {
    baseline(path, rule, Some(hub))?;
    Ok(())
}

pub(super) fn status(path: &Path, rule: &Rule, data: &Value) -> Result<&'static str> {
    let same = rule.matches_status(data)?;
    let remote = Rule::receipt(data, &rule.id, Some(rule))?;
    let base = baseline(path, rule, data["hubKey"].as_str())?;
    let changed = base
        .as_deref()
        .map(|hash| hash != digest(rule.text.as_bytes()));
    let differs = rule.text != remote.text;
    // Never declare a divergent body clean solely because its saved hash matched.
    let state = match (same, changed) {
        (true, Some(true)) => "local",
        (true, _) if differs => "local-or-rendering",
        (true, _)
            if rule.name != remote.name
                || rule.enabled.is_some() && rule.enabled != remote.enabled =>
        {
            "metadata"
        }
        (true, _) => "unchanged",
        (false, Some(true)) if differs => "both",
        (false, None) if differs => "diverged",
        (false, _) if rule.base == remote.base => "hub-layout",
        (false, _) => "hub",
    };
    Ok(state)
}

pub(super) fn check_graph(value: &Value, id: &str, hub: &str) -> Result<()> {
    if value["truncated"] == true || value["graph"]["id"] != id || value["hubKey"] != hub {
        return Err(Error::Conflict(
            "different hub, wrong rule or incomplete graph",
        ));
    }
    let graph = Graph::try_from(value["graph"].clone())?;
    let rev = graph.revisions()?;
    if value["hash"] != rev.hash.as_str() || value["layoutHash"] != rev.layout_hash.as_str() {
        return Err(Error::Conflict(
            "graph does not match the reported revisions",
        ));
    }
    Ok(())
}

pub(super) async fn fetch(client: &dyn Tools, id: &str, hub: &str) -> Result<Value> {
    check_id(id)?;
    let current = client
        .call(
            "mijia_get_graph",
            json!({"id":id,"detail":"full","format":"json"}),
        )
        .await?;
    check_graph(&current, id, hub)?;
    Ok(current)
}

pub(super) fn archive(dir: &Path, current: &Value, source: &str, reason: &str) -> Result<PathBuf> {
    let id = current["graph"]["id"].as_str().ok_or(INVALID)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| PRIVATE)?
        .as_nanos();
    let mut v = json!({"format":"mijia-history-v1","savedNs":now.to_string(),"source":source,"reason":reason});
    for k in ["graph", "hubKey", "hash", "layoutHash"] {
        v[k] = current[k].clone();
    }
    let data = v.to_string();
    if data.len() > 8 * 1024 * 1024 {
        return Err(Error::Invalid("history image exceeds restore size limit"));
    }
    let path = folder(dir, true)?.join(format!(
        "{}-{now}-{}.json",
        digest(id.as_bytes()),
        digest(data.as_bytes())
    ));
    persist(&path, data.as_bytes(), false)?;
    Ok(path)
}

pub(super) fn load(path: &Path) -> Result<Value> {
    let data = read(path)?;
    let v: Value = serde_json::from_str(&data).map_err(|_| INVALID)?;
    let id = v["graph"]["id"].as_str().ok_or(INVALID)?;
    let hub = v["hubKey"]
        .as_str()
        .filter(|k| valid_key(k))
        .ok_or(INVALID)?;
    let stamp = v["savedNs"]
        .as_str()
        .ok_or(INVALID)?
        .parse::<u128>()
        .map_err(|_| INVALID)?;
    let filename = format!(
        "{}-{stamp}-{}.json",
        digest(id.as_bytes()),
        digest(data.as_bytes())
    );
    if v["format"] != "mijia-history-v1" || path.file_name().is_none_or(|n| n != filename.as_str())
    {
        return Err(INVALID);
    }
    check_id(id)?;
    check_graph(&v, id, hub)?;
    Ok(v)
}

pub(super) fn versions(dir: &Path, id: &str) -> Result<Value> {
    check_id(id)?;
    let root = folder(dir, false)?;
    let mut rows = vec![];
    let prefix = format!("{}-", digest(id.as_bytes()));
    if root.try_exists().map_err(|_| PRIVATE)? {
        for item in fs::read_dir(root).map_err(|_| PRIVATE)? {
            let path = item.map_err(|_| PRIVATE)?.path();
            if !path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with(&prefix) && s.ends_with(".json"))
            {
                continue;
            }
            let v = load(&path)?;
            let t = v["savedNs"]
                .as_str()
                .ok_or(INVALID)?
                .parse::<u128>()
                .map_err(|_| INVALID)?;
            rows.push(json!({"path":path,"source":v["source"],"reason":v["reason"],"savedAtMs":t/1_000_000,"hash":v["hash"],"layoutHash":v["layoutHash"],"name":v["graph"]["cfg"]["userData"]["name"],"enable":v["graph"]["cfg"]["enable"]}));
        }
    }
    rows.sort_by_key(|x| std::cmp::Reverse(x["savedAtMs"].as_u64()));
    Ok(json!({"id":id,"versions":rows}))
}

pub(super) fn compare(left: &Path, right: &Path) -> Result<Value> {
    if [left, right]
        .iter()
        .all(|p| p.extension().is_some_and(|s| s == "rule"))
    {
        let a = Rule::parse(&read(left)?)?;
        let b = Rule::parse(&read(right)?)?;
        return text_diff(&a, &b);
    }
    graph_diff(load(left)?, load(right)?)
}

pub(super) async fn remote_diff(client: &dyn Tools, hub: &str, path: &Path) -> Result<Value> {
    if path.extension().is_some_and(|s| s == "rule") {
        let rule = Rule::parse(&read(path)?)?;
        check_origin(path, &rule, hub)?;
        let data = client
            .call("mijia_get_graph", json!({"id":rule.id,"format":"text"}))
            .await?;
        if data["hubKey"] != hub {
            return Err(Error::Replaced);
        }
        let remote = Rule::receipt(&data, &rule.id, Some(&rule))?;
        let mut diff = text_diff(&remote, &rule)?;
        diff["status"] = json!(status(path, &rule, &data)?);
        diff["direction"] = json!("hub-to-file");
        return Ok(diff);
    }
    let saved = load(path)?;
    if saved["hubKey"] != hub {
        return Err(Error::Replaced);
    }
    let current = fetch(client, saved["graph"]["id"].as_str().ok_or(INVALID)?, hub).await?;
    let mut result = graph_diff(current, saved)?;
    result["direction"] = json!("hub-to-snapshot");
    Ok(result)
}

fn text_diff(a: &Rule, b: &Rule) -> Result<Value> {
    if a.id != b.id {
        return Err(Error::Invalid("cannot compare unrelated rule files"));
    }
    let old: Vec<_> = a.text.lines().collect();
    let new: Vec<_> = b.text.lines().collect();
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    Ok(
        json!({"id":a.id,"firstLine":start+1,"before":old[start..old.len()-end],"after":new[start..new.len()-end],"baseChanged":a.base!=b.base,"layoutRevisionChanged":a.layout!=b.layout,"metadataChanged":a.name!=b.name||a.enabled!=b.enabled}),
    )
}

fn graph_diff(a: Value, b: Value) -> Result<Value> {
    if a["graph"]["id"] != b["graph"]["id"] || a["hubKey"] != b["hubKey"] {
        return Err(Error::Invalid("cannot compare unrelated snapshots"));
    }
    let (l, r) = (
        Graph::try_from(a["graph"].clone())?,
        Graph::try_from(b["graph"].clone())?,
    );
    let changes = Changes::between(l.nodes(), r.nodes())?;
    let prior: HashMap<_, _> = l
        .nodes()
        .iter()
        .map(|n| (n["id"].as_str().unwrap(), n))
        .collect();
    let detail: Vec<_> = r
        .nodes()
        .iter()
        .filter_map(|n| {
            let old = prior.get(n["id"].as_str()?)?;
            (*old != n).then(|| json!({"id":n["id"],"before":old,"after":n}))
        })
        .collect();
    Ok(
        json!({"id":l.id(),"changes":changes,"metadataChanged":l.enabled()!=r.enabled()||l.name()!=r.name(),"cards":detail}),
    )
}
