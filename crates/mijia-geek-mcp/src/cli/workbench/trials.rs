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
    pub(super) fn file(&self, key: &str) -> Result<Option<Value>> {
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
    pub(super) fn enable(&self, g: &mut Value) -> Result<()> {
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
pub(super) fn replay(
    g: &Value,
    before: Option<&Value>,
    recording: &Value,
    seed: &Value,
) -> Result<Value> {
    let inputs = Interests::collect(g, before.unwrap_or(g))?;
    let filtered = inputs.filtered(recording)?;
    let mut result = simulation::replay_recording(g, before, &filtered, seed).map_err(|_| TRIAL)?;
    for key in [
        "archiveUnavailable",
        "historyIncomplete",
        "missingProperties",
        "ignoredGaps",
        "retentionLimited",
        "journalEventsLimited",
    ] {
        if let Some(v) = filtered.get(key) {
            result["recording"][key] = v.clone();
        }
    }
    result["intentSummary"] = intent_summary(&result);
    Ok(result)
}

#[derive(Default)]
pub(super) struct Interests {
    pub(super) props: BTreeSet<(String, u64, u64)>,
    pub(super) signals: BTreeSet<(String, u64, u64)>,
}
impl Interests {
    pub(super) fn collect(a: &Value, b: &Value) -> Result<Self> {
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
        let mut result = json!({"from":data["from"],"to":data["to"]});
        for field in [
            "complete",
            "signalCoverageUnknown",
            "archiveUnavailable",
            "historyIncomplete",
        ] {
            if data[field].is_boolean() {
                result[field] = data[field].clone()
            }
        }
        // A lost graph log does not remove measured device inputs. Preserve
        // unknown gaps from older journals and never infer completeness from
        // a partial gap list or unrecognized source.
        let gaps = data
            .get("gaps")
            .map_or(Some(0), Value::as_u64)
            .ok_or(TRIAL)?;
        let details = data.get("gapDetails").map_or(Ok(&[][..]), |v| {
            v.as_array().map(Vec::as_slice).ok_or(TRIAL)
        })?;
        let ignored = details
            .iter()
            .filter(|r| match r["source"].as_str() {
                Some("logs") => true,
                Some("signals") => self.signals.is_empty(),
                _ => false,
            })
            .count() as u64;
        result["gaps"] = json!(gaps.max(details.len() as u64) - ignored);
        result["ignoredGaps"] = json!(ignored);
        let limited = if let (Some(sample), Some(event)) = (
            data["sampleRetentionLimited"].as_bool(),
            data["eventRetentionLimited"].as_bool(),
        ) {
            result["journalEventsLimited"] = json!(event);
            sample && !self.props.is_empty()
                || event && !self.signals.is_empty()
                || (!sample && !event && data["retentionLimited"] == true)
        } else {
            data["retentionLimited"] == true
        };
        result["retentionLimited"] = json!(limited);
        result["truncated"] = if let (Some(sample), Some(event)) = (
            data["samplesTruncated"].as_bool(),
            data["eventsTruncated"].as_bool(),
        ) {
            json!(
                sample && !self.props.is_empty()
                    || event && !self.signals.is_empty()
                    || (!sample && !event && data["truncated"] == true)
            )
        } else {
            json!(data["truncated"] == true)
        };
        let mut rows = vec![];
        let mut missing = self.props.clone();
        let mut unknown = data["archiveUnavailable"] == true || data["historyIncomplete"] == true;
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
                        let key = (did.to_owned(), siid, pid);
                        missing.remove(&key);
                        self.props.contains(&key)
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
        if unknown || !missing.is_empty() {
            result["complete"] = json!(false)
        }
        result["missingProperties"] = json!(missing.len());
        // The pure replay engine performs one stable timestamp sort.
        if rows.len() > 100_000 {
            return Err(Error::Invalid(
                "narrow the journal to at most 100000 matching inputs",
            ));
        }
        result["events"] = Value::Array(rows.into_iter().map(|(_, e)| e.clone()).collect());
        Ok(result)
    }
    async fn record(&self, c: &dyn Tools, minutes: usize) -> Result<Value> {
        let mut readings = vec![];
        let mut events = vec![];
        let mut end = None;
        let mut truncated = false;
        let mut gaps = 0;
        let mut histories = vec![];
        let mut archive_unavailable = false;
        let mut history_incomplete = false;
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
            archive_unavailable |= data["archiveUnavailable"] == true;
            history_incomplete |= data["complete"] != true;
            let finish = data["to"].as_u64().ok_or(BAD)?;
            end = Some(end.map_or(finish, |n: u64| n.min(finish)));
            histories.push((did, s, p, data));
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
            ["observedAt", "readAt", "at"]
                .iter()
                .find_map(|k| v[*k].as_u64())
                .is_some_and(|t| (from..=to).contains(&t))
        };
        events.retain(in_window);
        for (device, service, property, data) in histories {
            if data["truncated"] == true || data["retentionLimited"] == true {
                truncated = true
            }
            let samples = data["readings"].as_array().ok_or(BAD)?;
            if !samples.iter().any(in_window) {
                gaps += 1
            }
            for v in samples {
                let (Some(did), Some(s), Some(p)) =
                    (v["did"].as_str(), v["siid"].as_u64(), v["piid"].as_u64())
                else {
                    return Err(BAD);
                };
                if did != device || s != *service || p != *property {
                    return Err(BAD);
                }
                if in_window(v) {
                    readings.push(v.clone())
                }
            }
        }
        Ok(
            json!({"from":from,"to":to,"readings":readings,"events":events,"truncated":truncated,"gaps":gaps,"historyIncomplete":history_incomplete,"archiveUnavailable":archive_unavailable,"signalCoverageUnknown":!self.signals.is_empty()}),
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
            "intentTotals":last["intentSummary"]["totals"],"changed":last["changed"],"added":last["added"].as_array().map(Vec::len),"removed":last["removed"].as_array().map(Vec::len)}));
    }
    Ok(
        json!({"shadow":true,"execute":false,"readOnly":true,"windows":rows,"last":last,"graphsFrozen":true,
        "windowMinutes":minutes,"intervalSeconds":period,"signalCoverageUnknown":!inputs.signals.is_empty(),
        "scope":"Rolling observations may overlap. Repeated predictions do not represent separate real commands."}),
    )
}

