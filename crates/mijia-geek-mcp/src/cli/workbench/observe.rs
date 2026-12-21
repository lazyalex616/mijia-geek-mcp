//! Durable, read-only A/B experiments over a locally authenticated journal.
//! One invocation of tick is one checkpoint, never a process left running.
mod store;
#[cfg(test)]
mod tests;
mod window;

use super::trials::{Interests, Options};
use super::*;
use std::collections::BTreeSet;
use store::Store;

const STORE: Error = Error::Storage("use an intact observation store in a private directory");
const HOUR: u64 = 3_600_000;
const MAX_PAIRS: usize = 16;
const LIMIT: Error = Error::Invalid("observation too large; use a shorter period or fewer pairs");

fn duration(raw: &str) -> Result<u64> {
    Ok(HOUR
        * match raw {
            "1h" => 1,
            "1d" => 24,
            "7d" => 24 * 7,
            "30d" => 24 * 30,
            _ => return Err(OPT),
        })
}
fn candidate(file: &Path) -> Result<Value> {
    let mut v = read(file.to_str().ok_or(BAD)?)?;
    if v.is_array() {
        v = json!({"nodes":v})
    }
    if !v.get("graph").unwrap_or(&v)["nodes"].is_array() {
        return Err(BAD);
    }
    Ok(v)
}
fn candidates(id: &str, path: &str) -> Result<Vec<(String, Value)>> {
    if id != "--batch" {
        return Ok(vec![(id.to_owned(), candidate(Path::new(path))?)]);
    }
    let spec = read(path)?;
    let root = Path::new(path).parent().ok_or(OPT)?;
    let mut out = vec![];
    let mut loaded = 0;
    for pair in spec["pairs"]
        .as_array()
        .filter(|v| (1..=MAX_PAIRS).contains(&v.len()))
        .ok_or(OPT)?
    {
        if pair.as_object().is_none_or(|m| m.len() != 2) {
            return Err(OPT);
        }
        let id = pair["id"].as_str().ok_or(OPT)?;
        let file = Path::new(pair["candidate"].as_str().ok_or(OPT)?);
        if file.components().any(|c| {
            !matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        }) {
            return Err(OPT);
        }
        let v = candidate(&root.join(file))?;
        loaded += v.to_string().len();
        if loaded > 8 << 20 {
            return Err(LIMIT);
        }
        out.push((id.to_string(), v))
    }
    Ok(out)
}
fn revision(g: &Value) -> Result<Value> {
    let rev = mijia_rules::revision::Revisions::of(g["nodes"].as_array().ok_or(BAD)?)?;
    Ok(json!({"hash":rev.hash,"layoutHash":rev.layout_hash,"enabled":g["cfg"]["enable"]!=false}))
}
async fn live(c: &dyn Tools, hub: &str, id: &str) -> Result<Value> {
    let mut v = c
        .call(
            "mijia_get_graph",
            json!({"id":id,"detail":"full","format":"json"}),
        )
        .await?;
    if v["hubKey"] != hub {
        return Err(Error::Replaced);
    }
    let g = v["graph"].take();
    let rev = revision(&g)?;
    if v["truncated"] == true
        || g["id"] != id
        || !g["cfg"]["enable"].is_boolean()
        || rev["hash"] != v["hash"]
        || rev["layoutHash"] != v["layoutHash"]
    {
        return Err(Error::Protocol(
            "incomplete or mismatched observation graph",
        ));
    }
    Ok(g)
}
fn interests(pairs: &[Value]) -> Result<Interests> {
    let mut all = Interests::default();
    for pair in pairs {
        let one = Interests::collect(&pair["before"], &pair["after"])?;
        all.props.extend(one.props);
        all.signals.extend(one.signals);
    }
    if all.props.len() > 128 || all.signals.len() > 256 {
        return Err(LIMIT);
    }
    Ok(all)
}
async fn create(
    c: &dyn Tools,
    store: &Store<'_>,
    requested: Vec<(String, Value)>,
    opts: &Options<'_>,
) -> Result<Value> {
    let span = duration(opts.0.get("--duration").ok_or(OPT)?)?;
    let seed = opts.file("--seed")?.unwrap_or_else(|| json!({}));
    let mut pins = vec![];
    let mut pairs = vec![];
    let mut seen = BTreeSet::new();
    let hub = analyze::verified_hub(c).await?;
    let from = window::now(c, &hub).await?;
    let end = from.checked_add(span).ok_or(BAD)?;
    let mut bytes = seed.to_string().len();
    for (id, mut raw) in requested {
        if id.len() > 128
            || id.starts_with('-')
            || id.parse::<mijia_rules::GraphId>().is_err()
            || !seen.insert(id.clone())
        {
            return Err(OPT);
        }
        if raw.get("hubKey").is_some_and(|k| *k != hub) {
            return Err(Error::Replaced);
        }
        let mut after = raw.get_mut("graph").map(Value::take).unwrap_or(raw);
        opts.enable(&mut after)?;
        let before = live(c, &hub, &id).await?;
        let base = revision(&before)?;
        let proposed = revision(&after)?;
        let pair = json!({"before":before,"after":after});
        bytes += pair.to_string().len();
        if bytes > 8 << 20 {
            return Err(LIMIT);
        }
        // Reject malformed graphs and invalid seeds before scheduling.
        let empty = json!({"from":from,"to":if seed.get("expect").is_some(){end}else{from}});
        simulation::replay_recording(&pair["after"], Some(&pair["before"]), &empty, &seed)
            .map_err(|_| BAD)?;
        pins.push(json!({"id":id,"before":base,"after":proposed}));
        pairs.push(pair);
    }
    let _ = interests(&pairs)?;
    if analyze::verified_hub(c).await? != hub {
        return Err(Error::Replaced);
    }
    let mut job = json!({"format":"mijia-observe-v1","job":store::new_id()?,"status":"running","from":from,"until":end,
        "ticks":0,"pins":pins,"assumedEnabled":opts.0.contains_key("--assume-enabled"),
        "changed":null,"complete":false,"through":null,
        "private":{"hub":hub,"pairs":pairs,"seed":seed,"record":{"from":from,"readings":[],"events":[],"gapDetails":[]}}});
    store.save(&mut job, true)?;
    Ok(summary(&job))
}
fn summary(v: &Value) -> Value {
    json!({"job":v["job"],"status":v["status"],"from":v["from"],"until":v["until"],"through":v["through"],
        "changed":v["changed"],"complete":v["complete"],"ticks":v["ticks"],"pairs":v["pins"].as_array().map(Vec::len),
        "assumedEnabled":v["assumedEnabled"],"readOnly":true,"execute":false})
}
fn result(v: &Value) -> Value {
    let mut report = summary(v);
    report["pins"] = v["pins"].clone();
    report["comparisons"] = v["comparisons"].clone();
    report["drift"] = v["drift"].clone();
    report["physicalEffectsVerified"] = json!(false);
    report["causalityProven"] = json!(false);
    report["scope"] = json!("按冻结规则和累计本地输入重算。只描述已观察场景，不代表实机动作。");
    report
}
fn finish(v: &mut Value, status: &str) {
    v["status"] = json!(status);
    if status != "completed" {
        v["complete"] = json!(false);
        v["changed"] = Value::Null;
        v["comparisons"] = Value::Null;
    }
    v.as_object_mut().unwrap().shift_remove("private");
}

