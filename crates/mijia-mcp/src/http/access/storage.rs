use super::*;
const AUDIT_BYTES: u64 = 4 * 1024 * 1024;
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name != "owner"
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        && !matches!(name, "nul" | "prn" | "con" | "aux")
        && !(name.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && name.as_bytes()[3].is_ascii_digit())
}
pub fn private(p: &Path, dir: bool) -> bool {
    if !p.is_absolute() {
        return false;
    }
    let Ok(meta) = p.symlink_metadata() else {
        return false;
    };
    if (dir && !meta.is_dir()) || (!dir && !meta.is_file()) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 || !dir && meta.nlink() != 1 {
            return false;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    true
}
pub fn read_private(p: &Path, max: u64) -> Option<Zeroizing<Vec<u8>>> {
    if !private(p, false) {
        return None;
    }
    let file = fs::File::open(p).ok()?;
    let info = file.metadata().ok()?;
    if !info.is_file() || info.len() > max {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = p.symlink_metadata().ok()?;
        if m.ino() != info.ino()
            || m.dev() != info.dev()
            || info.mode() & 0o077 != 0
            || info.nlink() != 1
        {
            return None;
        }
    }
    let mut b = Zeroizing::new(Vec::with_capacity(info.len() as usize));
    file.take(max + 1).read_to_end(&mut b).ok()?;
    (b.len() <= max as usize).then_some(b)
}

pub fn list(dir: &Path) -> Option<Vec<Grant>> {
    if !private(dir, true) {
        return None;
    }
    let mut grants = vec![];
    for f in fs::read_dir(dir).ok()? {
        let name = f.ok()?.file_name();
        if let Some(agent) = name.to_str().and_then(|s| s.strip_suffix(".grant.json")) {
            grants.push(Grant::load(dir, agent)?);
        }
    }
    grants.sort_by(|a, b| a.name.cmp(&b.name));
    Some(grants)
}

fn file(p: &Path) -> Option<fs::File> {
    if p.try_exists().ok()? && !private(p, false) {
        return None;
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let output = options.open(p).ok()?;
    private(p, false).then_some(output)
}
pub(super) fn subject(name: &str, args: &Value) -> String {
    let target = match name {
        "mijia_control" => args["items"][0]["device"]
            .as_str()
            .or_else(|| args["bridge"]["name"].as_str()),
        "mijia_climate" => args["device"].as_str(),
        _ => args["did"].as_str().or_else(|| args["id"].as_str()),
    };
    target
        .map(|v| digest(v.as_bytes())[..16].to_string())
        .unwrap_or_default()
}

pub(super) fn record(
    dir: &Path,
    actor: &str,
    tool: &str,
    status: &str,
    kind: &str,
    subject: &str,
    context: (&str, &str),
) -> bool {
    let append = || -> Option<()> {
        if !private(dir, true) {
            return None;
        }
        let lock = file(&dir.join(".audit.lock"))?;
        lock.lock().ok()?;
        let path = dir.join("audit.jsonl");
        let prev = dir.join("audit.previous.jsonl");
        let mut out = file(&path)?;
        if out.metadata().ok()?.len() >= AUDIT_BYTES {
            drop(out);
            if prev.try_exists().ok()? {
                if !private(&prev, false) {
                    return None;
                }
                fs::remove_file(&prev).ok()?;
            }
            fs::rename(&path, &prev).ok()?;
            out = file(&path)?;
        }
        let mut line = json!({"at":now(),"client":actor,"operation":tool,"status":status,"kind":kind,"targetHash":subject});
        if reason_code(context.0) {
            line["reason"] = json!(context.0);
        }
        if !context.1.is_empty() {
            line["operationId"] = json!(context.1);
        }
        writeln!(out, "{line}").ok()?;
        if kind == "write" {
            out.sync_data().ok()?
        }
        Some(())
    };
    append().is_some()
}

pub fn audit_tail(dir: &Path, limit: usize) -> Option<Vec<Value>> {
    client_audit(dir, limit, None)
}

/// Filter before applying the result limit, including across log rotation.
pub fn client_audit(dir: &Path, limit: usize, client: Option<&str>) -> Option<Vec<Value>> {
    if !private(dir, true) {
        return None;
    }
    let mut rows = vec![];
    for p in ["audit.jsonl", "audit.previous.jsonl"] {
        let path = dir.join(p);
        if !path.try_exists().ok()? {
            continue;
        }
        let bytes = read_private(&path, AUDIT_BYTES + 2048)?;
        for line in std::str::from_utf8(&bytes).ok()?.lines().rev() {
            if rows.len() >= limit {
                return Some(rows);
            }
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(name) = v["client"].as_str() else {
                continue;
            };
            if client.is_some_and(|n| n != name) {
                continue;
            }
            let target = v["targetHash"].as_str()?;
            if (name == "owner" || valid_name(name))
                && (catalog::contract(v["operation"].as_str()?).is_ok()
                    || matches!(
                        v["operation"].as_str(),
                        Some(
                            "event_stream"
                                | "access_issue"
                                | "access_rotate"
                                | "access_revoke"
                                | "unknown"
                        )
                    ))
                && matches!(
                    v["kind"].as_str(),
                    Some("read" | "write" | "preview" | "unknown")
                )
                && matches!(
                    v["status"].as_str(),
                    Some("ok" | "incomplete" | "error" | "denied" | "started")
                )
                && (target.is_empty()
                    || target.len() == 16 && target.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                let mut row = json!({"at":v["at"].as_u64()?,"client":name,"operation":v["operation"],"kind":v["kind"],"status":v["status"],"targetHash":target});
                if v["reason"].as_str().is_some_and(reason_code) {
                    row["reason"] = v["reason"].clone()
                }
                if v["operationId"]
                    .as_str()
                    .is_some_and(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
                {
                    row["operationId"] = v["operationId"].clone();
                }
                rows.push(row);
            }
        }
    }
    Some(rows)
}
