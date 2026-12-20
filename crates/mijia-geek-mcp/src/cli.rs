//! A short-lived client of the existing server. Never start a gateway session here.
mod analyze;
pub(crate) use analyze::{backup as snapshot_backup, diff as snapshot_diff};
mod climate;
mod conflict;
mod control;
pub(crate) mod discover;
mod display;
mod home;
mod scenario;
pub(crate) mod studio;
#[cfg(test)]
mod tests;
pub(crate) mod workbench;

use mijia_mcp::client::{Client, Tools};
use mijia_service::{Error, Result};
use serde_json::{Value, json};

type Parsed<T> = std::result::Result<T, &'static str>;

#[derive(Debug)]
enum Task {
    Tool(&'static str),
    Lights(Option<bool>),
    History(Option<String>),
    Trace(String),
    Control { save: Option<String> },
    Climate,
    Local,
    Watch(usize),
    Home,
    Manage,
    Sim,
    Lint,
    Mixed,
    Ble,
    Scenes,
    Version,
    Doctor,
}

#[derive(Debug)]
pub struct Command {
    task: Task,
    args: Value,
    json: bool,
    verbose: bool,
    fields: Option<Vec<String>>,
}

fn args_untrusted_bridge(args: &Value, data: &Value) -> bool {
    if args.get("bridge").is_none() {
        return false;
    }
    let item = &data["items"][0];
    if data["transport"] != "geek_bridge" {
        return true;
    }
    if data["complete"] != true {
        return false;
    }
    if args["execute"] != true {
        return item["status"] != "preview";
    }
    if item["name"] != args["bridge"]["name"] || item["op"] != args["bridge"]["op"] {
        return true;
    }
    if args["bridge"]["op"] == "reset" {
        return !matches!(item["status"].as_str(), Some("reset" | "unchanged"))
            || item["actual"] != 0;
    }
    if args["bridge"]["op"] == "refresh" {
        return item["status"] != "sampled" || item["actual"].is_null();
    }
    !matches!(item["status"].as_str(), Some("verified" | "unchanged"))
        || item["actual"] != args["bridge"]["value"]
}
fn number(value: &str, max: u64) -> Parsed<u64> {
    value
        .parse()
        .ok()
        .filter(|v| (1..=max).contains(v))
        .ok_or("invalid number or out of range")
}

impl Command {
    pub fn parse(input: &[String]) -> Parsed<Option<Self>> {
        let Some((verb, rest)) = input.split_first() else {
            return Ok(None);
        };
        let (verb, rest) = match (verb.as_str(), rest) {
            ("rules", [cmd, tail @ ..]) if cmd == "trace" => ("trace", tail),
            ("rules", _) => return Ok(None),
            (s, _) if s.starts_with('-') => return Ok(None),
            (s, r) => (s, r),
        };
        let ac_history = verb == "ac"
            && rest
                .first()
                .is_some_and(|v| matches!(v.as_str(), "history" | "stats"));
        let mut args = json!({});
        let mut names = vec![];
        let mut lights = None;
        let mut execute = None;
        let mut json = false;
        let mut verbose = false;
        let mut fields = None;
        let mut iter = rest.iter();
        while let Some(arg) = iter.next() {
            let mut next = || {
                iter.next()
                    .map(String::as_str)
                    .filter(|v| !v.starts_with("--") && !v.trim().is_empty())
                    .ok_or("option requires a value")
            };
            let (key, value) = match arg.as_str() {
                "--json" => {
                    json = true;
                    continue;
                }
                "--verbose" => {
                    verbose = true;
                    continue;
                }
                "--fields" if verb == "devices" && fields.is_none() => {
                    fields = Some(display::device_fields(next()?)?);
                    continue;
                }
                "--dry-run" | "--execute"
                    if matches!(
                        verb,
                        "set" | "action" | "batch" | "scene" | "ac" | "automation" | "bridge"
                    ) && execute.is_none() =>
                {
                    execute = Some(arg == "--execute");
                    continue;
                }
                "--on" | "--off" if verb == "lights" && lights.is_none() => {
                    lights = Some(arg == "--on");
                    continue;
                }
                "--room" | "--query" | "--group" | "--category" | "--capability"
                    if matches!(verb, "devices" | "sources" | "snapshot" | "lights")
                        && !(verb == "lights" && arg == "--category") =>
                {
                    (&arg[2..], json!(next()?))
                }
                "--online" | "--offline" if matches!(verb, "devices" | "sources" | "snapshot") => {
                    ("online", json!(arg == "--online"))
                }
                "--refresh"
                    if matches!(
                        verb,
                        "devices"
                            | "doctor"
                            | "sources"
                            | "lights"
                            | "snapshot"
                            | "capabilities"
                            | "trace"
                            | "get"
                    ) =>
                {
                    ("refresh", json!(true))
                }
                "--fresh" if matches!(verb, "lights" | "get" | "snapshot" | "trace") => {
                    ("maxAgeSeconds", json!(0))
                }
                "--allow-ha" if matches!(verb, "get" | "snapshot") => ("allowHa", json!(true)),
                "--cursor" if matches!(verb, "watch" | "events") => ("cursor", json!(next()?)),
                "--minutes"
                    if ac_history
                        || matches!(verb, "history" | "trace" | "doctor" | "stats")
                        || (verb == "automation"
                            && rest.first().is_some_and(|v| v == "replay")) =>
                {
                    (
                        "minutes",
                        json!(number(
                            next()?,
                            if ac_history || matches!(verb, "history" | "stats") {
                                525600
                            } else {
                                10080
                            }
                        )?),
                    )
                }
                "--expired-cert" if verb == "diagnose" => ("expiredCert", json!(true)),
                "--evidence"
                    if verb == "automation" && rest.first().is_some_and(|v| v == "conflicts") =>
                {
                    ("evidence", json!(true))
                }
                "--days" if verb == "room" && rest.first().is_some_and(|v| v == "environment") => {
                    let days = number(next()?, 90)?;
                    if !matches!(days, 7 | 30 | 90) {
                        return Err("expected 7, 30 or 90 days");
                    }
                    ("minutes", json!(days * 1440))
                }
                "--days" if ac_history || matches!(verb, "history" | "stats") => {
                    ("minutes", json!(number(next()?, 365)? * 1440))
                }
                "--bucket" if verb == "history" => {
                    let unit = next()?;
                    if !matches!(unit, "hour" | "day" | "month") {
                        return Err("expected hour/day/month");
                    }
                    ("bucket", json!(unit))
                }
                "--limit"
                    if ac_history
                        || matches!(verb, "history" | "trace" | "watch")
                        || (verb == "automation"
                            && rest.first().is_some_and(|v| v == "replay")) =>
                {
                    ("limit", json!(number(next()?, 500)?))
                }
                "--issues" if verb == "snapshot" => ("onlyIssues", json!(true)),
                "--with-readings" if verb == "doctor" => ("withReadings", json!(true)),
                flag if flag.starts_with("--") => {
                    return Err("unexpected or conflicting option; see --help");
                }
                _ if arg.trim().is_empty() => return Err("empty argument"),
                _ => {
                    names.push(arg.as_str());
                    continue;
                }
            };
            if args.get(key).is_some() {
                return Err("duplicate or conflicting option");
            }
            args[key] = value;
        }
        let task = match (verb, names.as_slice()) {
            ("ble", [file]) => {
                args = json!({"file":file});
                Task::Ble
            }
            ("status", []) => {
                args["verify"] = json!(true);
                Task::Tool("mijia_status")
            }
            ("version" | "tools", []) => Task::Version,
            ("doctor", []) => Task::Doctor,
            ("devices", []) if execute.is_none() => {
                args["response_format"] = json!("json");
                Task::Tool("mijia_get_devices")
            }
            ("sources", []) => Task::Tool("mijia_get_data_sources"),
            ("lights", []) => {
                args["category"] = json!("light");
                args["properties"] = json!(["light/on"]);
                Task::Lights(lights)
            }
            ("get", [device, props @ ..]) => {
                args["device"] = json!(device);
                if !props.is_empty() {
                    args["properties"] = json!(props);
                }
                Task::Tool("mijia_get_properties")
            }
            ("snapshot", []) => Task::Tool("mijia_snapshot"),
            ("compare", [before, after]) => {
                args = json!({"before":before,"after":after});
                Task::Tool("mijia_compare_snapshot")
            }
            ("capabilities", [] | [_]) => {
                if let Some(device) = names.first() {
                    args["device"] = json!(device)
                }
                Task::Tool("mijia_control_capabilities")
            }
            ("history", [device, props @ ..]) if props.len() <= 1 => {
                args["did"] = json!(device);
                Task::History(props.first().map(|v| v.to_string()))
            }
            ("trace", [rule]) | ("automation", ["replay", rule]) if execute.is_none() => {
                Task::Trace(rule.to_string())
            }
            ("ac", ["history" | "stats", device]) if ac_history && execute.is_none() => {
                args["device"] = json!(device);
                args["section"] = json!("acHistory");
                Task::Local
            }
            ("ac", _) if ac_history => return Err("expected ac history DEVICE [--days N]"),
            ("offline", [device, property]) => {
                args = json!({"section":"offline","device":device,"property":property});
                Task::Local
            }
            ("cert", ["doctor"]) | ("network", ["audit"]) => {
                args["section"] = json!(if verb == "network" {
                    "network"
                } else {
                    "certDoctor"
                });
                Task::Local
            }
            ("metrics", [] | [_]) => {
                args["section"] = json!("metrics");
                if let Some(n) = names.first() {
                    args["device"] = json!(n)
                }
                Task::Local
            }
            ("bridge", ["status"] | ["status", _]) if execute.is_none() => {
                args["section"] = json!("bridge");
                if let Some(n) = names.get(1) {
                    args["device"] = json!(n)
                }
                Task::Local
            }
            ("bridge", ["refresh" | "reset", n] | ["set", n, _]) => {
                let mut cmd = json!({"op":names[0],"name":n});
                if let Some(v) = names.get(2) {
                    cmd["value"] = match *v {
                        "开" | "on" | "true" => json!(true),
                        "关" | "off" | "false" => json!(false),
                        _ => json!(
                            v.parse::<u32>()
                                .map_err(|_| "expected on/off or an authorized numeric preset")?
                        ),
                    };
                }
                args = json!({"bridge":cmd,"execute":execute.unwrap_or(false)});
                Task::Manage
            }
            (
                "automation",
                [
                    op @ ("pause" | "resume" | "acknowledge"),
                    kind @ ("device" | "rule"),
                    target,
                ],
            ) => {
                args = json!({"automation":{"op":op,(*kind):target},"execute":execute.unwrap_or(false)});
                Task::Manage
            }
            ("automation", ["lint", path]) if execute.is_none() => {
                args = json!({"file":path});
                Task::Lint
            }
            ("automation", ["simulate", path]) if execute.is_none() => {
                args = json!({"file":path});
                Task::Sim
            }
            ("automation", ["explain"] | ["explain", _] | ["lint"]) if execute.is_none() => {
                args = json!({"section":"inspect","op":names[0]});
                if let Some(rule) = names.get(1) {
                    args["rule"] = json!(rule);
                }
                Task::Local
            }
            ("scene", ["run", file]) => {
                args = json!({"file":file,"execute":execute.unwrap_or(false)});
                Task::Mixed
            }
            ("ac", ["comfort"] | ["comfort", _])
            | ("room", ["status" | "environment"] | ["status" | "environment", _])
            | ("health", ["report"])
            | ("automation", ["conflicts"])
            | ("routes", [] | [_])
            | ("diagnose", [])
            | ("backup", [_])
            | ("stats", [_] | [_, _])
            | ("benchmark", [] | [_])
            | ("alias", ["list"])
            | ("backup", ["diff", _, _])
                if execute.is_none() =>
            {
                args["verb"] = json!(verb);
                args["words"] = json!(names);
                Task::Home
            }
            ("cert", ["status"])
            | ("health" | "offline" | "events", [])
            | ("automation", [] | ["status"])
                if execute.is_none() =>
            {
                args["section"] = json!(verb);
                Task::Local
            }
            ("watch", []) => {
                args["section"] = json!("events");
                let n = args["limit"].take().as_u64().unwrap_or(10);
                args.as_object_mut().unwrap().shift_remove("limit");
                Task::Watch(n as usize)
            }
            ("ac", _) => {
                args = climate::parse(&names, execute)?;
                Task::Climate
            }
            ("scene", ["list"]) if execute.is_none() => Task::Scenes,
            ("set" | "action" | "batch" | "scene", _) => {
                let (request, save) = control::parse(verb, &names, execute)?;
                args = request;
                Task::Control { save }
            }
            _ => return Err("unsupported command or wrong arguments; see --help"),
        };
        Ok(Some(Self {
            task,
            args,
            json,
            verbose,
            fields,
        }))
    }

