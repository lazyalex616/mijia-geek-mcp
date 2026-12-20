//! Only the command line can request execution. Neither batch input nor a
//! previously saved scene can switch a preview into a write.
use super::{Error, Parsed, Result, Value, json};
use mijia_state::paths::state_directory;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const MAX: usize = 128 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
enum Item {
    Set {
        device: String,
        property: String,
        value: Value,
    },
    Action {
        device: String,
        action: String,
        #[serde(default)]
        r#in: Vec<Value>,
    },
}

fn scalar(text: &str) -> Parsed<Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(_) | Value::Object(_) | Value::Null) => Err("expected a scalar"),
        Ok(value) => Ok(value),
        Err(_) => Ok(json!(text)),
    }
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && name.trim() == name
        && !matches!(name, "list" | "save")
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
}

pub(super) fn directory(create: bool) -> Result<PathBuf> {
    let root = state_directory()?;
    let folder = root.join("scenes");
    for path in [&root, &folder] {
        if create {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(path)
                .map_err(|_| Error::Storage("cannot create scenes directory"))?;
        }
        match path.symlink_metadata() {
            Ok(m) if m.is_dir() && private(&m) => {}
            Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => break,
            _ => return Err(Error::Storage("scene directory must be private and local")),
        }
    }
    Ok(folder)
}

fn private(_meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        _meta.permissions().mode() & 0o077 == 0
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        _meta.file_attributes() & 0x400 == 0
    }
    #[cfg(not(any(windows, unix)))]
    false
}

pub(super) fn list() -> Result<Value> {
    Ok(json!({"scenes":list_named("scene-")?}))
}

pub(super) fn list_named(prefix: &str) -> Result<Vec<String>> {
    let folder = directory(false)?;
    let mut names = vec![];
    if folder
        .try_exists()
        .map_err(|_| Error::Storage("cannot inspect scenes"))?
    {
        for entry in fs::read_dir(folder).map_err(|_| Error::Storage("cannot list scenes"))? {
            let entry = entry.map_err(|_| Error::Storage("cannot inspect scene"))?;
            if let Some(name) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_prefix(prefix))
                .and_then(|s| s.strip_suffix(".json"))
                && valid_name(name)
                && entry.file_type().is_ok_and(|t| t.is_file())
            {
                names.push(name.to_owned());
            }
        }
    }
    names.sort();
    Ok(names)
}

pub(super) fn load(path: &Path, saved: bool) -> Parsed<String> {
    const FAIL: &str = "expected a regular UTF-8 batch file or saved scene up to 128 KiB";
    let m = path.symlink_metadata().map_err(|_| FAIL)?;
    if !m.is_file() || (saved && !private(&m)) || m.len() > MAX as u64 {
        return Err(FAIL);
    }
    let f = fs::File::open(path).map_err(|_| FAIL)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let actual = f.metadata().map_err(|_| FAIL)?;
        if actual.ino() != m.ino() || actual.dev() != m.dev() {
            return Err(FAIL);
        }
    }
    let mut raw = String::new();
    f.take(MAX as u64 + 1)
        .read_to_string(&mut raw)
        .map_err(|_| FAIL)?;
    if raw.len() > MAX {
        return Err(FAIL);
    }
    Ok(raw)
}

fn batch(raw: &str) -> Parsed<Value> {
    let raw = raw.trim_start_matches('\u{feff}');
    if raw.len() > MAX {
        return Err("batch too large");
    }
    let rows: Vec<Item> = serde_json::from_str(raw)
        .map_err(|_| "expected an array of {device,property,value} or {device,action,in} items")?;
    let scalar = |v: &Value| v.is_boolean() || v.is_number() || v.is_string();
    if !(1..=32).contains(&rows.len())
        || !rows.iter().all(|item| match item {
            Item::Set {
                device,
                property,
                value,
            } => !device.trim().is_empty() && !property.trim().is_empty() && scalar(value),
            Item::Action {
                device,
                action,
                r#in,
            } => !device.trim().is_empty() && !action.trim().is_empty() && r#in.iter().all(scalar),
        })
    {
        return Err("expected 1-32 items with devices, targets and scalar arguments");
    }
    Ok(json!(rows))
}

fn input(value: &str) -> Parsed<Value> {
    if value.trim_start().starts_with('[') {
        batch(value)
    } else {
        batch(&load(Path::new(value), false)?)
    }
}

