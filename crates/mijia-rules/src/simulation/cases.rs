//! Deterministic source probes. Generated trials exercise graph logic. Users
//! supply their expected behavior explicitly in the scenario assertions.
use super::*;

const MAX_CASES: usize = 64;
const MAX_BYTES: usize = 4 << 20;

fn boundary(p: &Value) -> Vec<Value> {
    let mut choices = vec![];
    for x in [&p["v1"], &p["v2"]] {
        if let Some(v) = x.as_bool() {
            choices.extend([json!(!v), json!(v)])
        }
        if let Some(v) = x.as_f64() {
            let delta = if p["dtype"] == "float" { 0.1 } else { 1. };
            choices.extend(
                [json!(v - delta), x.clone(), json!(v + delta)]
                    .into_iter()
                    .filter(scalar),
            )
        }
        if x.is_string() {
            choices.push(x.clone());
            choices.push(json!(""))
        }
        if let Some(a) = x.as_array() {
            choices.extend(a.iter().filter(|x| scalar(x)).take(3).cloned())
        }
    }
    choices.dedup_by(|a, b| same_value(a, b));
    choices
}
fn source(n: &Value) -> Option<Value> {
    let p = &n["props"];
    let mut row = match n["type"].as_str()? {
        "deviceInput" | "deviceInputSetVar" if address(p, "eiid").is_some() => {
            let mut args = vec![];
            for a in p["arguments"].as_array().into_iter().flatten() {
                let v = boundary(a)
                    .into_iter()
                    .find(|x| predicate(a, x) == Some(true))?;
                args.push(json!({"piid":a["piid"],"value":v}));
            }
            json!({"did":p["did"],"siid":p["siid"],"eiid":p["eiid"],"arguments":args})
        }
        "deviceInput" | "varChange" => {
            let v = boundary(p)
                .into_iter()
                .find(|x| predicate(p, x) == Some(true))?;
            assignment(n, v)?
        }
        _ => return None,
    };
    row["at"] = json!(0);
    Some(row)
}
fn assignment(n: &Value, v: Value) -> Option<Value> {
    let p = &n["props"];
    if matches!(n["type"].as_str(), Some("deviceInput" | "deviceGet"))
        && address(p, "piid").is_some()
    {
        Some(json!({"did":p["did"],"siid":p["siid"],"piid":p["piid"],"value":v}))
    } else if matches!(n["type"].as_str(), Some("varChange" | "varGet")) && id(p).is_some() {
        Some(json!({"scope":p["scope"],"id":p["id"],"value":v}))
    } else {
        None
    }
}

fn at(v: &Value, t: u64) -> Value {
    let mut x = v.clone();
    x["at"] = json!(t);
    x
}

#[derive(Default)]
struct Suite {
    cases: Vec<Value>,
    bytes: usize,
    truncated: bool,
}
impl Suite {
    fn append(&mut self, name: &str, node: &Value, s: &Value) -> bool {
        if self.cases.len() >= MAX_CASES || self.truncated {
            self.truncated = true;
            return false;
        }
        let row = json!({"case":name,"node":node["id"],"scenario":s});
        self.bytes += row.to_string().len();
        if self.bytes > MAX_BYTES {
            self.truncated = true;
            return false;
        }
        if !self.cases.iter().any(|r| r["scenario"] == *s) {
            self.cases.push(row);
        } else {
            self.bytes -= row.to_string().len();
        }
        true
    }
}