// Scope all summaries to simulated writes. A boolean could also be a mute
// flag, and neither an intent nor its timing can establish a physical result.
#[derive(Default)]
struct IntentCounts {
    n: usize,
    on: usize,
    off: usize,
    repeats: usize,
    rapid: usize,
    changes: usize,
}
fn payload(row: &Value) -> &Value {
    row.get("value").unwrap_or(&row["ins"])
}
fn time_ms(row: &Value) -> i64 {
    // Intents originate only from the internal simulator's bounded clock.
    row["at"].as_i64().unwrap_or_default()
}
impl IntentCounts {
    fn add(&mut self, rows: &[&Value]) {
        self.n += rows.len();
        for r in rows {
            match r["value"].as_bool() {
                Some(true) => self.on += 1,
                Some(false) => self.off += 1,
                None => {}
            }
        }
        for pair in rows.windows(2) {
            if mijia_rules::same_value(payload(pair[0]), payload(pair[1])) {
                self.repeats += 1;
                self.rapid +=
                    usize::from((0..=30_000).contains(&(time_ms(pair[1]) - time_ms(pair[0]))));
            } else {
                self.changes += 1
            }
        }
    }
    fn json(&self) -> Value {
        json!({"intents":self.n,"on":self.on,"off":self.off,"repeated":self.repeats,"repeatedWithin30s":self.rapid,"valueTransitions":self.changes})
    }
}
#[derive(Default)]
struct Timing {
    earlier: usize,
    later: usize,
    earlier_off: usize,
    later_off: usize,
    changed_values: usize,
    extra: usize,
    missing: usize,
    unpaired: usize,
    max_advance: i64,
    max_delay: i64,
}