pub(super) fn parse(
    verb: &str,
    names: &[&str],
    execute: Option<bool>,
) -> Parsed<(Value, Option<String>)> {
    let mut scene = None;
    let mut save = None;
    let items = match (verb, names) {
        ("set", [device, property, value]) => {
            let v = match *value {
                "on" => json!(true),
                "off" => json!(false),
                _ => scalar(value)?,
            };
            json!([{"device":device,"property":property,"value":v}])
        }
        // The only permitted action argument is speech text. Even "123"
        // or "false" is literal text. Typed arguments belong in batch JSON.
        ("action", [device, action, fields @ ..]) => {
            json!([{"device":device,"action":action,"in":fields}])
        }
        ("batch", [value]) => input(value)?,
        ("scene", ["save", name, value]) if execute.is_none() && valid_name(name) => {
            scene = Some(*name);
            save = Some(name.to_string());
            input(value)?
        }
        ("scene", [name, value]) if valid_name(name) => {
            scene = Some(*name);
            input(value)?
        }
        ("scene", [name]) if valid_name(name) => {
            scene = Some(*name);
            let folder = directory(false).map_err(|_| "invalid scene directory")?;
            let items = batch(&load(&folder.join(format!("scene-{name}.json")), true)?)?;
            if !items
                .as_array()
                .is_some_and(|rows| rows.iter().all(is_pinned))
            {
                return Err("saved scenes require exact device and port addresses");
            }
            items
        }
        _ => return Err("invalid control arguments or scene name; see --help"),
    };
    let mut args = json!({"items":items,"execute":execute.unwrap_or(false)});
    if let Some(scene) = scene {
        args["scene"] = json!(scene)
    }
    Ok((args, save))
}

fn is_pinned(item: &Value) -> bool {
    let Some(did) = item["device"].as_str().and_then(|s| s.strip_prefix("did:")) else {
        return false;
    };
    let port = item.get("property").unwrap_or(&item["action"]);
    let numeric = |id: &str| id.parse::<u32>().is_ok_and(|v| v > 0);
    !did.is_empty()
        && did.trim() == did
        && did.len() <= 252
        && port
            .as_str()
            .and_then(|s| s.split_once('/'))
            .is_some_and(|(s, p)| numeric(s) && numeric(p))
}

pub(super) fn verify(args: &Value, data: &Value) -> Result<()> {
    let n = args["items"].as_array().map(Vec::len);
    let valid = data["items"].as_array().is_some_and(|rows| {
        Some(rows.len()) == n
            && rows.iter().enumerate().all(|(i, row)| {
                if data["complete"] != true {
                    return row["status"].is_string();
                }
                let item = &args["items"][i];
                let key = if item.get("property").is_some() {
                    "property"
                } else {
                    "action"
                };
                let expected = if args["execute"] != true {
                    "preview"
                } else if key == "property" {
                    "verified"
                } else {
                    "accepted"
                };
                let pinned = item["device"].as_str().and_then(|s| s.strip_prefix("did:"));
                pinned.is_none_or(|did| row["did"] == did)
                    && row[key] == item[key]
                    && (row["status"] == expected || row["status"] == "duplicate")
            })
    });
    if data["execute"] != args["execute"]
        || data["truncated"] == true
        || !data["complete"].is_boolean()
        || data["localOnly"] != true
        || data["scene"] != args["scene"]
        || !valid
    {
        return Err(if args["execute"] == true {
            Error::Unknown("incomplete device receipt".into())
        } else {
            Error::Protocol("incomplete device preview")
        });
    }
    Ok(())
}

// Freeze addresses selected in a successful preview. A later alias change
// must never cause a stored scene to target another device.
fn pinned(args: &Value, preview: &Value) -> Result<Vec<u8>> {
    verify(args, preview)?;
    const FAIL: Error = Error::Conflict("scene requires a complete resolved preview");
    if preview["execute"] != false || preview["complete"] != true {
        return Err(FAIL);
    }
    let mut items = args["items"].as_array().ok_or(FAIL)?.clone();
    for (i, item) in items.iter_mut().enumerate() {
        let row = &preview["items"][i];
        if row["status"] != "preview" && row["status"] != "duplicate" {
            return Err(FAIL);
        }
        item["device"] = json!(format!("did:{}", row["did"].as_str().ok_or(FAIL)?));
        let (key, port) = if item.get("property").is_some() {
            ("property", "piid")
        } else {
            ("action", "aiid")
        };
        let id = |k: &str| row[k].as_u64().filter(|v| *v > 0).ok_or(FAIL);
        item[key] = json!(format!("{}/{}", id("siid")?, id(port)?));
        if !is_pinned(item) {
            return Err(FAIL);
        }
    }
    let data = serde_json::to_vec(&items).map_err(|_| FAIL)?;
    if data.len() > MAX {
        return Err(Error::Invalid("resolved scene too large"));
    }
    Ok(data)
}

pub(super) fn save(name: &str, args: &Value, preview: &Value) -> Result<()> {
    let bytes = pinned(args, preview)?;
    save_named("scene-", name, &bytes)
}

pub(super) fn save_named(prefix: &str, name: &str, bytes: &[u8]) -> Result<()> {
    if !valid_name(name) || bytes.len() > MAX {
        return Err(Error::Invalid("scene name or size"));
    }
    let folder = directory(true)?;
    let mut file =
        NamedTempFile::new_in(&folder).map_err(|_| Error::Storage("cannot create scene"))?;
    file.write_all(bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| Error::Storage("cannot save scene"))?;
    file.persist_noclobber(folder.join(format!("{prefix}{name}.json")))
        .map_err(|_| Error::Storage("scene exists or cannot be saved; choose an unused name"))?;
    Ok(())
}
