//! Compare a verified rule archive with a new read-only export. Pruning is
//! opt-in and restricted to intact, indexed daily directories owned by this hub.
use super::*;
mod bundle;
mod maintenance;
mod recovery;
mod selection;
pub(crate) use bundle::daily_archive;
pub use selection::Command;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{SystemTime, UNIX_EPOCH},
};

const BAD: Error =
    Error::Invalid("invalid or mixed daily snapshot; no unverified files may be removed");
const IO: Error = Error::Storage("cannot inspect or update the private archive");

fn read_snapshot(path: &Path) -> Result<Value> {
    let metadata = path.symlink_metadata().map_err(|_| IO)?;
    if !metadata.is_file() || metadata.len() > 32 * 1024 * 1024 {
        return Err(BAD);
    }
    let bytes = fs::read(path).map_err(|_| IO)?;
    let data: Value = serde_json::from_slice(&bytes).map_err(|_| BAD)?;
    if data["format"] != "mijia-rules-v1"
        || !data["rules"].is_object()
        || !data["variables"].is_object()
    {
        return Err(BAD);
    }
    Ok(data)
}

type Reference = (String, String, String, String, Option<&'static str>);
fn references(snapshot: &Value) -> Result<BTreeSet<Reference>> {
    let mut refs = BTreeSet::new();
    for (rule, r) in snapshot["rules"].as_object().ok_or(BAD)? {
        for x in mijia_rules::validation::references(r["graph"]["nodes"].as_array().ok_or(BAD)?) {
            refs.insert((
                x.scope.into(),
                x.id.into(),
                rule.clone(),
                x.node["id"].as_str().ok_or(BAD)?.into(),
                x.expected,
            ));
        }
    }
    Ok(refs)
}

fn affected(old: &Value, new: &Value) -> Result<Value> {
    let (prior, latest) = (references(old)?, references(new)?);
    let row = |(scope, id, rule, card, kind): &Reference| json!({"scope":scope,"id":id,"rule":rule,"card":card,"expectedType":kind});
    let missing = latest
        .iter()
        .filter(|(scope, id, _, _, kind)| {
            let current = &new["variables"][scope][id]["type"];
            current.is_null() || kind.is_some_and(|k| current != k)
        })
        .map(row)
        .collect::<Vec<_>>();
    let changed = latest
        .iter()
        .filter(|(scope, id, _, _, _)| old["variables"][scope][id] != new["variables"][scope][id])
        .map(row)
        .collect::<Vec<_>>();
    Ok(
        json!({"added":latest.difference(&prior).map(row).collect::<Vec<_>>(),
        "removed":prior.difference(&latest).map(row).collect::<Vec<_>>(),
        "changedDefinitionsAffect":changed,"missingOrIncompatible":missing}),
    )
}
pub(super) async fn drift(client: &dyn Tools, hub: &str, path: &Path) -> Result<Value> {
    let previous = read_snapshot(path)?;
    if previous["hubKey"] != hub {
        return Err(Error::Conflict("archive must be from this verified hub"));
    }
    let tmp = tempfile::tempdir().map_err(|_| IO)?;
    let current = tmp.path().join("now.json");
    crate::cli::snapshot_backup(client, &current).await?;
    let live = read_snapshot(&current)?;
    if live["hubKey"] != hub || read_snapshot(path)? != previous {
        return Err(Error::Conflict("hub or source changed during comparison"));
    }
    let mut report = crate::cli::snapshot_diff(&json!(["diff", path, current]))?;
    report["references"] = affected(&previous, &live)?;
    report["attribution"] = json!("unknown; comparing two snapshots cannot identify the editor");
    report["execute"] = json!(false);
    Ok(report)
}

fn directory(dir: &Path) -> Result<()> {
    let m = dir.symlink_metadata().map_err(|_| IO)?;
    if !m.is_dir() {
        return Err(BAD);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(BAD);
        }
    }
    Ok(())
}
fn entries(dir: &Path) -> Result<BTreeSet<String>> {
    directory(dir)?;
    fs::read_dir(dir)
        .map_err(|_| IO)?
        .map(|e| {
            e.map_err(|_| IO)?
                .file_name()
                .into_string()
                .map_err(|_| BAD)
        })
        .collect()
}
#[derive(PartialEq)]
struct Daily {
    key: String,
    hub: String,
    bytes: u64,
    versions: BTreeSet<String>,
}
fn check(dir: &Path, day: u64) -> Result<Daily> {
    inspect(dir, &format!("day-{day}"))
}
fn inspect(dir: &Path, name: &str) -> Result<Daily> {
    let hist = ".mijia-history";
    if entries(dir)?
        != BTreeSet::from(["backup.json".to_string(), "index.json".into(), hist.into()])
    {
        return Err(BAD);
    }
    let index = read(&dir.join("index.json"))?;
    let data: Value = serde_json::from_str(&index).map_err(|_| BAD)?;
    let hub = data["hubKey"]
        .as_str()
        .filter(|key| history::valid_key(key))
        .ok_or(BAD)?;
    let archive = dir.join("backup.json");
    let backup = read_snapshot(&archive)?;
    let rules = backup["rules"].as_object().ok_or(BAD)?;
    let versions = data["versions"].as_object().ok_or(BAD)?;
    bundle::check_pair(&data, &backup, name)?;
    if data["timezone"] != "UTC+08:00" || backup["hubKey"] != hub || rules.len() != versions.len() {
        return Err(BAD);
    }
    let mut names = BTreeSet::from([".gitignore".to_owned()]);
    let mut size = 0;
    for (id, relative) in versions {
        check_id(id)?;
        let rel = bundle::relative(relative)?;
        if rel.parent() != Some(Path::new(hist)) {
            return Err(BAD);
        }
        let entry = rel.file_name().and_then(|s| s.to_str()).ok_or(BAD)?;
        if !names.insert(entry.to_owned()) {
            return Err(BAD);
        }
    }
    if entries(&dir.join(hist))? != names || read(&dir.join(hist).join(".gitignore"))? != "*\n" {
        return Err(BAD);
    }
    for (id, relative) in versions {
        let file = dir.join(bundle::relative(relative)?);
        let v = history::load(&file)?;
        if v["graph"]["id"] != *id
            || v["hubKey"] != hub
            || v["source"] != "archive"
            || ["hash", "layoutHash", "graph", "hubKey"]
                .iter()
                .any(|k| v[*k] != backup["rules"][id][*k])
        {
            return Err(BAD);
        }
        size += file.metadata().map_err(|_| IO)?.len();
    }
    let bytes = fs::read(archive).map_err(|_| IO)?;
    let key = history::digest(
        format!(
            "{}:{}",
            history::digest(index.as_bytes()),
            history::digest(&bytes)
        )
        .as_bytes(),
    );
    Ok(Daily {
        key,
        hub: hub.into(),
        bytes: size + index.len() as u64 + bytes.len() as u64 + 2,
        versions: names,
    })
}
fn current_day() -> Result<u64> {
    Ok((SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| IO)?
        .as_secs()
        + 28800)
        / 86400)
}
pub(super) fn prune(
    root: &Path,
    days: u64,
    mib: Option<u64>,
    expected: Option<&str>,
) -> Result<Value> {
    let today = current_day()?;
    let mut archives = BTreeMap::new();
    let mut bytes = 0;
    for name in entries(root)? {
        let Some(stamp) = name.strip_prefix("day-") else {
            continue;
        };
        let day = stamp.parse::<u64>().map_err(|_| BAD)?;
        if day > today || name != format!("day-{day}") {
            return Err(BAD);
        }
        let bundle = check(&root.join(name), day)?;
        bytes += bundle.bytes;
        archives.insert(day, bundle);
    }
    let (&last, newest) = archives.last_key_value().ok_or(BAD)?;
    let mut remaining = bytes;
    let limit = mib.map(|n| n * 1024 * 1024).unwrap_or(u64::MAX);
    let mut remove = vec![];
    for (&day, item) in &archives {
        if item.hub != newest.hub {
            return Err(BAD);
        }
        if day != last && (today - day >= days || remaining > limit) {
            remove.push(day);
            remaining -= item.bytes;
        }
    }
    let digest = archives
        .iter()
        .map(|(k, v)| (k, &v.key))
        .collect::<Vec<_>>();
    let plan = workflow::approval(
        &newest.hub,
        "prune",
        &json!([
            root.canonicalize().map_err(|_| IO)?,
            days,
            mib,
            today,
            digest,
            remove
        ]),
        expected,
    )?;
    if expected.is_some() {
        for &day in &remove {
            let dir = root.join(format!("day-{day}"));
            if check(&dir, day)? != archives[&day]
                || check(&root.join(format!("day-{last}")), last)? != *newest
            {
                return Err(BAD);
            }
            // Delete only the checked file names. Never recurse into a newly
            // introduced directory or follow an untrusted path in an index.
            let hist = dir.join(".mijia-history");
            for name in &archives[&day].versions {
                fs::remove_file(hist.join(name)).map_err(|_| IO)?;
            }
            fs::remove_dir(hist).map_err(|_| IO)?;
            for name in ["index.json", "backup.json"] {
                fs::remove_file(dir.join(name)).map_err(|_| IO)?;
            }
            fs::remove_dir(dir).map_err(|_| IO)?;
        }
    }
    Ok(
        json!({"plan":plan,"removeDays":remove,"protectedLatestDay":last,"keepDays":days,
        "beforeBytes":bytes,"afterBytes":remaining,"overLimit":remaining>limit,"executed":expected.is_some()}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    fn daily(dir: &Path, day: u64) {
        let folder = dir.join(format!("day-{day}"));
        fs::create_dir(&folder).unwrap();
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/hub/scenarios.json"
        ))
        .unwrap();
        let g = fixture["graphs"]["demo"].clone();
        let rev = mijia_rules::revision::Revisions::of(g["nodes"].as_array().unwrap()).unwrap();
        let hub = "a".repeat(64);
        let img = json!({"graph":g,"hash":rev.hash,"layoutHash":rev.layout_hash,"hubKey":hub});
        let version = save_revision(&folder, &img).unwrap();
        let backup =
            json!({"hubKey":hub,"format":"mijia-rules-v1","rules":{"demo":img},"variables":{}});
        let index = json!({"hubKey":hub,"day":day,"timezone":"UTC+08:00","versions":{"demo":version.strip_prefix(&folder).unwrap()}});
        fs::write(folder.join("index.json"), index.to_string()).unwrap();
        fs::write(folder.join("backup.json"), backup.to_string()).unwrap();
    }
    #[test]
    fn only_complete_unchanged_archives_are_pruned_and_latest_survives() {
        let dir = tempfile::tempdir().unwrap();
        let today = current_day().unwrap();
        daily(dir.path(), today - 40);
        daily(dir.path(), today - 39);
        let previous = dir.path().join(format!("day-{}", today - 40));
        let planned = prune(dir.path(), 30, None, None).unwrap();
        assert_eq!(planned["removeDays"], json!([today - 40]));
        assert!(previous.exists());
        let unrelated = previous.join("personal.txt");
        fs::write(&unrelated, "retain").unwrap();
        assert!(prune(dir.path(), 30, None, planned["plan"].as_str()).is_err());
        assert!(unrelated.is_file());
        fs::remove_file(unrelated).unwrap();
        assert!(prune(dir.path(), 31, None, planned["plan"].as_str()).is_err());
        let executed = prune(dir.path(), 30, None, planned["plan"].as_str()).unwrap();
        assert_eq!(executed["executed"], true);
        assert!(!previous.exists());
        assert!(dir.path().join(format!("day-{}", today - 39)).exists());
        assert_eq!(
            prune(dir.path(), 30, None, None).unwrap()["removeDays"],
            json!([])
        );
    }
    #[test]
    fn reference_drift_includes_only_variable_definition_changes() {
        let old = json!({"rules":{"r":{"graph":{"nodes":[{"id":"save","type":"varSetString","props":{"scope":"global","id":"old"}}]}}},"variables":{"global":{"old":{"type":"string"}}}});
        let mut latest = old.clone();
        latest["rules"]["r"]["graph"]["nodes"][0]["props"]["id"] = json!("absent");
        let diff = affected(&old, &latest).unwrap();
        assert_eq!(diff["removed"][0]["id"], "old");
        assert_eq!(diff["added"][0]["id"], "absent");
        assert_eq!(diff["missingOrIncompatible"][0]["card"], "save");
    }
}