    pub async fn run(&self) -> Result<()> {
        if matches!(self.task, Task::Scenes) {
            return self.print(&control::list()?);
        }
        if matches!(self.task, Task::Climate) && self.args["_list"] == true {
            return self.print(&climate::list()?);
        }
        if matches!(self.task, Task::Ble) {
            return self.print(&home::ble(home::file_value(&self.args["file"])?)?);
        }
        if matches!(self.task, Task::Lint) {
            let raw = control::load(
                std::path::Path::new(self.args["file"].as_str().unwrap_or_default()),
                false,
            )
            .map_err(Error::Invalid)?;
            return self.print(&mijia_mcp::tools::lint_automation(raw.as_bytes())?);
        }
        if matches!(self.task, Task::Home)
            && self.args["words"][0] == "diff"
            && self.args["verb"] == "backup"
        {
            return self.print(&analyze::diff(&self.args["words"])?);
        }
        let client = crate::profile::connect().await?;
        let data = match self.task {
            Task::Version => client.catalog_status().await,
            Task::Doctor => self.doctor(&client).await,
            Task::Watch(n) => {
                let result = self.watch(&client, n).await;
                client.close().await;
                return result;
            }
            _ => self.call(&client).await,
        };
        client.close().await;
        self.print(&data?)
    }