fn compare_all(job: &mut Value) -> Result<()> {
    let mut comparisons = vec![];
    let mut complete = true;
    let mut changed = false;
    let mut size = 0;
    let private = &job["private"];
    let final_tick = job["through"] == job["until"];
    let mut seed = private["seed"].clone();
    if !final_tick {
        seed.as_object_mut().ok_or(STORE)?.shift_remove("expect");
    }
    for pair in private["pairs"].as_array().ok_or(STORE)? {
        let r = trials::replay(
            &pair["after"],
            Some(&pair["before"]),
            &private["record"],
            &seed,
        )?;
        let assertions = &r["after"]["assertions"];
        let row = json!({"id":pair["before"]["id"],"complete":r["complete"],"changed":r["changed"],"equivalent":if final_tick{&r["equivalent"]}else{&Value::Null},
            "windowSufficient":r["windowSufficient"],"intentSummary":r["intentSummary"],"recording":r["recording"],
            "variableChangeCount":r["variableChanges"].as_array().map(Vec::len),
            "provisional":!final_tick,
            "assertionsPassed":assertions["passed"],"firstDifferenceAt":first_difference(&r),
            "orderOnly":r["orderOnly"],"warnings":{"before":r["before"]["warnings"],"after":r["after"]["warnings"]}});
        complete &= r["complete"] == true;
        changed |= r["changed"] == true;
        size += row.to_string().len();
        if size > 4 << 20 {
            return Err(LIMIT);
        }
        comparisons.push(row);
    }
    job["changed"] = json!(changed);
    job["complete"] = json!(complete && job["through"] == job["until"]);
    job["comparisons"] = Value::Array(comparisons);
    Ok(())
}
fn first_difference(r: &Value) -> Option<u64> {
    let from = r["recording"]["from"].as_u64()?;
    ["added", "removed"]
        .iter()
        .flat_map(|k| r[*k].as_array().into_iter().flatten())
        .filter_map(|a| a["at"].as_u64())
        .min()
        .and_then(|t| from.checked_add(t))
}

