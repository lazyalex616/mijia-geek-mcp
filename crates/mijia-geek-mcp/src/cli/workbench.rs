//! Inspection commands. Never call a gateway writer, including for simulation.
mod diagram;
mod diagram_notes;
mod guard;
mod helpers;
mod observe;
mod relations;
mod trials;
use super::{Client, Error, Result, Tools, Value, analyze, json};
use mijia_rules::simulation;
use std::{io::Read, path::Path};
const BAD: Error = Error::Invalid("expected a graph ID, a graph JSON file or backup.json#id");
const OPT: Error = Error::Invalid("invalid arguments, see mijia help rules");
pub(crate) fn handles(args: &[String]) -> bool {
    if args.iter().any(|s| matches!(s.as_str(), "-h" | "--help")) {
        return false;
    }
    matches!(args,[v,k,..] if (v=="rules"&&matches!(k.as_str(),"observe"|"guard"|"cases"|"test"|"replay"|"shadow"|"audit"|"simulate"|"suggest"|"archive"|"rehearse"|"compare"|"render"|"map"|"investigate"))||(v=="bridge"&&k=="template"))
}
fn read(path: &str) -> Result<Value> {
    let path = Path::new(path);
    const MAX: u64 = 32 << 20;
    if !path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX)
    {
        return Err(BAD);
    }
    let mut raw = String::new();
    std::fs::File::open(path)
        .map_err(|_| BAD)?
        .take(MAX + 1)
        .read_to_string(&mut raw)
        .map_err(|_| BAD)?;
    if raw.len() > MAX as usize {
        return Err(BAD);
    }
    serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|_| Error::Invalid("expected UTF-8 JSON"))
}
#[derive(Default)]
struct Source(Option<Client>);
impl Source {
    async fn service(&mut self) -> Result<&Client> {
        if self.0.is_none() {
            self.0 = Some(crate::profile::connect().await?)
        }
        self.0.as_ref().ok_or(Error::Disconnected)
    }
    async fn graph(&mut self, s: &str) -> Result<Value> {
        let mut v = if let Some((file, id)) = s.rsplit_once('#') {
            let mut snapshot = read(file)?;
            snapshot["rules"].get_mut(id).map(Value::take).ok_or(BAD)?
        } else if Path::new(s).exists() || s.ends_with(".json") {
            read(s)?
        } else {
            if s.is_empty()
                || s.starts_with('-')
                || s.len() > 128
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            {
                return Err(BAD);
            }
            self.service()
                .await?
                .call(
                    "mijia_get_graph",
                    json!({"id":s,"detail":"full","format":"json"}),
                )
                .await?
        };
        if v.get("graph").is_some() {
            v = v["graph"].take()
        }
        if v.is_array() {
            v = json!({"nodes":v})
        }
        if !v["nodes"].is_array() {
            return Err(BAD);
        }
        Ok(v)
    }
    async fn bridge(
        &mut self,
        kind: &str,
        device: &str,
        s: &str,
        i: &str,
        extra: &[&str],
    ) -> Result<Value> {
        let (write, levels) = match extra {
            [] => (false, None),
            ["--writable"] => (true, None),
            ["--levels", hi, lo] => (
                true,
                Some([hi.parse().map_err(|_| OPT)?, lo.parse().map_err(|_| OPT)?]),
            ),
            _ => return Err(OPT),
        };
        let out = self
            .service()
            .await?
            .call(
                "mijia_get_device",
                json!({"dids":[device],"detail":"full","response_format":"json"}),
            )
            .await?;
        if out["truncated"] == true || out["devices"].as_array().is_none_or(|a| a.len() != 1) {
            return Err(Error::Invalid("expected one complete local device"));
        }
        mijia_mcp::tools::bridge_template(
            &out["devices"][0],
            kind,
            s.parse().map_err(|_| OPT)?,
            i.parse().map_err(|_| OPT)?,
            write,
            levels,
        )
    }
    async fn call(&mut self, a: &[&str]) -> Result<Value> {
        match a {
            ["bridge", "template", kind, did, siid, iid, extra @ ..] => {
                self.bridge(kind, did, siid, iid, extra).await
            }
            [
                "rules",
                verb @ ("cases" | "test" | "replay" | "shadow" | "audit"),
                tail @ ..,
            ] => trials::run(self, verb, tail).await,
            ["rules", "observe", tail @ ..] => observe::run(self, tail).await,
            ["rules", "guard", batch, suite] => {
                let tests = read(suite)?;
                guard::check(self.service().await?, Path::new(batch), &tests).await
            }
            ["rules", "archive", dir] => helpers::archive(self, Path::new(dir)).await,
            ["rules", "suggest", file, room] => {
                let t = read(file)?;
                helpers::suggest(self.service().await?, &t, room).await
            }
            ["rules", "rehearse", scenario, graphs @ ..] if (1..=64).contains(&graphs.len()) => {
                let events = read(scenario)?;
                let mut inputs = Vec::new();
                let mut size = 0;
                for src in graphs {
                    let g = self.graph(src).await?;
                    size += g.to_string().len();
                    if size > 8 * 1024 * 1024 {
                        return Err(BAD);
                    }
                    inputs.push(g);
                }
                helpers::rehearse(&inputs, &events)
            }
            ["rules", "simulate", file, scenario] => {
                let events = read(scenario)?;
                simulation::simulate(&self.graph(file).await?, &events).map_err(|_| {
                    Error::Invalid("invalid simulation graph or scenario, see docs/simulation.md")
                })
            }
            ["rules", "compare", a, b, scenario] => {
                let events = read(scenario)?;
                simulation::compare(&self.graph(a).await?, &self.graph(b).await?, &events)
                    .map_err(|_| Error::Invalid("invalid graph pair or scenario"))
            }
            ["rules", "render", graph, file, extra @ ..] => {
                let mut old = None;
                let mut trace = None;
                for opt in extra.chunks(2) {
                    match opt {
                        ["--before", other] if old.is_none() => {
                            old = Some(self.graph(other).await?)
                        }
                        ["--trace", path] if trace.is_none() => trace = Some(read(path)?),
                        _ => return Err(OPT),
                    }
                }
                let pic = diagram::Diagram::rule(
                    &self.graph(graph).await?,
                    old.as_ref(),
                    trace.as_ref(),
                )?;
                pic.save(file)
            }
            ["rules", "map", file, extra @ ..] => {
                let opts = trials::Options::parse(
                    extra,
                    &["--backup", "--focus", "--room", "--hops", "--nas"],
                )?;
                let nas = opts.0.contains_key("--nas");
                if nas && opts.0.contains_key("--backup") {
                    return Err(OPT);
                }
                let focus = opts.0.get("--focus").copied();
                let room = opts.0.get("--room").copied();
                if room.is_some() && (focus.is_some() || opts.0.contains_key("--backup")) {
                    return Err(OPT);
                }
                if room.is_none() && focus.is_none() && opts.0.contains_key("--hops") {
                    return Err(OPT);
                }
                let mut raw = if let Some(path) = opts.0.get("--backup") {
                    read(path)?.get_mut("rules").map(Value::take).ok_or(BAD)?
                } else {
                    analyze::graphs(self.service().await?).await?
                };
                let mut net = relations::Home::new(&raw)?;
                if room.is_some() || focus.is_some() {
                    let mut keys = std::collections::BTreeSet::new();
                    if let Some(room) = room {
                        let r = self
                            .service()
                            .await?
                            .call(
                                "mijia_get_devices",
                                json!({"room":room,"response_format":"json"}),
                            )
                            .await?;
                        if r["truncated"] == true {
                            return Err(BAD);
                        }
                        for d in r["devices"]
                            .as_array()
                            .ok_or(BAD)?
                            .iter()
                            .filter(|d| d["roomName"] == room)
                        {
                            keys.insert(format!("device/{}", d["did"].as_str().ok_or(BAD)?));
                        }
                    }
                    let ids = net.focused(focus, &keys, opts.num("--hops", 0, 0, 16)?)?;
                    raw.as_object_mut()
                        .ok_or(BAD)?
                        .retain(|id, _| ids.contains(id));
                    net = relations::Home::new(&raw)?;
                }
                let mut pic = net.diagram()?;
                let mut local = Value::Null;
                if nas {
                    let c = self.service().await?;
                    let hub = analyze::verified_hub(c).await?;
                    if raw
                        .as_object()
                        .ok_or(BAD)?
                        .values()
                        .any(|v| v["hubKey"] != hub)
                    {
                        return Err(Error::Replaced);
                    }
                    let status = c
                        .call("mijia_status", json!({"section":"automation"}))
                        .await?;
                    if analyze::verified_hub(c).await? != hub {
                        return Err(Error::Replaced);
                    }
                    local = net.overlay(
                        &mut pic,
                        &status["local"],
                        room.is_some() || focus.is_some(),
                    )?;
                }
                let mut result = pic.save(file)?;
                if nas {
                    result["localRelations"] = local;
                }
                result["relations"] = json!(net.edges);
                Ok(result)
            }
            ["rules", "investigate", key, extra @ ..] => {
                let options = relations::TraceOptions::parse(extra)?;
                let c = self.service().await?;
                let raw = analyze::graphs(c).await?;
                let net = relations::Home::new(&raw)?;
                net.investigate(c, key, options).await
            }
            _ => Err(OPT),
        }
    }
}
pub(crate) async fn run(args: &[String]) -> Result<Value> {
    let mut source = Source::default();
    let args = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--json")
        .collect::<Vec<_>>();
    let result = source.call(&args).await;
    if let Some(client) = source.0 {
        client.close().await
    }
    result
}
