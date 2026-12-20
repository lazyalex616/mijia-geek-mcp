use super::{LIMIT_NODES, Result, short};
use crate::nodes::{self, Inputs, WireIndex};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

type Signals<'a> = BTreeMap<&'a str, Vec<(usize, &'a str)>>;

pub(super) struct Net<'a> {
    pub cards: &'a [Value],
    pub ids: BTreeMap<&'a str, usize>,
    pub signals: Vec<Signals<'a>>,
    pub inputs: Vec<Vec<usize>>,
    pub order: Vec<usize>,
    pub unknown: Vec<(usize, &'static str)>,
}

fn numbered(port: &str) -> bool {
    port.strip_prefix("input")
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn holds(kind: &str, port: &str) -> bool {
    matches!(
        (kind, port),
        ("condition", "condition") | ("statusLast" | "logicNot", "input")
    ) || matches!(kind, "logicOr" | "logicAnd") && numbered(port)
}

fn is_state(n: &Value) -> bool {
    matches!(
        n["type"].as_str(),
        Some(
            "timeRange"
                | "logicOr"
                | "logicAnd"
                | "logicNot"
                | "register"
                | "varChange"
                | "counter"
                | "statusLast"
        )
    ) || (n["type"] == "deviceInput" && n["props"]["piid"].is_number())
}

impl<'a> Net<'a> {
    pub fn new(graph: &'a Value) -> Result<Self> {
        let cards = graph["nodes"]
            .as_array()
            .filter(|v| !v.is_empty() && v.len() <= LIMIT_NODES)
            .ok_or("expected a nonempty bounded graph.nodes array")?;
        let mut ids = BTreeMap::new();
        let mut unknown = Vec::new();
        for (i, n) in cards.iter().enumerate() {
            let id = short(&n["id"]).ok_or("missing or invalid card ID")?;
            if ids.insert(id, i).is_some() {
                return Err("duplicate card ID".into());
            }
            let kind = short(&n["type"]).ok_or("missing or invalid card type")?;
            if nodes::lookup(kind).is_none() {
                unknown.push((i, "unsupported_card"));
            }
            if n.get("inputs").is_some_and(|x| !x.is_object())
                || n.get("outputs").is_some_and(|x| !x.is_object())
            {
                return Err("expected input and output objects".into());
            }
        }
        let wires = WireIndex::new(cards);
        let mut signals = vec![BTreeMap::new(); cards.len()];
        let mut inputs = vec![Vec::new(); cards.len()];
        let mut occupied = BTreeSet::new();
        let mut dependent = vec![Vec::new(); cards.len()];
        let mut edges = 0;
        for (i, n) in cards.iter().enumerate() {
            let source = n["type"].as_str().and_then(nodes::lookup);
            for (out, values) in n["outputs"].as_object().into_iter().flatten() {
                if out.is_empty() || out.len() > 128 {
                    return Err("invalid output port".into());
                }
                let values = values
                    .as_array()
                    .ok_or("output must contain wire strings")?;
                if source.is_some_and(|c| {
                    !c.outputs.contains(&out.as_str())
                        && !(c.name == "modeSwitch"
                            && out
                                .strip_prefix("output")
                                .is_some_and(|p| p.parse::<usize>().is_ok()))
                }) && !values.is_empty()
                {
                    unknown.push((i, "unsupported_output"));
                    continue;
                }
                for raw in values {
                    edges += 1;
                    if edges > 16_384 {
                        return Err("too many wires".into());
                    }
                    let wire = raw.as_str().ok_or("invalid target")?;
                    let dest = wires
                        .destination(wire)
                        .ok_or("ambiguous target ID or port")?;
                    let k = *ids.get(dest).ok_or("wire references a missing card")?;
                    let target = &cards[k];
                    let Some(def) = target["type"].as_str().and_then(nodes::lookup) else {
                        continue;
                    };
                    let port = if dest == wire {
                        def.primary().ok_or("wire needs an explicit input port")?
                    } else {
                        &wire[dest.len() + 1..]
                    };
                    if !match def.inputs {
                        Inputs::Fixed(ports) => ports.contains(&port),
                        Inputs::Numbered => numbered(port),
                    } {
                        return Err("unsupported input on target card".into());
                    }
                    if holds(def.name, port) {
                        if !occupied.insert((k, port)) {
                            return Err("ambiguous multiple drivers of one state input".into());
                        }
                        if !is_state(n) || out != "output" {
                            unknown.push((i, "event_cannot_supply_state"));
                        }
                        inputs[k].push(i);
                        dependent[i].push(k);
                    } else {
                        signals[i]
                            .entry(out.as_str())
                            .or_insert_with(Vec::new)
                            .push((k, port));
                    }
                }
            }
        }
        // Only combinational state edges must be acyclic. Feedback through
        // events, delays or register updates uses a bounded work queue.
        let mut left = inputs.iter().map(Vec::len).collect::<Vec<_>>();
        let mut ready = (0..cards.len())
            .filter(|&k| left[k] == 0)
            .collect::<VecDeque<_>>();
        let mut order = Vec::new();
        let mut seen = 0;
        while let Some(i) = ready.pop_front() {
            seen += 1;
            if matches!(
                cards[i]["type"].as_str(),
                Some("logicOr" | "logicAnd" | "logicNot" | "statusLast")
            ) {
                order.push(i)
            }
            for &k in &dependent[i] {
                left[k] -= 1;
                if left[k] == 0 {
                    ready.push_back(k)
                }
            }
        }
        if seen != cards.len() {
            return Err("state cycle has no deterministic evaluation order".into());
        }
        Ok(Self {
            cards,
            ids,
            signals,
            inputs,
            order,
            unknown,
        })
    }
}