    async fn watch(&self, client: &dyn Tools, n: usize) -> Result<()> {
        let mut args = self.args.clone();
        for i in 0..n {
            if i > 0 {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await
            }
            let reply = client.call("mijia_status", args.clone()).await?;
            let data = &reply["local"];
            args["cursor"] = json!(
                data["cursor"]
                    .as_str()
                    .ok_or(Error::Protocol("missing event cursor"))?
            );
            self.print(data)?;
        }
        Ok(())
    }
    async fn doctor(&self, client: &Client) -> Result<Value> {
        let catalog = client.catalog_status().await?;
        let status = client.call("mijia_status", json!({"verify":true})).await?;
        let mut data = json!({"catalog":catalog,"status":status});
        if status["connected"] == true && status["responsive"] != false {
            // A mismatched deployment may lack a whole group of tools. Keep
            // the version evidence even when the rest of the probe fails.
            if !catalog["missing"]
                .as_array()
                .is_some_and(|v| v.iter().any(|t| t == "mijia_get_data_sources"))
            {
                data["sources"] = client
                    .call(
                        "mijia_get_data_sources",
                        json!({"refresh":self.args["refresh"]==true}),
                    )
                    .await
                    .unwrap_or_else(|_| json!({"error":"sources_unavailable"}));
            }
            data["health"] = client
                .call("mijia_health_check", self.args.clone())
                .await
                .unwrap_or_else(|_| json!({"error":"health_unavailable"}));
        }
        Ok(data)
    }

