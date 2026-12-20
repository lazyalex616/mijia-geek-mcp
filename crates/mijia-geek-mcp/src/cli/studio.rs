//! 1.0 local operations. Only the ordinary reviewed scene path can send commands.
pub(super) mod journal;
pub(crate) mod plans;
mod power;
mod recipes;
use super::{Error, Result, Tools, Value, home, json};
use std::{
    io::{Read, Write},
    path::Path,
};
const BAD: Error = Error::Invalid("invalid arguments; see mijia help COMMAND");
const FILE: Error = Error::Storage("choose an unused, private local file");
const EXPORT_LIMIT: usize = 32 << 20;
pub(crate) fn handles(a: &[String]) -> bool {
    if a.iter().any(|s| matches!(s.as_str(), "-h" | "--help")) {
        return false;
    }
    let k = a.first().map(String::as_str);
    let sub = a.get(1).map(String::as_str);
    matches!(
        k,
        Some("journal" | "energy" | "card" | "recipes" | "commission")
    ) || matches!(
        (k, sub),
        (Some("scene"), Some("convert" | "inspect"))
            | (Some("bridge"), Some("plan" | "doctor"))
            | (Some("group"), Some("plan"))
    )
}
fn save(file: &str, v: &Value) -> Result<()> {
    let path = Path::new(file);
    let p = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(p).map_err(|_| FILE)?;
    let b = serde_json::to_vec_pretty(v).map_err(|_| FILE)?;
    if b.len() > EXPORT_LIMIT {
        return Err(FILE);
    }
    tmp.write_all(&b)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| FILE)?;
    tmp.persist_noclobber(path).map_err(|_| FILE)?;
    Ok(())
}
fn file(s: &str) -> Result<Value> {
    home::file_value(&json!(s))
}
// Journal exports can be much larger than a scene, recipe or tariff file.
fn history_file(s: &str) -> Result<Value> {
    const INVALID: Error =
        Error::Invalid("expected a regular UTF-8 journal JSON file up to 32 MiB");
    let path = Path::new(s);
    let metadata = path.symlink_metadata().map_err(|_| INVALID)?;
    if !metadata.is_file() || metadata.len() > EXPORT_LIMIT as u64 {
        return Err(INVALID);
    }
    let f = std::fs::File::open(path).map_err(|_| INVALID)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let actual = f.metadata().map_err(|_| INVALID)?;
        if actual.dev() != metadata.dev() || actual.ino() != metadata.ino() {
            return Err(INVALID);
        }
    }
    let mut raw = String::new();
    f.take(EXPORT_LIMIT as u64 + 1)
        .read_to_string(&mut raw)
        .map_err(|_| INVALID)?;
    if raw.len() > EXPORT_LIMIT {
        return Err(INVALID);
    }
    serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|_| INVALID)
}
async fn online(c: &dyn Tools, args: &[&str]) -> Result<Value> {
    match args {
        ["journal", verb, options @ ..] if matches!(*verb, "report" | "export") => {
            journal::run(c, verb, options).await
        }
        ["energy", args @ ..] => power::run(c, args).await,
        ["card", device] => plans::card(c, device).await,
        ["bridge", "plan", device] => plans::bridge(c, device).await,
        ["bridge", "doctor"] => plans::diagnose(c).await,
        ["scene", "convert", input, output] => plans::convert(c, &file(input)?, output).await,
        ["group", "plan", group, property, value, out] => {
            plans::group(c, group, property, value, out).await
        }
        ["recipes", "preview", name, bindings] => recipes::preview(c, name, &file(bindings)?).await,
        ["commission"] => plans::commission(c).await,
        _ => Err(BAD),
    }
}
pub(crate) async fn run(a: &[String]) -> Result<Value> {
    let a = a
        .iter()
        .map(String::as_str)
        .filter(|s| *s != "--json")
        .collect::<Vec<_>>();
    match a.as_slice() {
        ["recipes"] | ["recipes", "list"] => Ok(recipes::list()),
        ["recipes", "show", name] => recipes::show(name),
        ["scene", "inspect", input] => plans::inspect(&file(input)?),
        ["energy", "analyze", input, tail @ ..] => power::offline(&history_file(input)?, tail),
        _ => {
            let client = crate::profile::connect().await?;
            let result = online(&client, &a).await;
            client.close().await;
            result
        }
    }
}

#[tokio::test]
async fn energy_analyzes_exported_journals_without_relaxing_other_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("week.json");
    let name = path.to_str().unwrap();
    let readings = (0..1000u64)
        .map(|i| {
            json!({
                "did":"meter","siid":2,"piid":1,"name":"active-power","unit":"W",
                "value":500,"observedAt":1_800_000_000_000u64+i*60_000,"event":false
            })
        })
        .collect::<Vec<_>>();
    save(name, &json!({"readings":readings,"truncated":false})).unwrap();
    assert!(path.metadata().unwrap().len() > 128 << 10);
    assert!(file(name).is_err());
    let report = run(&["energy".into(), "analyze".into(), name.into()])
        .await
        .unwrap();
    assert_eq!(report["meters"][0]["samples"], 1000);
    assert_eq!(report["source"], "supplied_file");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(EXPORT_LIMIT as u64 + 1)
        .unwrap();
    assert!(history_file(name).is_err());
}