impl Timing {
    fn json(&self) -> Value {
        json!({"earlier":self.earlier,"later":self.later,"earlierOff":self.earlier_off,"laterOff":self.later_off,
        "changedValues":self.changed_values,"extraIntents":self.extra,"fewerIntents":self.missing,"unpairedTargets":self.unpaired,
        "maxAdvanceMs":self.max_advance,"maxDelayMs":self.max_delay})
    }
    fn add(&mut self, a: &[&Value], b: &[&Value], mut examples: Option<&mut Vec<Value>>) {
        // An extra command could have been inserted anywhere. In that case
        // do not shift the remaining sequence and report spurious advances.
        if a.len() != b.len() {
            self.unpaired += 1;
            self.extra += b.len().saturating_sub(a.len());
            self.missing += a.len().saturating_sub(b.len());
            return;
        }
        for (i, (&old, &new)) in a.iter().zip(b).enumerate() {
            let delta = time_ms(new) - time_ms(old);
            let different = !mijia_rules::same_value(payload(old), payload(new));
            let kind = if different {
                self.changed_values += 1;
                "changed_value"
            } else if delta < 0 {
                self.earlier += 1;
                self.max_advance = self.max_advance.max(-delta);
                if old["value"] == false {
                    self.earlier_off += 1;
                    "earlier_off"
                } else {
                    "earlier"
                }
            } else if delta > 0 {
                self.later += 1;
                self.max_delay = self.max_delay.max(delta);
                if old["value"] == false {
                    self.later_off += 1;
                    "later_off"
                } else {
                    "later"
                }
            } else {
                continue;
            };
            if let Some(examples) = examples.as_mut()
                && examples.len() < 8
            {
                examples.push(json!({"ordinal":i+1,"kind":kind,"beforeMs":time_ms(old),"afterMs":time_ms(new),"deltaMs":delta}));
            }
        }
    }
}
fn intent_summary(result: &Value) -> Value {
    let compared = result.get("after").is_some();
    let after = result.get("after").unwrap_or(result);
    let before = &result["before"];
    let mut by_port = BTreeMap::<(&str, u64, bool, u64), [Vec<&Value>; 2]>::new();
    for (i, run) in [before, after].into_iter().enumerate() {
        for r in run["actions"].as_array().into_iter().flatten() {
            let action = r["aiid"].is_number();
            let k = if action { "aiid" } else { "piid" };
            if let (Some(d), Some(s), Some(port)) =
                (r["did"].as_str(), r["siid"].as_u64(), r[k].as_u64())
            {
                by_port.entry((d, s, action, port)).or_default()[i].push(r);
            }
        }
    }
    let mut all_before = IntentCounts::default();
    let mut all_after = IntentCounts::default();
    let mut all_timing = Timing::default();
    let mut targets = vec![];
    for ((did, siid, action, port), [a, b]) in by_port {
        let mut x = IntentCounts::default();
        let mut y = IntentCounts::default();
        x.add(&a);
        y.add(&b);
        all_before.add(&a);
        all_after.add(&b);
        let mut item = json!({"did":did,"siid":siid,"after":y.json()});
        item[if action { "aiid" } else { "piid" }] = json!(port);
        if compared {
            let mut t = Timing::default();
            let mut examples = vec![];
            t.add(&a, &b, Some(&mut examples));
            all_timing.add(&a, &b, None);
            item["before"] = x.json();
            item["timing"] = t.json();
            item["examplesTruncated"] =
                json!(t.earlier + t.later + t.changed_values > examples.len());
            item["examples"] = Value::Array(examples);
        }
        targets.push(item)
    }
    let mut totals = json!({"after":all_after.json()});
    if compared {
        totals["before"] = all_before.json();
        totals["timing"] = all_timing.json()
    }
    let mut advice = vec![];
    if result["recording"]["complete"] != true
        || result["recording"]["signalCoverageUnknown"] == true
    {
        advice.push("核对采集缺口、截断和信号留存范围，补齐原始记录后再比较。")
    }
    if result["recording"]["historyIncomplete"] == true
        || result["recording"]["archiveUnavailable"] == true
    {
        advice.push("历史读取不完整，请检查 NAS 归档状态和每个属性的采集时间。")
    }
    if result["recording"]["missingProperties"]
        .as_u64()
        .is_some_and(|n| n > 0)
    {
        advice.push("部分输入属性在这段时间没有实测记录，延长采集后再核对。")
    }
    if result["windowSufficient"] == false {
        advice.push("观察结束时仍有计时器，延长时间窗口再核对。")
    }
    if [before, after]
        .iter()
        .any(|run| run["warnings"].as_array().is_some_and(|v| !v.is_empty()))
    {
        advice.push("查看 warnings 中的卡片，补齐传感器读数、事件参数或变量。")
    }
    if [before, after].iter().any(|run| run["disabled"] == true) {
        advice.push("存在停用规则，仅在确定需要时用 --assume-enabled 模拟候选图。")
    }
    if all_timing.earlier_off > 0 {
        advice.push("核对提前发送 false 的属性含义，并测试中途返回和手动操作。")
    }
    if all_after.rapid > 0 {
        advice.push("检查短时间重复的相同指令，核对触发来源及防重复条件。")
    }
    if all_timing.unpaired > 0 {
        advice.push("部分目标的指令数量不同，请核对新增及移除的意图，无法可靠配对时间。")
    }
    let mut gaps = vec![];
    for (label, run) in [("before", before), ("after", after)] {
        if let Some(uncovered) = run["coverage"]["uncovered"]
            .as_array()
            .filter(|v| !v.is_empty())
        {
            gaps.push(json!({"version":label,"uncovered":uncovered.len(),"examples":uncovered.iter().take(8).collect::<Vec<_>>()}));
        }
    }
    if !gaps.is_empty() {
        advice.push("用 rules cases 生成补充场景，再用 rules test 验证未覆盖的输出分支。")
    }
    json!({"kind":"simulated_intents","physicalEffectsVerified":false,"causalityProven":false,
        "inputComplete":result["complete"]==true&&result["windowSufficient"]==true,
        "scope":"仅统计模拟指令。开关计数代表布尔值 true 和 false，含义以属性为准。按相同目标的指令顺序配对，负时间差表示新版更早。",
        "totals":totals,"targets":targets,"uncoveredBranches":gaps,"suggestions":advice})
}