async fn tick(c: &dyn Tools, job: &mut Value) -> Result<bool> {
    let hub = job["private"]["hub"].as_str().ok_or(STORE)?.to_owned();
    if analyze::verified_hub(c).await? != hub {
        return Err(Error::Replaced);
    }
    let end = job["until"].as_u64().ok_or(STORE)?;
    let wanted = interests(job["private"]["pairs"].as_array().ok_or(STORE)?)?;
    let update = window::extend(c, &hub, &wanted, end, &mut job["private"]["record"]).await?;
    if matches!(update, window::Progress::Wait) {
        return Ok(false);
    }
    let mut drift = vec![];
    for p in job["pins"].as_array().ok_or(STORE)? {
        let id = p["id"].as_str().ok_or(STORE)?;
        let actual = revision(&live(c, &hub, id).await?)?;
        if actual != p["before"] {
            drift.push(json!({"id":id,"observed":actual}))
        }
    }
    if analyze::verified_hub(c).await? != hub {
        return Err(Error::Replaced);
    }
    if !drift.is_empty() {
        job["drift"] = Value::Array(drift);
        finish(job, "drifted");
    } else if matches!(update, window::Progress::Capacity) {
        finish(job, "limit")
    } else {
        job["ticks"] = json!(
            job["ticks"]
                .as_u64()
                .ok_or(STORE)?
                .checked_add(1)
                .ok_or(STORE)?
        );
        job["through"] = job["private"]["record"]["to"].clone();
        match compare_all(job) {
            Err(Error::Invalid(_)) => finish(job, "limit"),
            Err(e) => return Err(e),
            Ok(()) if job["through"] == end => finish(job, "completed"),
            Ok(()) => {}
        }
    }
    Ok(true)
}
fn notice(job: &Value) -> Value {
    json!({"job":job["job"],"status":job["status"],"changed":job["changed"],"complete":job["complete"]})
}
pub(super) async fn run(src: &mut Source, args: &[&str]) -> Result<Value> {
    let [verb, dir, tail @ ..] = args else {
        return Err(OPT);
    };
    if dir.starts_with('-') || dir.is_empty() {
        return Err(OPT);
    }
    let store = Store::open(Path::new(dir))?;
    match (*verb, tail) {
        ("create", [id, file, options @ ..]) => {
            let options = Options::parse(options, &["--duration", "--assume-enabled", "--seed"])?;
            duration(options.0.get("--duration").ok_or(OPT)?)?;
            let requested = candidates(id, file)?;
            create(src.service().await?, &store, requested, &options).await
        }
        ("list", []) => {
            let rows = store
                .ids()?
                .iter()
                .map(|id| store.load(id).map(|v| summary(&v)))
                .collect::<Result<Vec<_>>>()?;
            Ok(json!({"jobs":rows,"execute":false}))
        }
        ("result", [id]) => Ok(result(&store.load(id)?)),
        ("stop", [id]) => {
            let mut job = store.load(id)?;
            if job["status"] == "running" {
                finish(&mut job, "stopped");
                store.save(&mut job, false)?;
            }
            Ok(summary(&job))
        }
        ("tick", [] | [_]) => {
            let ids = if let [id] = tail {
                vec![id.to_string()]
            } else {
                store.ids()?
            };
            let mut notices = vec![];
            let mut rows = vec![];
            let mut failed = vec![];
            for id in ids {
                let r: Result<()> = async {
                    let mut job = store.load(&id)?;
                    if job["status"] == "running" {
                        if tick(src.service().await?, &mut job).await? {
                            store.save(&mut job, false)?;
                            if job["status"] != "running" {
                                notices.push(notice(&job))
                            }
                        }
                    } else if tail.is_empty() {
                        return Ok(());
                    }
                    rows.push(summary(&job));
                    Ok(())
                }
                .await;
                if let Err(e) = r {
                    if !tail.is_empty() {
                        return Err(e);
                    }
                    let reason = match e {
                        Error::Replaced => "different_hub",
                        Error::Storage(_) => "checkpoint",
                        _ => "read_failed",
                    };
                    failed.push(json!({"job":id,"reason":reason,"checkpointAdvanced":false}));
                }
            }
            Ok(
                json!({"jobs":rows,"failed":failed,"ok":failed.is_empty(),"notices":notices,"execute":false,"readOnly":true}),
            )
        }
        _ => Err(OPT),
    }
}
