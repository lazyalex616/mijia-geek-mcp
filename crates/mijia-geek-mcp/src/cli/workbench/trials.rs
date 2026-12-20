//! Data-only automation checks. These commands cannot issue control or rule mutations.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const TRIAL: Error =
    Error::Invalid("invalid scenario, graph, assertions or recording; see docs/simulation.md");

#[derive(Default)]
pub(super) struct Options<'a>(pub(super) BTreeMap<&'a str, &'a str>);
impl<'a> Options<'a> {
    pub fn parse(args: &[&'a str], keys: &[&str]) -> Result<Self> {
        let mut map = BTreeMap::new();
        let mut iter = args.iter().copied();
        while let Some(k) = iter.next() {
            if !keys.contains(&k) {
                return Err(OPT);
            }
            let v = if matches!(k, "--nas" | "--evidence" | "--assume-enabled") {
                "true"
            } else {
                iter.next()
                    .filter(|v| !v.trim().is_empty() && !v.starts_with("--"))
                    .ok_or(OPT)?
            };
            if map.insert(k, v).is_some() {
                return Err(OPT);
            }
        }
        Ok(Self(map))
    }
    fn file(&self, key: &str) -> Result<Option<Value>> {
        self.0.get(key).map(|v| read(v)).transpose()
    }
    pub fn num(&self, key: &str, default: usize, min: usize, max: usize) -> Result<usize> {
        self.0.get(key).map_or(Ok(default), |v| {
            v.parse()
                .ok()
                .filter(|x| (min..=max).contains(x))
                .ok_or(OPT)
        })
    }
    fn enable(&self, g: &mut Value) -> Result<()> {
        if self.0.contains_key("--assume-enabled") {
            if !g["cfg"].is_null() && !g["cfg"].is_object() {
                return Err(BAD);
            }
            g["cfg"]["enable"] = json!(true);
        }
        Ok(())
    }
}
pub(super) async fn run(src: &mut Source, verb: &str, args: &[&str]) -> Result<Value> {
    match (verb, args) {
        ("audit", tail) => {
            let opts = Options::parse(tail, &["--backup", "--ignore", "--evidence"])?;
            let ignore = opts.file("--ignore")?;
            let report = if let Some(data) = opts.file("--backup")? {
                if opts.0.contains_key("--evidence") {
                    return Err(OPT);
                }
                analyze::offline_audit(&data["rules"])?
            } else {
                analyze::conflicts(src.service().await?, opts.0.contains_key("--evidence")).await?
            };
            analyze::reviewed(report, ignore.as_ref())
        }
        ("cases" | "test", [file, tail @ ..]) if !file.starts_with('-') => {
            let allowed: &[&str] = if verb == "test" {
                &["--before", "--cases", "--seed", "--assume-enabled"]
            } else {
                &["--seed", "--assume-enabled"]
            };
            let opts = Options::parse(tail, allowed)?;
            if opts.0.contains_key("--cases") && opts.0.contains_key("--seed") {
                return Err(OPT);
            }
            let mut graph = src.graph(file).await?;
            opts.enable(&mut graph)?;
            let suite = if let Some(s) = opts.file("--cases")? {
                s
            } else {
                simulation::generate_cases(
                    &graph,
                    &opts.file("--seed")?.unwrap_or_else(|| json!({})),
                )
                .map_err(|_| TRIAL)?
            };
            if verb == "cases" {
                return Ok(suite);
            }
            let old = match opts.0.get("--before") {
                Some(path) => Some(src.graph(path).await?),
                None => None,
            };
            let mut result =
                simulation::test_suite(&graph, old.as_ref(), &suite).map_err(|_| TRIAL)?;
            result["assumedEnabled"] = json!(opts.0.contains_key("--assume-enabled"));
            Ok(result)
        }
        ("replay", [file, path, tail @ ..]) => {
            let opts = Options::parse(tail, &["--before", "--seed", "--assume-enabled"])?;
            let recording = read(path)?;
            let seed = opts.file("--seed")?.unwrap_or_else(|| json!({}));
            let mut g = src.graph(file).await?;
            opts.enable(&mut g)?;
            let old = match opts.0.get("--before") {
                Some(s) => Some(src.graph(s).await?),
                None => None,
            };
            let mut result = replay(&g, old.as_ref(), &recording, &seed)?;
            result["assumedEnabled"] = json!(opts.0.contains_key("--assume-enabled"));
            Ok(result)
        }
        ("shadow", [before, after, tail @ ..]) => {
            let opts = Options::parse(
                tail,
                &[
                    "--seed",
                    "--minutes",
                    "--samples",
                    "--interval",
                    "--assume-enabled",
                ],
            )?;
            let old = src.graph(before).await?;
            let mut g = src.graph(after).await?;
            opts.enable(&mut g)?;
            let mut result = shadow(src.service().await?, &old, &g, &opts).await?;
            result["assumedEnabled"] = json!(opts.0.contains_key("--assume-enabled"));
            Ok(result)
        }
        _ => Err(OPT),
    }
}
fn replay(g: &Value, before: Option<&Value>, recording: &Value, seed: &Value) -> Result<Value> {
    let inputs = Interests::collect(g, before.unwrap_or(g))?;
    let filtered = inputs.filtered(recording)?;
    let mut input = simulation::replay_input(&filtered, seed).map_err(|_| TRIAL)?;
    let s = &input["scenario"];
    let mut result = match before {
        Some(old) => simulation::compare(old, g, s),
        None => simulation::simulate(g, s),
    }
    .map_err(|_| TRIAL)?;
    if input["recording"]["complete"] != true {
        result["complete"] = json!(false);
        if before.is_some() {
            result["equivalent"] = Value::Null;
            for half in ["before", "after"] {
                result[half]["assertions"]["passed"] = Value::Null
            }
        } else {
            result["assertions"]["passed"] = Value::Null
        }
    }
    result["recording"] = input["recording"].take();
    result["inputsOnly"] = json!(true);
    result["causalityProven"] = json!(false);
    Ok(result)
}

#[derive(Default)]
struct Interests {
    props: BTreeSet<(String, u64, u64)>,
    signals: BTreeSet<(String, u64, u64)>,
}
impl Interests {
    fn collect(a: &Value, b: &Value) -> Result<Self> {
        let mut out = Self::default();
        for n in [a, b]
            .into_iter()
            .flat_map(|g| g["nodes"].as_array().into_iter().flatten())
        {
            if !matches!(
                n["type"].as_str(),
                Some("deviceInput" | "deviceInputSetVar" | "deviceGet" | "deviceGetSetVar")
            ) {
                continue;
            }
            let p = &n["props"];
            let id = p["did"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(BAD)?
                .to_string();
            let service = p["siid"].as_u64().ok_or(BAD)?;
            if let Some(pid) = p["piid"].as_u64() {
                out.props.insert((id, service, pid));
            } else if let Some(eid) = p["eiid"].as_u64() {
                out.signals.insert((id, service, eid));
            } else {
                return Err(BAD);
            }
        }

        Ok(out)
    }
    // Filter first. A household journal can hold tens of thousands of
    // readings for devices outside the two graphs being compared.
    fn filtered(&self, data: &Value) -> Result<Value> {
        let mut result = json!({});
        for field in [
            "from",
            "to",
            "gaps",
            "complete",
            "truncated",
            "retentionLimited",
        ] {
            if let Some(value) = data.get(field) {
                result[field] = value.clone()
            }
        }
        let mut rows = vec![];
        let mut unknown = false;
        for key in ["readings", "events"] {
            let Some(stream) = data.get(key) else {
                continue;
            };
            for e in stream.as_array().ok_or(TRIAL)? {
                let Some(did) = e["did"].as_str() else {
                    unknown = true;
                    continue;
                };
                let related = if e["online"].is_boolean() {
                    did == "*"
                        || self
                            .props
                            .iter()
                            .chain(self.signals.iter())
                            .any(|(d, _, _)| d == did)
                } else if let Some(siid) = e["siid"].as_u64() {
                    if let Some(pid) = e["piid"].as_u64() {
                        self.props.contains(&(did.to_owned(), siid, pid))
                    } else if let Some(eid) = e["eiid"].as_u64() {
                        self.signals.contains(&(did.to_owned(), siid, eid))
                    } else {
                        unknown = true;
                        false
                    }
                } else {
                    unknown = true;
                    false
                };
                if related {
                    let timestamp = ["observedAt", "at", "readAt"]
                        .iter()
                        .find_map(|k| e[*k].as_u64())
                        .ok_or(TRIAL)?;
                    rows.push((timestamp, e));
                }
            }
        }
        rows.sort_by_key(|(t, _)| *t);
        if rows.len() > 4096 {
            result["truncated"] = json!(true);
            rows.truncate(4096);
            result["to"] = json!(
                rows.last()
                    .unwrap()
                    .0
                    .min(data["to"].as_u64().ok_or(TRIAL)?)
            );
        }
        if unknown {
            result["complete"] = json!(false)
        }
        result["events"] = json!(rows.iter().map(|(_, e)| e).collect::<Vec<_>>());
        Ok(result)
    }
    async fn record(&self, c: &dyn Tools, minutes: usize) -> Result<Value> {
        let mut readings = vec![];
        let mut events = vec![];
        let mut end = None;
        let mut truncated = false;
        let mut gaps = 0;
        let mut histories = vec![];
        for (did, s, p) in &self.props {
            let data = c
                .call(
                    "mijia_get_history",
                    json!({"did":did,"siid":s,"piid":p,"minutes":minutes,"limit":500}),
                )
                .await?;
            if data["did"] != *did {
                return Err(BAD);
            }
            let finish = data["to"].as_u64().ok_or(BAD)?;
            end = Some(end.map_or(finish, |n: u64| n.min(finish)));
            histories.push(data);
        }
        if !self.signals.is_empty() {
            let mut cursor = String::new();
            for n in 0..4 {
                let mut args = json!({"section":"events"});
                if n > 0 {
                    args["cursor"] = json!(cursor)
                }
                let reply = c.call("mijia_status", args).await?;
                let page = &reply["local"];
                let rows = page["items"].as_array().ok_or(BAD)?;
                if page["gap"] == true {
                    gaps += 1
                }
                for e in rows {
                    let Some((d, s, p)) = e["did"]
                        .as_str()
                        .zip(e["siid"].as_u64())
                        .zip(e["eiid"].as_u64())
                        .map(|((d, s), p)| (d, s, p))
                    else {
                        gaps += 1;
                        continue;
                    };
                    if self.signals.contains(&(d.to_string(), s, p)) {
                        events.push(e.clone())
                    }
                }
                if rows.len() < 512 {
                    break;
                }
                if n == 3 {
                    truncated = true
                }
                cursor = page["cursor"].as_str().ok_or(BAD)?.into();
            }
            // A discrete event ring has no guaranteed start time or proof
            // all signal arguments survived the device driver.
        }
        let to = if let Some(to) = end {
            to
        } else {
            let health = c.call("mijia_status", json!({"section":"health"})).await?;
            health["local"]["at"].as_u64().ok_or(BAD)?
        };
        let from = to.saturating_sub(minutes as u64 * 60_000);
        let in_window = |v: &Value| {
            ["observedAt", "readAt"]
                .iter()
                .find_map(|k| v[*k].as_u64())
                .is_some_and(|t| (from..=to).contains(&t))
        };
        events.retain(in_window);
        for data in histories {
            if data["truncated"] == true || data["retentionLimited"] == true {
                truncated = true
            }
            let samples = data["readings"].as_array().ok_or(BAD)?;
            if samples.is_empty() {
                gaps += 1
            }
            for v in samples {
                let (Some(did), Some(s), Some(p)) =
                    (v["did"].as_str(), v["siid"].as_u64(), v["piid"].as_u64())
                else {
                    return Err(BAD);
                };
                if !self.props.contains(&(did.into(), s, p)) {
                    return Err(BAD);
                }
                if in_window(v) {
                    readings.push(v.clone())
                }
            }
        }
        Ok(
            json!({"from":from,"to":to,"readings":readings,"events":events,"truncated":truncated,"gaps":gaps}),
        )
    }
}

async fn shadow(c: &dyn Tools, old: &Value, g: &Value, opts: &Options<'_>) -> Result<Value> {
    let samples = opts.num("--samples", 1, 1, 1440)?;
    let period = opts.num("--interval", 60, 10, 3600)?;
    let minutes = opts.num("--minutes", 60, 1, 10080)?;
    let seed = opts.file("--seed")?.unwrap_or_else(|| json!({}));
    let inputs = Interests::collect(old, g)?;
    if inputs.props.len() > 32 || inputs.signals.len() > 128 {
        return Err(Error::Invalid(
            "shadow trial exceeds 32 inputs or 128 event bindings",
        ));
    }
    let identity = analyze::verified_hub(c).await?;
    let mut rows = vec![];
    let mut last = Value::Null;
    for i in 0..samples {
        if i > 0 {
            tokio::time::sleep(Duration::from_secs(period as u64)).await;
            if analyze::verified_hub(c).await? != identity {
                return Err(Error::Replaced);
            }
        }
        let raw = inputs.record(c, minutes).await?;
        if analyze::verified_hub(c).await? != identity {
            return Err(Error::Replaced);
        }
        last = replay(g, Some(old), &raw, &seed)?;
        rows.push(json!({"from":raw["from"],"to":raw["to"],"events":last["recording"]["events"],"complete":last["complete"],
            "changed":last["changed"],"added":last["added"].as_array().map(Vec::len),"removed":last["removed"].as_array().map(Vec::len)}));
    }
    Ok(
        json!({"shadow":true,"execute":false,"readOnly":true,"windows":rows,"last":last,"graphsFrozen":true,
        "windowMinutes":minutes,"intervalSeconds":period,"signalCoverageUnknown":!inputs.signals.is_empty(),
        "scope":"Rolling observations may overlap. Repeated predictions do not represent separate real commands."}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mijia_service::ports::Operation;
    struct Peer(bool);
    impl Tools for Peer {
        fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
            Box::pin(async move {
                let ts = 1704124800000u64;
                Ok(match name {
                    "mijia_status" if args["verify"] == true => {
                        json!({"hubKey":"a".repeat(64),"connected":true,"responsive":true})
                    }
                    "mijia_status" if args["section"] == "events" => json!({"local":{"items":[
                        {"did":"motion","siid":2,"eiid":1,"observedAt":ts-5000,"source":"hub_signal"},
                        {"did":"other","siid":2,"eiid":1,"observedAt":ts-1000,"source":"hub_signal"}
                    ],"gap":false}}),
                    "mijia_get_history" => {
                        assert_eq!(args["did"], "lamp");
                        json!({"did":"lamp","to":ts,"readings":[
                            {"did":"lamp","siid":2,"piid":1,"value":false,"source":"hub","readAt":ts-5500}
                        ],"truncated":self.0})
                    }
                    _ => panic!("trial called unexpected service {name}"),
                })
            })
        }
    }
    fn rule(value: bool) -> Value {
        json!({"id":"test","nodes":[
            {"id":"s","type":"deviceInput","props":{"did":"motion","siid":2,"eiid":1},"outputs":{"output":["check.input"]}},
            {"id":"check","type":"deviceGet","props":{"did":"lamp","siid":2,"piid":1,"operator":"=","v1":false},"outputs":{"output":["light.trigger"]}},
            {"id":"light","type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"value":value}}
        ]})
    }
    #[tokio::test]
    async fn shadow_reads_verified_history_and_filters_unrelated_signals() {
        let opts = Options::default();
        let before = rule(true);
        let after = rule(false);
        let r = shadow(&Peer(false), &before, &after, &opts).await.unwrap();
        assert_eq!(r["execute"], false);
        assert_eq!(r["last"]["changed"], true);
        assert_eq!(r["last"]["recording"]["events"], 2);
        assert_eq!(r["last"]["before"]["actions"][0]["value"], true);
        assert_eq!(r["last"]["after"]["actions"][0]["value"], false);
        let partial = shadow(&Peer(true), &before, &after, &opts).await.unwrap();
        assert_eq!(partial["last"]["equivalent"], Value::Null);
        assert_eq!(partial["last"]["complete"], false);
    }
    #[tokio::test]
    async fn imported_suite_stays_offline_and_never_enables_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rule.json");
        let out = dir.path().join("cases.json");
        let mut graph = rule(true);
        graph["cfg"] = json!({"enable":false});
        std::fs::write(&path, graph.to_string()).unwrap();
        let mut src = Source::default();
        let name = path.to_str().unwrap();
        let suite = src.call(&["rules", "cases", name]).await.unwrap();
        std::fs::write(&out, suite.to_string()).unwrap();
        let file = out.to_str().unwrap();
        let result = src
            .call(&["rules", "test", name, "--cases", file, "--assume-enabled"])
            .await
            .unwrap();
        assert!(result["cases"].as_array().unwrap().len() >= 3);
        assert_eq!(result["execute"], false);
        assert_eq!(result["assumedEnabled"], true);
        assert!(src.0.is_none());
        assert_eq!(read(name).unwrap()["cfg"]["enable"], false);
        assert!(
            src.call(&["rules", "test", name, "--execute"])
                .await
                .is_err()
        );
    }
    #[test]
    fn options_are_bounded_and_duplicates_rejected() {
        assert!(Options::parse(&["--seed", "a", "--seed", "b"], &["--seed"]).is_err());
        assert!(
            Options::parse(&["--samples", "0"], &["--samples"])
                .unwrap()
                .num("--samples", 1, 1, 1440)
                .is_err()
        );
        assert!(Options::parse(&["--execute"], &[]).is_err());
    }
}