#[cfg(test)]
mod tests {
    use super::*;
    use mijia_service::ports::Operation;
    #[test]
    fn summaries_separate_ports_and_do_not_infer_missing_timings() {
        let row = |p: i32, at: i32, value: Value| json!({"did":"x","siid":2,"piid":p,"at":at,"value":value});
        let old = json!({"actions":[row(1,100,json!(false)),row(2,120,json!(true)),row(1,130,json!(false)),row(3,150,json!(0))]});
        let new = json!({"actions":[row(1,80,json!(false)),row(2,90,json!(true)),row(2,100,json!(true)),row(3,120,json!(0)),row(1,140,json!(false))],"coverage":{"uncovered":["miss"]}});
        let summary = intent_summary(&json!({"before":old,"after":new}));
        let timing = &summary["totals"]["timing"];
        assert_eq!(timing["earlierOff"], 1);
        assert_eq!(timing["laterOff"], 1);
        assert_eq!(timing["earlier"], 2);
        assert_eq!(timing["maxAdvanceMs"], 30);
        assert_eq!(timing["maxDelayMs"], 10);
        assert_eq!(timing["extraIntents"], 1);
        assert_eq!(timing["unpairedTargets"], 1);
        assert_eq!(summary["targets"][0]["examples"][0]["deltaMs"], -20);
        assert_eq!(summary["targets"][1]["examples"], json!([]));
        assert_eq!(summary["totals"]["after"]["off"], 2);
        assert_eq!(summary["totals"]["after"]["repeatedWithin30s"], 2);
        assert_eq!(summary["uncoveredBranches"][0]["uncovered"], 1);
        assert_eq!(summary["physicalEffectsVerified"], false);
        let solo = intent_summary(&new);
        assert!(solo["totals"].get("timing").is_none());
        assert!(solo["totals"].get("before").is_none());
    }
    #[test]
    fn gaps_only_invalidate_matching_channels_and_unknown_legacy_gaps_are_blocking() {
        let mut graph = rule(true);
        graph["nodes"][0]["props"] =
            json!({"did":"lamp","siid":2,"piid":1,"v1":true,"operator":"="});
        let t = 1_704_124_800_000u64;
        let mut raw = json!({"from":t,"to":t+1000,"gaps":2,"gapDetails":[{"source":"signals"},{"source":"logs"}],
            "sampleRetentionLimited":false,"eventRetentionLimited":true,"retentionLimited":true,
            "samplesTruncated":false,"eventsTruncated":true,"truncated":true,
            "readings":[{"did":"lamp","siid":2,"piid":1,"value":false,"observedAt":t}]});
        let run = |g: &Value, r: &Value| replay(g, Some(g), r, &json!({})).unwrap();
        let good = run(&graph, &raw);
        assert_eq!(good["equivalent"], true, "{good}");
        assert_eq!(good["recording"]["ignoredGaps"], 2);
        assert_eq!(run(&rule(true), &raw)["equivalent"], Value::Null);
        raw["gaps"] = json!(3);
        assert_eq!(run(&graph, &raw)["equivalent"], Value::Null);
        raw["gapDetails"][1] = json!({"source":"all"});
        raw["gaps"] = json!(2);
        assert_eq!(run(&graph, &raw)["equivalent"], Value::Null);
    }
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
        assert_eq!(
            r["last"]["intentSummary"]["totals"]["timing"]["changedValues"],
            1
        );
        assert_eq!(r["windows"][0]["intentTotals"]["after"]["off"], 1);
        assert!(r["last"]["equivalent"].is_null());
        assert_eq!(r["last"]["intentSummary"]["inputComplete"], false);
        assert_eq!(r["last"]["recording"]["events"], 2);
        assert_eq!(r["last"]["before"]["actions"][0]["value"], true);
        assert_eq!(r["last"]["after"]["actions"][0]["value"], false);
        let partial = shadow(&Peer(true), &before, &after, &opts).await.unwrap();
        assert_eq!(partial["last"]["equivalent"], Value::Null);
        assert_eq!(partial["last"]["complete"], false);
    }
    #[tokio::test]
    async fn property_history_missing_evidence_never_proves_equivalence() {
        let mut g = rule(true);
        g["nodes"][0]["props"] = json!({"did":"lamp","siid":2,"piid":1,"operator":"=","v1":true});
        let r = shadow(&Peer(false), &g, &g, &Options::default())
            .await
            .unwrap();
        assert_eq!(r["last"]["recording"]["historyIncomplete"], true);
        assert_eq!(r["last"]["recording"]["signalCoverageUnknown"], false);
        assert_eq!(r["last"]["equivalent"], Value::Null);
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
