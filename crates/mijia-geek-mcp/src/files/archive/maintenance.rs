//! No repair action contacts the gateway, overwrites a surviving file, or
//! guesses variable definitions from graph references.
use super::*;
use bundle::{name, safe_dir};

fn fingerprint(dir: &Path) -> Result<String> {
    let mut files = BTreeMap::new();
    let mut add = |file: PathBuf| -> Result<()> {
        let m = file.symlink_metadata().map_err(|_| IO)?;
        if !m.is_file() || m.len() > 32 * 1024 * 1024 {
            return Err(BAD);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if m.nlink() != 1 {
                return Err(BAD);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 0x400 != 0 {
                return Err(BAD);
            }
        }
        files.insert(
            file.strip_prefix(dir).map_err(|_| BAD)?.to_path_buf(),
            history::digest(&fs::read(file).map_err(|_| IO)?),
        );
        Ok(())
    };
    for n in entries(dir)? {
        match n.as_str() {
            ".mijia-history" => {
                let p = dir.join(n);
                for file in entries(&p)? {
                    if file != ".gitignore"
                        && !(file.ends_with(".json")
                            && file.len() > 130
                            && file
                                .bytes()
                                .all(|b| b.is_ascii_hexdigit() || b"-json.".contains(&b)))
                    {
                        return Err(BAD);
                    }
                    add(p.join(file))?;
                }
            }
            "index.json" | "backup.json" => add(dir.join(n))?,
            _ => return Err(BAD),
        }
    }
    if files.is_empty() {
        return Err(BAD);
    }
    Ok(history::digest(
        serde_json::to_string(&files).map_err(|_| BAD)?.as_bytes(),
    ))
}
fn salvage(dir: &Path) -> Result<(String, Value)> {
    let label = name(dir)?;
    let backup = read_snapshot(&dir.join("backup.json")).and_then(|b| {
        bundle::validate(&b, label)?;
        Ok(b)
    });
    if let Ok(data) = &backup
        && let Ok(text) = read(&dir.join("index.json"))
        && let Ok(index) = serde_json::from_str::<Value>(&text)
        && bundle::sealed(&index).is_ok()
        && index["backupSeal"] != data["seal"]
    {
        return Err(BAD);
    }
    let indexed = bundle::reconstruct(dir, label);
    match (backup, indexed) {
        (Ok(a), Ok(b)) if a != b => Err(BAD),
        (Ok(a), _) => Ok(("backup".into(), a)),
        (_, Ok(b)) => Ok(("versions".into(), b)),
        _ => Err(BAD),
    }
}

fn restore(root: &Path, row: &Value) -> Result<Value> {
    let label = row["label"].as_str().ok_or(BAD)?;
    let path = root.join(label);
    let (source, data) = salvage(&path)?;
    if source != row["source"] || data["seal"] != row["seal"] {
        return Err(BAD);
    }
    let stage = bundle::stage(root, label, &data)?;
    let quarantine = tempfile::Builder::new()
        .prefix(".quarantine-")
        .tempdir_in(root)
        .map_err(|_| IO)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(quarantine.path(), fs::Permissions::from_mode(0o700))
            .map_err(|_| IO)?;
    }
    if fingerprint(&path)? != row["fingerprint"] || inspect(&path, label).is_ok() {
        return Err(BAD);
    }
    // Never allow TempDir::drop to delete the original after it has moved.
    let saved = quarantine.keep().join(label);
    fs::rename(&path, &saved).map_err(|_| IO)?;
    let publish = || -> Result<()> {
        if fingerprint(&saved)? != row["fingerprint"] || path.try_exists().map_err(|_| IO)? {
            return Err(BAD);
        }
        fs::rename(stage.path(), &path).map_err(|_| IO)
    };
    if let Err(err) = publish() {
        if matches!(path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
            let _ = fs::rename(&saved, &path);
        }
        return Err(err);
    }
    let _ = stage.keep();
    inspect(&path, label)?;
    Ok(json!({"path":path,"quarantined":saved,"rebuiltFrom":source,"verified":true}))
}

pub(super) fn review(root: &Path, repair: bool, expected: Option<&str>) -> Result<Value> {
    safe_dir(root)?;
    let mut items = vec![];
    let mut failed = 0;
    let mut repairable = 0;
    let mut hubs = BTreeSet::new();
    for label in entries(root)? {
        if !label.starts_with("day-") && !label.starts_with("snap-") {
            continue;
        }
        let dir = root.join(&label);
        let mut row = json!({"label":label,"path":dir,"verified":false,"repairable":false});
        if let Ok((data, index)) = bundle::open(&dir) {
            row["verified"] = json!(true);
            row["sealed"] = json!(data.get("seal").is_some());
            row["graphs"] = json!(index["versions"].as_object().ok_or(BAD)?.len());
            row["selection"] = data["snapshot"]["selection"].clone();
            row["createdAtMs"] = data["snapshot"]["createdAtMs"].clone();
            row["seal"] = data["seal"].clone();
            hubs.insert(data["hubKey"].as_str().ok_or(BAD)?.to_owned());
        } else {
            failed += 1;
            if let Ok(key) = fingerprint(&dir)
                && let Ok((source, data)) = salvage(&dir)
            {
                repairable += 1;
                row["repairable"] = json!(true);
                row["source"] = json!(source);
                row["seal"] = data["seal"].clone();
                row["fingerprint"] = json!(key);
                hubs.insert(data["hubKey"].as_str().ok_or(BAD)?.to_owned());
            } else {
                row["reason"] =
                    json!("no independently valid copy or unexpected files; original retained");
            }
        }
        items.push(row);
    }
    let mixed = hubs.len() > 1;
    let mut result = json!({"items":items,"complete":!items.is_empty()&&failed==0&&!mixed,"mixedHubs":mixed,"damaged":failed,"repairable":repairable,"executed":false});
    if repair && !mixed && repairable > 0 {
        let digest = workflow::approval(
            hubs.first().ok_or(BAD)?,
            "repair",
            &json!([root.canonicalize().map_err(|_| IO)?, items]),
            expected,
        )?;
        result["plan"] = json!(digest);
        if expected.is_some() {
            let mut done = vec![];
            for row in items.iter().filter(|r| r["repairable"] == true) {
                done.push(restore(root, row)?);
            }
            result["rebuilt"] = json!(done);
            result["executed"] = json!(true);
            result["complete"] = json!(failed == repairable);
        }
    } else if expected.is_some() {
        return Err(BAD);
    }
    Ok(result)
}