    async fn call(&self, client: &dyn Tools) -> Result<Value> {
        let mut args = self.args.clone();
        let tool = match &self.task {
            Task::Tool(name) => *name,
            Task::Lights(_) => "mijia_get_properties",
            Task::History(prop) => {
                if let Some(property) = prop {
                    select_property(client, &mut args, property).await?;
                }
                "mijia_get_history"
            }
            Task::Trace(name) => {
                let listing = client
                    .call("mijia_get_graphs", json!({"response_format":"json"}))
                    .await?;
                let graphs = listing["graphs"]
                    .as_array()
                    .ok_or(Error::Protocol("missing graph list"))?;
                if listing["truncated"] == true
                    || listing["count"].as_u64() != Some(graphs.len() as u64)
                {
                    return Err(Error::Protocol("incomplete graph list"));
                }
                let mut matches = graphs
                    .iter()
                    .filter(|g| g["id"] == *name || g["name"] == *name);
                let id = matches
                    .next()
                    .and_then(|g| g["id"].as_str())
                    .ok_or(Error::Invalid("rule not found"))?;
                if matches.next().is_some() {
                    return Err(Error::Invalid("ambiguous rule; use ID"));
                }
                args["id"] = json!(id);
                "mijia_trace"
            }
            Task::Control { .. } => "mijia_control",
            Task::Climate => return climate::call(client, args).await,
            Task::Home => return home::run(client, &args).await,
            Task::Sim => {
                let snapshot = home::file_value(&args["file"])?;
                return home::status(
                    client,
                    json!({"section":"inspect","op":"simulate","snapshot":snapshot}),
                )
                .await;
            }
            Task::Mixed => return scenario::run(client, &args).await,
            Task::Manage => "mijia_control",
            Task::Local => "mijia_status",
            _ => unreachable!("local or metadata command"),
        };
        let mut data = client.call(tool, args).await?;
        if matches!(self.task, Task::Manage)
            && (data["execute"] != self.args["execute"]
                || data["localOnly"] != true
                || !data["items"].is_array()
                || !data["complete"].is_boolean()
                || (args_untrusted_bridge(&self.args, &data)))
        {
            return Err(Error::Protocol(
                "unverified local receipt; inspect state and do not resend",
            ));
        }
        if matches!(self.task, Task::Local) {
            return data
                .get_mut("local")
                .filter(|v| v.is_object())
                .map(Value::take)
                .ok_or(Error::Protocol("server lacks local diagnostics"));
        }
        if let Task::Control { save } = &self.task {
            control::verify(&self.args, &data)?;
            if let Some(name) = save
                && data["complete"] == true
            {
                control::save(name, &self.args, &data)?;
                data["saved"] = json!(true);
            }
        }
        Ok(data)
    }

