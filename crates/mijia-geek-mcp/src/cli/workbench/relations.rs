use super::*;
use diagram::Diagram;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Default)]
pub(super) struct Home {
    names: BTreeMap<String, String>,
    enabled: BTreeSet<String>,
    // rule, resource, direction, node
    pub edges: BTreeSet<(String, String, &'static str, String)>,
    hashes: BTreeMap<String, String>,
    ports: BTreeMap<String, String>,
}
pub(super) struct TraceOptions {
    minutes: usize,
    limit: usize,
    offset: usize,
    hops: usize,
}
impl TraceOptions {
    pub(super) fn parse(args: &[&str]) -> Result<Self> {
        let opts = trials::Options::parse(args, &["--minutes", "--limit", "--offset", "--hops"])?;
        Ok(Self {
            minutes: opts.num("--minutes", 60, 1, 10080)?,
            limit: opts.num("--limit", 16, 1, 64)?,
            offset: opts.num("--offset", 0, 0, 10000)?,
            hops: opts.num("--hops", 4, 0, 16)?,
        })
    }
}
impl Home {
    pub fn new(rules: &Value) -> Result<Self> {
        let mut h = Self::default();
        for (id, r) in rules.as_object().ok_or(BAD)? {
            if let Some(hash) = r["hash"].as_str() {
                h.hashes.insert(id.clone(), hash.to_owned());
            }
            h.names
                .insert(id.clone(), r["name"].as_str().unwrap_or(id).into());
            if r["graph"]["cfg"]["enable"] == true {
                h.enabled.insert(id.clone());
            }
            for n in r["graph"]["nodes"].as_array().ok_or(BAD)? {
                let node = n["id"].as_str().ok_or(BAD)?;
                let p = &n["props"];
                let kind = n["type"].as_str().unwrap_or("");
                let role = match kind {
                    "deviceOutput" | "varSetNumber" | "varSetString" => "write",
                    "deviceInput" | "varChange" | "deviceInputSetVar" => "trigger",
                    _ => "read",
                };
                if let Some(did) = p["did"].as_str() {
                    let resource = format!("device/{did}");
                    let port = format!(
                        "{}/{}/{}{}",
                        resource,
                        p["siid"],
                        if p["eiid"].is_number() {
                            "e"
                        } else if p["aiid"].is_number() {
                            "a"
                        } else {
                            "p"
                        },
                        p.get("eiid")
                            .or_else(|| p.get("aiid"))
                            .unwrap_or(&p["piid"])
                    );
                    h.ports.insert(format!("{id}\0{node}"), port);
                    h.edges.insert((id.clone(), resource, role, node.into()));
                }
                // A device output reads its variable operand. Event arguments
                // on input-to-variable cards each write a separate variable.
                let mut variable = |part: &Value, action: &'static str| {
                    if part["scope"] == "global"
                        && let Some(var) = part["id"].as_str()
                    {
                        h.edges
                            .insert((id.clone(), format!("global/{var}"), action, node.into()));
                    }
                };
                match kind {
                    "deviceInputSetVar" if p["eiid"].is_number() => {
                        for a in p["arguments"].as_array().into_iter().flatten() {
                            variable(a, "write");
                        }
                    }
                    "deviceGetSetVar" | "deviceInputSetVar" => variable(p, "write"),
                    "deviceOutput" if p["aiid"].is_number() => {
                        for a in p["ins"].as_array().into_iter().flatten() {
                            variable(a, "read");
                        }
                    }
                    "varSetNumber" | "varSetString" => {
                        variable(p, "write");
                        for e in p["elements"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|e| e["type"] == "var")
                        {
                            variable(e, "read");
                        }
                    }
                    "varChange" => variable(p, "trigger"),
                    "deviceOutput" | "varGet" => variable(p, "read"),
                    _ => {}
                }
            }
        }
        Ok(h)
    }
    pub fn diagram(&self) -> Result<Diagram> {
        let mut pic = Diagram {
            title: "全屋自动化 · 设备与变量关系".into(),
            cards: vec![],
            connections: vec![],
            unresolved: 0,
            skipped: 0,
        };
        let mut index = BTreeMap::new();
        for (row, (id, name)) in self.names.iter().enumerate() {
            index.insert(id.clone(), row);
            pic.cards.push((
                name.clone(),
                id.clone(),
                if self.enabled.contains(id) {
                    "#175989"
                } else {
                    "#8693a8"
                },
                540.,
                row as f64 * 121. + 42.,
            ));
        }
        let mut slots = [0, 0];
        let mut unique = BTreeSet::new();
        let mut resources = BTreeMap::new();
        for (id, key, role, _) in &self.edges {
            if !unique.insert((id, key, role)) {
                continue;
            }
            let side = usize::from(*role == "write");
            let target = *resources.entry((key, side)).or_insert_with(|| {
                let i = pic.cards.len();
                let (kind, name) = key.split_once('/').unwrap_or(("", key));
                pic.cards.push((
                    name.to_string(),
                    super::diagram_notes::name(kind).into(),
                    if kind == "global" {
                        "#b05a00"
                    } else {
                        "#16835b"
                    },
                    48. + 984. * side as f64,
                    42. + slots[side] as f64 * 121.,
                ));
                slots[side] += 1;
                i
            });
            let rule = index[id];
            let (src, dst) = if side == 1 {
                (rule, target)
            } else {
                (target, rule)
            };
            pic.connections
                .push((src, dst, super::diagram_notes::name(role).into(), false))
        }
        Ok(pic)
    }
    fn port<'a>(&'a self, id: &str, key: &'a str, node: &str) -> &'a str {
        if key.starts_with("global/") {
            return key;
        }
        self.ports
            .get(&format!("{id}\0{node}"))
            .map_or(key, String::as_str)
    }
    fn links(&self) -> BTreeSet<(&str, &str, &str, &str, &str)> {
        let mut edges = BTreeSet::new();
        let mut triggers: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
        for (id, key, role, node) in &self.edges {
            if *role == "trigger" && self.enabled.contains(id) {
                triggers
                    .entry(self.port(id, key, node))
                    .or_default()
                    .push((id, node))
            }
        }
        for (id, key, role, node) in &self.edges {
            if *role == "write" && self.enabled.contains(id) {
                let port = self.port(id, key, node);
                if let Some(dst) = triggers.get(port) {
                    for &(to, t) in dst {
                        edges.insert((id.as_str(), to, port, node.as_str(), t));
                    }
                }
            }
        }
        edges
    }
    fn expand(&self, ids: BTreeSet<String>, hops: usize) -> Vec<String> {
        let mut ordered = ids.iter().cloned().collect::<Vec<_>>();
        let links = self.links();
        let mut seen = ids;
        for _ in 0..hops {
            let mut next = BTreeSet::new();
            for &(a, b, _, _, _) in &links {
                if seen.contains(a) && !seen.contains(b) {
                    next.insert(b.to_owned());
                }
                if seen.contains(b) && !seen.contains(a) {
                    next.insert(a.to_owned());
                }
            }
            if next.is_empty() {
                break;
            }
            ordered.extend(next.iter().cloned());
            seen.extend(next);
        }
        ordered
    }
    pub fn focused(
        &self,
        key: Option<&str>,
        devices: &BTreeSet<String>,
        hops: usize,
    ) -> Result<BTreeSet<String>> {
        let mut ids = BTreeSet::new();
        if let Some(k) = key {
            if self.names.contains_key(k) {
                ids.insert(k.to_owned());
            } else {
                ids.extend(
                    self.names
                        .iter()
                        .filter(|(_, name)| name.as_str() == k)
                        .map(|(id, _)| id.clone()),
                );
                if ids.len() > 1 {
                    return Err(Error::Invalid("ambiguous rule name, supply ID"));
                }
                if ids.is_empty() {
                    let target = if k.starts_with("global/") {
                        k.to_string()
                    } else {
                        format!("device/{k}")
                    };
                    ids.extend(
                        self.edges
                            .iter()
                            .filter(|e| e.1 == target)
                            .map(|e| e.0.clone()),
                    );
                }
            }
        } else {
            ids.extend(
                self.edges
                    .iter()
                    .filter(|e| devices.contains(&e.1))
                    .map(|e| e.0.clone()),
            );
        }
        if ids.is_empty() {
            return Err(Error::Invalid("no related rules in this scope"));
        }
        Ok(self.expand(ids, hops).into_iter().collect())
    }
    pub async fn investigate(
        &self,
        c: &dyn Tools,
        key: &str,
        options: TraceOptions,
    ) -> Result<Value> {
        let TraceOptions {
            minutes,
            limit,
            offset,
            hops,
        } = options;
        let mut ids = BTreeSet::new();
        if self.names.contains_key(key) {
            ids.insert(key.to_owned());
        } else {
            ids.extend(
                self.names
                    .iter()
                    .filter(|(_, v)| v.as_str() == key)
                    .map(|(k, _)| k.clone()),
            );
            if ids.len() > 1 {
                return Err(Error::Invalid("ambiguous name, supply a rule ID"));
            }
        }
        if ids.is_empty() {
            let mut target = format!("device/{key}");
            if key.starts_with("global/") {
                target = key.into()
            } else if !self.edges.iter().any(|e| e.1 == target) {
                let d = c
                    .call(
                        "mijia_get_device",
                        json!({"dids":[key],"response_format":"json"}),
                    )
                    .await?;
                target = format!("device/{}", d["devices"][0]["did"].as_str().ok_or(BAD)?);
            }
            ids.extend(
                self.edges
                    .iter()
                    .filter(|e| e.1 == target)
                    .map(|e| e.0.clone()),
            );
        }
        if ids.is_empty() {
            return Err(Error::Invalid("no related active or disabled rules"));
        }
        let links = self.links();
        let ordered = self.expand(ids, hops);
        if offset >= ordered.len() {
            return Err(OPT);
        }
        let window = ordered.iter().skip(offset).take(limit).collect::<Vec<_>>();
        let next = (offset + window.len() < ordered.len()).then_some(offset + window.len());
        let ids = ordered.iter().cloned().collect::<BTreeSet<_>>();
        let mut events = vec![];
        let mut gaps = vec![];
        for &id in &window {
            let res = c
                .call(
                    "mijia_trace",
                    json!({"id":id,"minutes":minutes,"limit":100,"allowHa":false}),
                )
                .await;
            let Ok(t) = res else {
                gaps.push(id);
                continue;
            };
            if t["id"] != *id || self.hashes.get(id).is_some_and(|hash| t["hash"] != *hash) {
                gaps.push(id);
                continue;
            }
            let h = &t["history"];
            if h["available"] != true
                || h["truncated"] == true
                || h["skipped"].as_u64().unwrap_or(0) > 0
            {
                gaps.push(id)
            }
            for e in h["events"].as_array().into_iter().flatten() {
                let mut row = e.clone();
                row["rule"] = json!(id);
                row["hash"] = t["hash"].clone();
                events.push(row);
            }
        }
        events.sort_by_key(|e| e["at"].as_u64());
        let mut pairs = vec![];
        for (a, b, k, s, t) in links
            .into_iter()
            .filter(|(a, b, _, _, _)| ids.contains(*a) && ids.contains(*b))
            .take(512)
        {
            let mut last = None;
            let mut delay = None;
            for e in &events {
                if e["rule"] == a && e["nodeId"] == s && e["kind"] == "receipt" {
                    last = e["at"].as_u64()
                }
                if e["rule"] == b
                    && e["nodeId"] == t
                    && e["kind"] == "input"
                    && let Some(ms) = e["at"]
                        .as_u64()
                        .zip(last)
                        .and_then(|(n, p)| n.checked_sub(p))
                        .filter(|n| *n <= 30000)
                {
                    delay = Some(ms)
                }
            }
            pairs.push(json!({"from":a,"to":b,"resource":k,"writer":s,"trigger":t,"receiptThenInputMs":delay,"evidence":if delay.is_some(){"nearby_log_events"}else{"static_only"}}));
        }
        Ok(
            json!({"rules":ordered,"minutes":minutes,"events":events,"possibleLinks":pairs,"logsIncomplete":gaps,
                "offset":offset,"nextOffset":next,"queried":window,"hops":hops,"limitReached":next.is_some()||offset>0||pairs.len()==512,
                "causalityProven":false,"scope":"Nearest rules first, up to 100 receipts or events per rule. Correlation within 30 seconds. Backups excluded."}),
        )
    }
}
#[test]
fn correlate_only_equal_ports() {
    let rule = |typ: &str, port: u32| json!({"graph":{"cfg":{"enable":true},"nodes":[{"id":"n","type":typ,"props":{"did":"d","siid":2,"piid":port}}]}});
    let h = Home::new(
        &json!({"a":rule("deviceOutput",1),"b":rule("deviceInput",2),"c":rule("deviceInput",1)}),
    )
    .unwrap();
    assert_eq!(h.links().len(), 1);
    assert_eq!(h.links().first().unwrap().1, "c");
}
#[test]
fn global_argument_assignments_and_read_operands_keep_their_direction() {
    let h=Home::new(&json!({"r":{"graph":{"cfg":{"enable":true},"nodes":[
        {"id":"event","type":"deviceInputSetVar","props":{"did":"button","siid":2,"eiid":1,
            "arguments":[{"scope":"global","id":"a"},{"scope":"global","id":"b"}]}},
        {"id":"out","type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"scope":"global","id":"a"}},
        {"id":"act","type":"deviceOutput","props":{"did":"fan","siid":2,"aiid":1,
            "ins":[{"scope":"global","id":"b"},{"scope":"Rr","id":"local"}]}},
        {"id":"math","type":"varSetNumber","props":{"id":"c","scope":"global","elements":[
            {"type":"var","scope":"global","id":"a"},{"type":"var","scope":"global","id":"c"}]}},
        {"id":"changed","type":"varChange","props":{"id":"a","scope":"global"}}
    ]}}})).unwrap();
    let mut vars = h
        .edges
        .iter()
        .filter(|e| e.1.starts_with("global/"))
        .map(|e| (e.1.as_str(), e.2, e.3.as_str()))
        .collect::<Vec<_>>();
    vars.sort_unstable();
    assert_eq!(
        vars,
        vec![
            ("global/a", "read", "math"),
            ("global/a", "read", "out"),
            ("global/a", "trigger", "changed"),
            ("global/a", "write", "event"),
            ("global/b", "read", "act"),
            ("global/b", "write", "event"),
            ("global/c", "read", "math"),
            ("global/c", "write", "math")
        ]
    );
    assert_eq!(
        h.links().into_iter().collect::<Vec<_>>(),
        vec![("r", "r", "global/a", "event", "changed")]
    );
}

#[cfg(test)]
mod trace_tests {
    use super::*;
    use mijia_service::ports::Operation;
    struct Reader;
    impl Tools for Reader {
        fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
            Box::pin(async move {
                assert_eq!(name, "mijia_trace");
                assert_eq!(args["allowHa"], false);
                let id = &args["id"];
                let event = if id == "z" {
                    json!({"kind":"receipt","nodeId":"out","at":1000})
                } else {
                    json!({"kind":"input","nodeId":"in","at":1550})
                };
                Ok(json!({"hash":id,"id":id,"history":{"available":true,"events":[event]}}))
            })
        }
    }
    #[tokio::test]
    async fn nearest_rules_first_then_related_pages() {
        let rules = json!({
            "z":{"hash":"z","graph":{"cfg":{"enable":true},"nodes":[{"id":"out","type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1}}]}},
            "a":{"hash":"a","graph":{"cfg":{"enable":true},"nodes":[{"id":"in","type":"deviceInput","props":{"did":"lamp","siid":2,"piid":1}}]}}
        });
        let h = Home::new(&rules).unwrap();
        let query = TraceOptions::parse(&["--limit", "1"]).unwrap();
        let result = h.investigate(&Reader, "z", query).await.unwrap();
        assert_eq!(result["queried"], json!(["z"]));
        assert_eq!(result["nextOffset"], 1);
        let query = TraceOptions::parse(&["--offset", "1"]).unwrap();
        assert_eq!(
            h.investigate(&Reader, "z", query).await.unwrap()["queried"],
            json!(["a"])
        );
        let all = h
            .investigate(&Reader, "z", TraceOptions::parse(&[]).unwrap())
            .await
            .unwrap();
        assert_eq!(all["events"][0]["hash"], "z");
        assert_eq!(all["possibleLinks"][0]["receiptThenInputMs"], 550);
        assert_eq!(all["causalityProven"], false);
        assert_eq!(h.focused(Some("z"), &BTreeSet::new(), 0).unwrap().len(), 1);
        assert_eq!(h.focused(Some("z"), &BTreeSet::new(), 1).unwrap().len(), 2);
        assert!(TraceOptions::parse(&["--limit", "65"]).is_err());
    }
}

impl Home {
    pub fn overlay(&self, pic: &mut Diagram, local: &Value, scoped: bool) -> Result<Value> {
        let graphs = self
            .names
            .keys()
            .enumerate()
            .map(|(i, k)| (k.as_str(), i))
            .collect::<BTreeMap<_, _>>();
        let mut presets = BTreeMap::new();
        let mut units = BTreeMap::new();
        let mut links = vec![];
        let rows = local["rules"]
            .as_array()
            .ok_or(Error::Unavailable("no local policy available"))?;
        let definitions = local["presets"].as_array().ok_or(BAD)?;
        let mut total = 0;
        for rule in rows {
            let graph = rule["graph"].as_str().and_then(|id| graphs.get(id));
            if scoped && graph.is_none() {
                continue;
            }
            let id = rule["id"].as_str().ok_or(BAD)?;
            let preset = rule["preset"].as_str().ok_or(BAD)?;
            let def = definitions.iter().find(|d| d["id"] == preset).ok_or(BAD)?;
            let names = def["units"]
                .as_array()
                .ok_or(Error::Unavailable("update the local policy service"))?;
            let row = pic.cards.len();
            pic.cards.push((
                id.to_string(),
                "NAS 自动化".into(),
                "#5b4f95",
                1524.,
                42. + total as f64 * 121.,
            ));
            total += 1;
            if let Some(&g) = graph {
                pic.connections.push((g, row, "触发".into(), false));
            } else if rule["graphTrigger"] == true {
                pic.unresolved += 1;
            }
            let index = presets.len();
            let slot = *presets.entry(preset).or_insert_with(|| {
                let n = pic.cards.len();
                pic.cards.push((
                    preset.to_string(),
                    "空调预设".into(),
                    "#006d77",
                    2016.,
                    42. + index as f64 * 121.,
                ));
                n
            });
            pic.connections.push((row, slot, "调用".into(), false));
            if index != presets.len() {
                for unit in names {
                    let name = unit.as_str().ok_or(BAD)?;
                    let r = units.len();
                    let dst = *units.entry(name).or_insert_with(|| {
                        let j = pic.cards.len();
                        pic.cards.push((
                            name.to_string(),
                            "VRF 内机".into(),
                            "#175989",
                            2508.,
                            42. + r as f64 * 121.,
                        ));
                        j
                    });
                    pic.connections.push((slot, dst, "控制".into(), false))
                }
            }
            links.push(json!({"graph":rule["graph"],"policy":id,"preset":preset,"units":names}));
        }
        Ok(
            json!({"rules":total,"presets":presets.len(),"units":units.len(),"bindings":links,"executionProven":false}),
        )
    }
}
#[test]
fn overlay_links_only_declared_bindings() {
    let h = Home::new(&json!({"main":{"graph":{"nodes":[]}}})).unwrap();
    let mut p = h.diagram().unwrap();
    let local = json!({"rules":[{"id":"cool","graph":"main","preset":"cooler"},{"id":"other","graph":"else","preset":"cooler"}],"presets":[{"id":"cooler","units":["A","B"],"steps":5}]});
    let summary = h.overlay(&mut p, &local, true).unwrap();
    assert_eq!(summary["rules"], 1);
    assert_eq!(summary["units"], 2);
    assert_eq!(p.connections.len(), 4);
    assert_eq!(summary["executionProven"], false);
}
