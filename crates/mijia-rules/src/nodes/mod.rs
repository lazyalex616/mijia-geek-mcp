//! A card's native name and port order are observable in compact syntax.
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inputs {
    Fixed(&'static [&'static str]),
    Numbered,
}

#[derive(Clone, Copy, Debug)]
pub struct Card {
    pub name: &'static str,
    pub inputs: Inputs,
    pub outputs: &'static [&'static str],
}

use Inputs::{Fixed, Numbered};

const fn card(name: &'static str, inputs: Inputs, outputs: &'static [&'static str]) -> Card {
    Card {
        name,
        inputs,
        outputs,
    }
}

const NONE: Inputs = Fixed(&[]);
const SINGLE: Inputs = Fixed(&["input"]);
const OUT: &[&str] = &["output"];
const BRANCH: &[&str] = &["output", "output2"];

pub const REGISTRY: [Card; 26] = [
    card("deviceInput", NONE, OUT),
    card("deviceOutput", Fixed(&["trigger"]), OUT),
    card("deviceGet", SINGLE, BRANCH),
    card("deviceInputSetVar", NONE, OUT),
    card("deviceGetSetVar", SINGLE, OUT),
    card("alarmClock", NONE, OUT),
    card("timeRange", NONE, OUT),
    card("delay", SINGLE, OUT),
    card("eventSequence", Fixed(&["input1", "input2"]), OUT),
    card("statusLast", SINGLE, OUT),
    card("signalOr", Numbered, OUT),
    card("logicOr", Numbered, OUT),
    card("logicAnd", Numbered, OUT),
    card("logicNot", SINGLE, OUT),
    card(
        "condition",
        Fixed(&["trigger", "condition"]),
        &["met", "unmet"],
    ),
    card("register", Fixed(&["setTrue", "setFalse"]), OUT),
    card("loop", Fixed(&["start", "stop"]), OUT),
    card("onlyNTimes", Fixed(&["input", "zero"]), OUT),
    card("counter", Fixed(&["input", "zero"]), OUT),
    card("modeSwitch", SINGLE, &[]),
    card("onLoad", NONE, OUT),
    card("varChange", NONE, OUT),
    card("varGet", SINGLE, BRANCH),
    card("varSetNumber", SINGLE, OUT),
    card("varSetString", SINGLE, OUT),
    card("nop", NONE, OUT),
];

pub fn lookup(name: &str) -> Option<&'static Card> {
    REGISTRY.iter().find(|card| card.name == name)
}

impl Card {
    pub fn primary(&self) -> Option<&'static str> {
        match self.inputs {
            Fixed(inputs) => inputs.first().copied(),
            Numbered => None,
        }
    }

    pub fn template(&self, id: &str) -> Value {
        let mut node = json!({"id":id,"type":self.name,"cfg":{"name":self.name,"version":1},"props":{},"inputs":{},"outputs":{}});
        match self.inputs {
            Numbered => node["inputs"] = json!({"input0":null,"input1":null}),
            Fixed(ports) => {
                for port in ports {
                    node["inputs"][*port] = Value::Null;
                }
            }
        }
        for port in self.outputs {
            node["outputs"][*port] = json!([]);
        }
        if self.name == "nop" {
            node["cfg"] = json!({"name":"nop","version":0,"background":"#80CAFF","contents":[]});
        }
        node
    }
}

pub fn links(node: &Value) -> impl Iterator<Item = (&str, &str)> {
    node["outputs"]
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(port, values)| {
            values
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(move |target| (port.as_str(), target))
        })
}