/// Generate clock, connectivity, timer and threshold probes from actual graph
/// inputs. No device, state or external clock participates.
pub fn generate_cases(graph: &Value, seed: &Value) -> Result<Value> {
    let g = graph.get("graph").unwrap_or(graph);
    let raw = g["nodes"].as_array().ok_or("expected graph")?;
    Engine::new(g, seed)?;
    let mut suite = Suite::default();
    let mut base = seed.clone();
    let mut span = 0;
    for n in raw {
        if let Some(d) = unsigned(&n["props"]["timeout"]) {
            span = u64::saturating_add(span, d);
        }
    }
    if base.get("untilMs").is_none() {
        base["untilMs"] = json!(
            span.saturating_mul(2)
                .saturating_add(60000)
                .clamp(600000, clock::DAY * 31)
        )
    }
    let until = unsigned(&base["untilMs"]).ok_or("invalid time")?;
    suite.append("baseline", &Value::Null, &base);
    base.as_object_mut().unwrap().shift_remove("expect");
    base["events"] = json!([]);
    let sources = raw
        .iter()
        .filter_map(|n| source(n).map(|e| (n, e)))
        .take(MAX_CASES + 1)
        .collect::<Vec<_>>();
    let primary = sources.first().map(|(_, x)| x.clone());
    for (label, start) in [("morning", "08:00"), ("night", "23:59:59")] {
        let mut trial = base.clone();
        trial["start"] = json!(start);
        trial["events"] = json!(primary.iter().collect::<Vec<_>>());
        if !suite.append(label, &Value::Null, &trial) {
            break;
        }
    }
    let mut lost = base.clone();
    let mut events = vec![json!({"at":0,"did":"*","online":false})];
    if let Some(ref e) = primary {
        events.push(at(e, until.min(5)))
    }
    if until >= 2000 {
        events.push(json!({"at":1000,"did":"*","online":true}));
        if let Some(ref e) = primary {
            events.push(at(e, 2000))
        }
    }
    lost["events"] = json!(events);
    suite.append("outage_and_reconnect", &Value::Null, &lost);
    for (n, e) in &sources {
        let mut s = base.clone();
        s["events"] = json!([e]);
        if !suite.append("trigger", n, &s) {
            break;
        }
        if e["eiid"].is_number() && until > 0 {
            s["events"] = json!([e, at(e, until.min(500))]);
            if !suite.append("repeat", n, &s) {
                break;
            }
        }
    }
    if let Some(ref first) = primary {
        let mut all = base.clone();
        all["events"] = json!(sources.iter().take(8).map(|(_, v)| v).collect::<Vec<_>>());
        suite.append("simultaneous", &Value::Null, &all);
        for n in raw {
            if suite.truncated {
                break;
            }
            let p = &n["props"];
            let mut s = base.clone();
            if let Some(delay) = unsigned(&p["timeout"]).filter(|_| first["eiid"].is_number()) {
                for ms in [delay.saturating_sub(1), delay, delay.saturating_add(1)] {
                    if ms > until {
                        continue;
                    }
                    s["events"] = json!([first, at(first, ms)]);
                    if !suite.append("timer_boundary", n, &s) {
                        break;
                    }
                }
            }
            if n["type"] == "timeRange" {
                for field in ["start", "end"] {
                    if let Some(t) = clock::instant(&p[field]) {
                        for sec in [(t / 1000 + 86399) % 86400, t / 1000] {
                            s["start"] = json!(format!(
                                "{:02}:{:02}:{:02}",
                                sec / 3600,
                                sec / 60 % 60,
                                sec % 60
                            ));
                            s["events"] = json!([first]);
                            if !suite.append("clock_boundary", n, &s) {
                                break;
                            }
                        }
                    }
                }
            }
            if n["type"] == "deviceOutput"
                && address(p, "piid").is_some()
                && p["value"].is_boolean()
                && until >= 1000
            {
                s["events"] = json!([first,{"at":500,"did":p["did"],"siid":p["siid"],"piid":p["piid"],"value":p["value"]!=true},at(first,1000)]);
                suite.append("manual_change", n, &s);
            }
        }
    }
    for n in raw {
        if suite.truncated {
            break;
        }
        for x in boundary(&n["props"]) {
            let Some(mut report) = assignment(n, x) else {
                continue;
            };
            let mut s = base.clone();
            report["at"] = json!(0);
            let mut events = vec![report];
            if let Some(ref first) = primary
                && matches!(n["type"].as_str(), Some("deviceGet" | "varGet"))
            {
                events.push(at(first, 1.min(until)));
            }
            s["events"] = json!(events);
            if !suite.append("threshold", n, &s) {
                break;
            }
        }
    }
    Ok(
        json!({"format":"mijia-cases-v1","execute":false,"synthetic":true,"count":suite.cases.len(),"truncated":suite.truncated,"cases":suite.cases}),
    )
}

/// Run a bounded suite. Return compact summaries and the union of covered
/// branches. Missing input, disabled graphs and pending timers never pass.
pub fn test_suite(graph: &Value, before: Option<&Value>, suite: &Value) -> Result<Value> {
    let cases = suite["cases"]
        .as_array()
        .filter(|x| !x.is_empty() && x.len() <= MAX_CASES)
        .ok_or("expected 1..64 cases")?;
    bounded(suite, MAX_BYTES + 65536)?;
    let mut covered = BTreeSet::new();
    let mut all = BTreeSet::new();
    let mut rows = vec![];
    let mut summary = BTreeMap::<&str, usize>::new();
    for (i, c) in cases.iter().enumerate() {
        let s = &c["scenario"];
        let result = if let Some(old) = before {
            compare(old, graph, s)?
        } else {
            simulate(graph, s)?
        };
        let r = if before.is_some() {
            &result["after"]
        } else {
            &result
        };
        let status = if r["disabled"] == true {
            "disabled"
        } else if result["complete"] != true || r["windowSufficient"] != true {
            "inconclusive"
        } else if let Some(ok) = r["assertions"]["passed"].as_bool() {
            if ok { "passed" } else { "failed" }
        } else {
            "exploratory"
        };
        *summary.entry(status).or_default() += 1;
        for key in ["covered", "uncovered"] {
            for pair in r["coverage"][key].as_array().into_iter().flatten() {
                let item = (
                    pair[0].as_str().unwrap().to_string(),
                    pair[1].as_str().unwrap().to_string(),
                );
                if key == "covered" {
                    covered.insert(item.clone());
                }
                all.insert(item);
            }
        }
        rows.push(json!({"index":i,"case":c["case"],"source":c["node"],"status":status,"actionCount":r["actionCount"],
         "pending":r["pendingAfterWindow"],"warnings":r["warnings"].as_array().unwrap().iter().take(16).collect::<Vec<_>>(),
         "failedAssertions":r["assertions"]["results"].as_array().unwrap().iter().filter(|a|a["matched"]==false).map(|a|&a["index"]).collect::<Vec<_>>(),
         "changed":result["changed"],"equivalent":result["equivalent"],"added":result["added"].as_array().map(Vec::len),"removed":result["removed"].as_array().map(Vec::len)}));
    }
    let ok = summary.get("passed") == Some(&cases.len()) && suite["truncated"] != true;
    Ok(
        json!({"execute":false,"passed":ok,"summary":summary,"cases":rows,"truncated":suite["truncated"]==true,
        "coverage":{"branches":all.len(),"covered":covered.len(),"uncovered":all.difference(&covered).collect::<Vec<_>>()}}),
    )
}
