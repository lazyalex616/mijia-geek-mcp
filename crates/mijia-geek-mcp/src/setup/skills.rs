//! Versioned local skill trees. Never replace user-maintained skill folders.
use super::*;

const SKILL: &str = "mijia-automation";
const LIMIT: usize = 8 * 1024 * 1024;
const INVALID: &str = "Use a matching mijia-automation package with SKILL.md and its references.";
const MANUAL: &str = "This skill is unmanaged or contains local edits. Preserve it and use a different --dir or merge it manually.";
type Tree = BTreeMap<PathBuf, Vec<u8>>;

pub(super) fn version_matches(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut lines = text.lines();
    if lines.next() != Some("---") {
        return false;
    }
    let mut name = false;
    let mut version = false;
    for l in lines {
        if l == "---" {
            return name && version;
        }
        name |= l.trim() == "name: mijia-automation";
        version |= l.trim() == format!("version: \"{VERSION}\"")
            || l.trim() == format!("version: \"{VERSION}-local\"");
    }
    false
}

fn check_name(p: &Path) -> Result<()> {
    if p.components().count() > 8
        || !p
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
        || p.to_str().is_none_or(|name| {
            name.contains(':')
                || (!cfg!(windows) && name.contains('\\'))
                || name.chars().any(char::is_control)
        })
    {
        return Err(INVALID.into());
    }
    if p != Path::new("SKILL.md")
        && (!p.starts_with("references") || p.extension().is_none_or(|e| e != "md"))
    {
        return Err(INVALID.into());
    }
    Ok(())
}

fn validate(tree: &Tree) -> Result<()> {
    for file in tree.keys() {
        check_name(file)?;
    }
    if !tree
        .get(Path::new("SKILL.md"))
        .is_some_and(|b| version_matches(b))
        || !tree.contains_key(Path::new("references/rule-editing.md"))
        || !tree.contains_key(Path::new("references/devices.md"))
        || tree
            .values()
            .any(|bytes| bytes.is_empty() || std::str::from_utf8(bytes).is_err())
    {
        return Err(INVALID.into());
    }
    Ok(())
}

fn read_tree(root: &Path) -> Result<Tree> {
    let mut files = Tree::new();
    let mut todo = vec![PathBuf::new()];
    let mut remaining = LIMIT;
    let mut seen = 0;
    while let Some(folder) = todo.pop() {
        for item in fs::read_dir(root.join(&folder)).map_err(|_| IO)? {
            seen += 1;
            if seen > 240 {
                return Err(INVALID.into());
            }
            let item = item.map_err(|_| IO)?;
            let path = folder.join(item.file_name());
            let kind = item.file_type().map_err(|_| IO)?;
            if kind.is_dir() && path.starts_with("references") && path.components().count() < 8 {
                todo.push(path);
            } else if kind.is_file() {
                check_name(&path)?;
                let data = regular(&item.path(), remaining)?;
                remaining -= data.len();
                files.insert(path, data);
            } else {
                return Err(INVALID.into());
            }
        }
    }
    Ok(files)
}

fn load(a: &Args) -> Result<Tree> {
    let tree = if let Some(p) = a.get("--from") {
        if a.has("--archive") {
            return Err(BAD.into());
        }
        let p = Path::new(p);
        let folder = if p.join("SKILL.md").is_file() {
            p.to_owned()
        } else {
            p.join(".agents/skills/mijia-automation")
        };
        directory(&folder, false)?;
        read_tree(&folder)?
    } else {
        let archive = packages::load(a, VERSION, &format!("mijia-automation-{VERSION}.tar.gz"))?;
        let mut out = Tree::new();
        for (p, b) in packages::unpack(&archive, LIMIT)? {
            let name = p.strip_prefix(SKILL).map_err(|_| INVALID)?;
            if out.insert(name.to_owned(), b).is_some() {
                return Err(INVALID.into());
            }
        }
        out
    };
    validate(&tree)?;
    Ok(tree)
}

fn fingerprint(tree: &Tree) -> Result<String> {
    let mut hashes = Vec::new();
    for (path, data) in tree {
        check_name(path)?;
        hashes.extend_from_slice(path.to_str().ok_or(INVALID)?.replace('\\', "/").as_bytes());
        hashes.push(0);
        hashes.extend_from_slice(sha(data).as_bytes());
    }
    Ok(sha(&hashes))
}

// Keep the prior public Markdown in one hidden receipt, not a second
// SKILL.md directory that a client could discover and activate.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    current: String,
    previous: Option<String>,
    files: BTreeMap<PathBuf, String>,
}