    fn print(&self, data: &Value) -> Result<()> {
        let value = if let Some(keys) = &self.fields {
            display::project_devices(data, keys)?
        } else if let Task::Lights(filter) = self.task {
            display::lights(data, filter, self.verbose || self.json)?
        } else if self.json || self.verbose {
            data.clone()
        } else {
            display::compact(data, &self.task)
        };
        if self.verbose && !self.json {
            println!("{value:#}");
        } else {
            println!("{value}");
        }
        match self.task {
            Task::Local
                if self.args["section"] == "offline"
                    && self.args.get("device").is_some()
                    && data["probe"]["complete"] != true =>
            {
                Err(Error::Unavailable("offline probe incomplete"))
            }
            Task::Manage | Task::Mixed if data["complete"] != true => Err(Error::Conflict(
                "incomplete plan; check receipts without resending",
            )),
            Task::Climate if data["complete"] != true => Err(Error::Conflict(
                "incomplete local AC result, inspect the device before making changes",
            )),
            Task::Control { .. } if data["complete"] != true => Err(Error::Conflict(
                "device control incomplete; inspect each item before retrying",
            )),
            Task::Version if data["match"] != true => {
                Err(Error::Conflict("server version or tools differ"))
            }
            Task::Doctor
                if data["catalog"]["match"] != true
                    || data["status"]["connected"] != true
                    || data["status"]["responsive"] == false
                    || data["sources"]["error"].is_string()
                    || data["health"]["error"].is_string() =>
            {
                Err(Error::Unavailable(
                    "incomplete diagnostics; inspect catalog and gateway status",
                ))
            }
            _ => Ok(()),
        }
    }
}

async fn select_property(client: &dyn Tools, args: &mut Value, property: &str) -> Result<()> {
    // A scoped reader can query exact ports without access to device details.
    // Keep named capability resolution and its ambiguity checks unchanged.
    if let Some((s, p)) = property.trim().split_once('/')
        && s.bytes().all(|c| c.is_ascii_digit())
        && p.bytes().all(|c| c.is_ascii_digit())
    {
        let id = |v: &str| {
            v.parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or(Error::Invalid("expected positive siid/piid"))
        };
        args["siid"] = json!(id(s)?);
        args["piid"] = json!(id(p)?);
        return Ok(());
    }
    let details = client
        .call(
            "mijia_get_device",
            json!({"dids":[args["did"]],"capability":property,"response_format":"json"}),
        )
        .await?;
    let [device] = details["devices"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    else {
        return Err(Error::Invalid("device unavailable"));
    };
    if details["truncated"] == true || device["found"] == false {
        return Err(Error::Protocol("device detail unavailable"));
    }
    let mut entries = device["properties"].as_array().into_iter().flatten();
    let p = entries.next().ok_or(Error::Invalid("unknown property"))?;
    if entries.next().is_some() {
        return Err(Error::Invalid("ambiguous property; use siid/piid"));
    }
    args["did"] = device["did"].clone();
    args["siid"] = p["siid"].clone();
    args["piid"] = p["piid"].clone();
    Ok(())
}
