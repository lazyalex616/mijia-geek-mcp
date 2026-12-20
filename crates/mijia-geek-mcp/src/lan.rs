//! Operator-configured Yeelight LAN access. No broadcast discovery, exported
//! credentials, arbitrary destinations, generic RPC or fallback to another route.
#[cfg(test)]
mod tests;
mod wire;

use mijia_gateway::enrollment::read_private;
use mijia_service::{Error, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::File,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::ExitCode,
};

const CONFIG: Error = Error::Invalid("private MIJIA_LAN_FILE");
const ARGS: Error = Error::Invalid("see mijia lan --help");
const HELP: &str = "mijia lan list [--json]\nmijia lan check NAME [--json]\nmijia lan inspect NAME [--json]\nmijia lan set NAME on|off [--dry-run|--execute] [--json]\nA private MIJIA_LAN_FILE is required. Only the selected device is contacted. LAN power control previews by default. Never replay an uncertain command.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    lights: Vec<Light>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Light {
    name: String,
    host: Ipv4Addr,
    id: String,
    model: String,
    #[serde(default)]
    control: bool,
}

fn valid_name(s: &str) -> bool {
    (1..=96).contains(&s.len())
        && s.trim() == s
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
}
fn config(raw: &[u8]) -> Result<Config> {
    let c: Config = serde_json::from_slice(raw).map_err(|_| CONFIG)?;
    let mut names = HashSet::new();
    let mut hosts = HashSet::new();
    let mut ids = HashSet::new();
    if !(1..=64).contains(&c.lights.len()) {
        return Err(CONFIG);
    }
    for l in &c.lights {
        if !valid_name(&l.name)
            || !l.host.is_private()
            || matches!(l.host.octets()[3], 0 | 255)
            || !l.id.strip_prefix("0x").is_some_and(|s| {
                s.len() == 16
                    && s.bytes().all(|b| b.is_ascii_hexdigit())
                    && s.bytes().any(|b| b != b'0')
            })
            || !(1..=48).contains(&l.model.len())
            || !l
                .model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            || !hosts.insert(l.host)
            || !names.insert(l.name.to_lowercase())
            || !ids.insert(l.id.to_ascii_lowercase())
        {
            return Err(CONFIG);
        }
    }
    Ok(c)
}
#[derive(Debug, PartialEq)]
enum Request<'a> {
    List,
    Check(&'a str),
    Inspect(&'a str),
    Set {
        target: &'a str,
        on: bool,
        execute: bool,
    },
}
fn parse(args: &[String]) -> Result<Request<'_>> {
    let mut words = vec![];
    let mut execute = None;
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--json" if !json => json = true,
            "--execute" | "--dry-run" if execute.is_none() => execute = Some(a == "--execute"),
            s if !s.starts_with('-') => words.push(s),
            _ => return Err(ARGS),
        }
    }
    match words.as_slice() {
        ["list"] if execute.is_none() => Ok(Request::List),
        ["inspect", target] if valid_name(target) && execute.is_none() => {
            Ok(Request::Inspect(target))
        }
        ["check", target] if valid_name(target) && execute.is_none() => Ok(Request::Check(target)),
        ["set", target, v @ ("on" | "off")] if valid_name(target) => Ok(Request::Set {
            target,
            on: *v == "on",
            execute: execute.unwrap_or(false),
        }),
        _ => Err(ARGS),
    }
}
#[cfg(not(windows))]
fn reserve(file: &Path) -> Result<File> {
    let owner = File::open(file).map_err(|_| CONFIG)?;
    owner
        .try_lock()
        .map_err(|_| Error::Busy("another LAN writer"))?;
    Ok(owner)
}
#[cfg(windows)]
fn reserve(file: &Path) -> Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    // Windows byte locks would also block our own independent second open.
    // Disallow competing opens/replacement, then re-read this exact handle.
    let owner = File::options()
        .read(true)
        .share_mode(0)
        .custom_flags(0x00200000)
        .open(file)
        .map_err(|_| Error::Busy("LAN registry unavailable"))?;
    if owner.metadata().map_err(|_| CONFIG)?.file_attributes() & 0x400 != 0 {
        return Err(CONFIG);
    }
    Ok(owner)
}
#[cfg(windows)]
fn still_granted(owner: Option<&File>, _path: &Path, raw: &[u8]) -> bool {
    use std::io::Read;
    let Some(file) = owner else { return false };
    let mut current = Vec::with_capacity(raw.len() + 1);
    file.take(raw.len() as u64 + 1)
        .read_to_end(&mut current)
        .is_ok()
        && current == raw
}
#[cfg(not(windows))]
fn still_granted(owner: Option<&File>, path: &Path, raw: &[u8]) -> bool {
    owner.is_some() && read_private(path).is_ok_and(|v| v.as_slice() == raw)
}
fn local_path(file: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(file.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
        {
            return false;
        }
    }
    file.is_absolute()
}
fn handle(req: Request<'_>, file: &Path) -> Result<Value> {
    if !local_path(file) {
        return Err(CONFIG);
    }
    let raw = read_private(file)?;
    let cfg = config(&raw)?;
    let details = matches!(&req, Request::Inspect(_));
    let (name, desired, execute) = match req {
        Request::List => {
            let rows: Vec<_> = cfg
                .lights
                .iter()
                .map(|d| json!({"name":d.name,"model":d.model,"control":d.control}))
                .collect();
            return Ok(json!({"lights":rows,"count":rows.len(),"inspected":false,"complete":true}));
        }
        Request::Check(name) | Request::Inspect(name) => (name, None, false),
        Request::Set {
            target,
            on,
            execute,
        } => (target, Some(on), execute),
    };
    let lamp = cfg
        .lights
        .iter()
        .find(|l| l.name == name)
        .ok_or(Error::Invalid("unknown LAN lamp"))?;
    if execute && !lamp.control {
        return Err(Error::NotSent("lamp is read only"));
    }
    // One writer per protected registry. Revalidate the private file immediately
    // before sending. Losing a response cannot create a second set_power call.
    let owner = execute.then(|| reserve(file)).transpose()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Unavailable("LAN runtime"))?
        .block_on(async {
            if details {
                return wire::details(lamp, wire::Ports::STANDARD).await;
            }
            wire::run(lamp, desired, execute, wire::Ports::STANDARD, || {
                still_granted(owner.as_ref(), file, &raw)
            })
            .await
        })
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    let json = args.iter().any(|a| a == "--json");
    if args.iter().any(|a| a == "--help" || a == "-h") {
        if json {
            println!(
                "{}",
                json!({"usage":HELP,"previewByDefault":true,"requiresPrivateConfig":true})
            )
        } else {
            println!("{HELP}")
        }
        return ExitCode::SUCCESS;
    }
    let result = parse(args).and_then(|req| {
        let path = std::env::var_os("MIJIA_LAN_FILE")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or(CONFIG)?;
        handle(req, &path)
    });
    match result {
        Ok(v) => {
            println!("{v}");
            if v["complete"] == true {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => crate::report_error(
            json,
            "LAN operation failed",
            Some(&std::io::Error::other(e)),
        ),
    }
}