fn load_managed(dest: &Path, mark: &Path) -> Result<(Option<Tree>, Option<Tree>)> {
    let present = |path: &Path| match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(IO),
    };
    if !present(dest)? {
        return if present(mark)? {
            Err(MANUAL.into())
        } else {
            Ok((None, None))
        };
    }
    directory(dest, false)?;
    let tree = read_tree(dest).map_err(|_| MANUAL)?;
    let info: Receipt =
        serde_json::from_slice(&regular(mark, LIMIT * 6 + 1024 * 1024).map_err(|_| MANUAL)?)
            .map_err(|_| MANUAL)?;
    if fingerprint(&tree)? != info.current {
        return Err(MANUAL.into());
    }
    let previous = if let Some(hash) = info.previous {
        let prior: Tree = info
            .files
            .into_iter()
            .map(|(p, text)| (p, text.into_bytes()))
            .collect();
        if prior.len() > 240
            || prior.values().map(Vec::len).sum::<usize>() > LIMIT
            || !prior.contains_key(Path::new("SKILL.md"))
            || fingerprint(&prior)? != hash
        {
            return Err(MANUAL.into());
        }
        Some(prior)
    } else if info.files.is_empty() {
        None
    } else {
        return Err(MANUAL.into());
    };
    Ok((Some(tree), previous))
}

pub(super) fn manage(a: &Args, verb: &str) -> Result<Value> {
    match verb {
        "install" => a.allow(&["--dir", "--from", "--archive", "--execute"])?,
        "rollback" => a.allow(&["--dir", "--execute"])?,
        _ => return Err(BAD.into()),
    }
    let root = match a.get("--dir") {
        Some(path) => PathBuf::from(path),
        None => home()?.join(".agents/skills"),
    };
    let apply = a.has("--execute");
    directory(&root, false)?;
    let dest = root.join(SKILL);
    let receipt = root.join(".mijia-automation-managed.json");
    let (old, previous) = load_managed(&dest, &receipt)?;
    if verb == "rollback" && old.is_none() {
        return Err("No managed skill installation to revert.".into());
    }
    if !apply && verb == "install" && !a.has("--from") && !a.has("--archive") {
        return Ok(
            json!({"applied":false,"destination":dest,"source":"GitHub release","version":VERSION}),
        );
    }
    let incoming = if verb == "install" {
        Some(load(a)?)
    } else {
        previous
    };
    if old == incoming {
        return Ok(json!({"applied":false,"unchanged":true,"destination":dest}));
    }
    let result = json!({"applied":apply,"destination":dest,"operation":verb,
        "remove":incoming.is_none(),"files":incoming.as_ref().map(Tree::len)});
    if !apply {
        return Ok(result);
    }
    directory(&root, true)?;
    let stage = tempfile::tempdir_in(&root).map_err(|_| IO)?;
    let staged = stage.path().join("new");
    let retired = stage.path().join("old");
    let next = stage.path().join("receipt");
    if let Some(ref files) = incoming {
        fs::create_dir(&staged).map_err(|_| IO)?;
        for (path, content) in files {
            check_name(path)?;
            let to = staged.join(path);
            fs::create_dir_all(to.parent().ok_or(IO)?).map_err(|_| IO)?;
            write_new(&to, content)?;
        }
        if &read_tree(&staged)? != files {
            return Err(INVALID.into());
        }
        let mut info = Receipt {
            current: fingerprint(files)?,
            ..Receipt::default()
        };
        if let Some(ref prior) = old {
            info.previous = Some(fingerprint(prior)?);
            for (path, data) in prior {
                info.files.insert(
                    path.clone(),
                    std::str::from_utf8(data).map_err(|_| MANUAL)?.into(),
                );
            }
        }
        write_new(&next, &serde_json::to_vec(&info).map_err(|_| IO)?)?;
    }
    // Recheck after a possibly slow download before moving any active tree.
    if load_managed(&dest, &receipt)?.0 != old {
        return Err(MANUAL.into());
    }
    if old.is_some() {
        fs::rename(&dest, &retired).map_err(|_| IO)?;
    }
    let mut installed = false;
    let swapped = (|| -> io::Result<()> {
        if incoming.is_some() {
            fs::rename(&staged, &dest)?;
            installed = true;
            fs::rename(&next, &receipt)?;
        } else {
            fs::remove_file(&receipt)?;
        }
        Ok(())
    })();
    if swapped.is_err() {
        if (installed && fs::rename(&dest, &staged).is_err())
            || (old.is_some() && fs::rename(&retired, &dest).is_err())
        {
            let archived = stage.keep();
            return Err(format!(
                "Could not restore previous skill. Preserve {} for manual recovery.",
                archived.display()
            ));
        }
        return Err(IO.into());
    }
    Ok(result)
}
