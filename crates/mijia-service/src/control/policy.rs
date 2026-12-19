//! A model specification describes what exists. It never grants permission.
//! Only these model/service/field combinations can be paired for this release.

use mijia_rules::validation::accepts_literal;
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(super) enum Rule {
    Bool,
    OffOnly,
    Number(i64, i64),
    Modes,
    Single,
    Media,
    Speech,
}

fn contains(port: &Value, key: &str) -> bool {
    port["access"]
        .as_array()
        .is_some_and(|a| a.iter().any(|k| k == key))
}

pub(super) fn group(model: &str) -> bool {
    model == "mijia.light.group3"
}

fn property(model: &str, service: &str, name: &str) -> Option<Rule> {
    use Rule::*;
    Some(match (model, service, name) {
        (
            "pmfbj.light.xsx340"
            | "pmfbj.light.xsx341"
            | "mijia.light.group3"
            | "hoto.light.lamp"
            | "yeelink.light.bslamp2"
            | "yeelink.light.lamp22",
            "light",
            n,
        ) => match n {
            "on" => Bool,
            "brightness" => Number(1, 100),
            "color-temperature" => Number(1000, 10000),
            "color" => Number(0, 0xffffff),
            "mode" => Modes,
            _ => return None,
        },
        ("xiaomi.switch.w1" | "zimi.switch.dhkg01" | "linp.switch.s5db", "switch", "on") => Bool,
        ("hipc.plug.m1" | "cuco.plug.v3", "switch", "on") => Single,
        ("xiaomi.wifispeaker.oh2p", "speaker", "volume") => Number(0, 60),
        ("xiaomi.wifispeaker.oh2p", "speaker", "mute") => Bool,
        ("topwit.bhf_light.rz01", "light", "on") => Bool,
        ("topwit.bhf_light.rz01", "ptc-bath-heater", "blow" | "ventilation") => Bool,
        // No verified hardware timer for heating on this model.
        ("topwit.bhf_light.rz01", "ptc-bath-heater", "heating") => OffOnly,
        ("topwit.bhf_light.rz01", "ventilation-cnt-down", "ventilation-cnt-down") => {
            Number(1, 3600)
        }
        ("xiaomi.pet_waterer.70m2", "pet-drinking-fountain", "mode") => Modes,
        ("xiaomi.pet_waterer.70m2", "pet-drinking-fountain", "out-water-interval") => {
            Number(15, 120)
        }
        ("xiaomi.pet_waterer.70m2", "no-disturb", "no-disturb") => Bool,
        ("xiaomi.pet_waterer.70m2", "physical-controls-locked", "physical-controls-locked") => Bool,
        (
            "xiaomi.pet_waterer.70m2",
            "pet-waterer-costom",
            "time-period-start" | "time-period-end",
        ) => Number(0, 86399),
        _ => return None,
    })
}

pub(super) fn rule(model: &str, port: &Value) -> Option<Rule> {
    let service = port["serviceName"].as_str()?;
    let name = port["name"].as_str()?;
    if port.get("aiid").is_some() {
        if model != "xiaomi.wifispeaker.oh2p" {
            return None;
        }
        return match (service, name, port["in"].as_array()?.as_slice()) {
            ("play-control", "play" | "pause" | "previous" | "next", []) => Some(Rule::Media),
            ("intelligent-speaker", "play-text", [arg])
                if arg["dtype"] == "string" && arg.get("typeError").is_none() =>
            {
                Some(Rule::Speech)
            }
            _ => None,
        };
    }
    if !contains(port, "write") || !contains(port, "read") || port.get("typeError").is_some() {
        return None;
    }
    let rule = property(model, service, name)?;
    match rule {
        Rule::OffOnly | Rule::Bool | Rule::Single if port["dtype"] != "bool" => None,
        Rule::Modes if !port["list"].as_array().is_some_and(|l| !l.is_empty()) => None,
        Rule::Number(_, _)
            if !matches!(
                port["dtype"].as_str(),
                Some(
                    "uint8" | "uint16" | "uint32" | "int8" | "int16" | "int32" | "int64" | "float"
                )
            ) =>
        {
            None
        }
        _ => Some(rule),
    }
}

impl Rule {
    pub(super) fn limits(self) -> Value {
        match self {
            Self::Number(min, max) => json!({"min":min,"max":max}),
            Self::OffOnly => json!({"only":false}),
            Self::Single => json!({"singleOnly":true}),
            Self::Speech => json!({"maxChars":256,"contentMayRequireNetwork":true}),
            _ => json!({}),
        }
    }

    pub(super) fn accepts(self, port: &Value, input: &Value, batch: bool) -> bool {
        match self {
            Self::Media => return input.as_array().is_some_and(Vec::is_empty),
            Self::Speech => {
                return input.as_array().is_some_and(|args| {
                    args.len() == 1
                        && args[0].as_str().is_some_and(|text| {
                            !text.trim().is_empty()
                                && text.chars().count() <= 256
                                && !text.chars().any(char::is_control)
                                && accepts_literal(&port["in"][0], &args[0])
                        })
                });
            }
            Self::Number(min, max) if !input.as_i64().is_some_and(|i| (min..=max).contains(&i)) => {
                return false;
            }
            Self::OffOnly if input != false => return false,
            Self::Single if batch => return false,
            Self::Modes if !input.is_i64() => return false,
            _ => {}
        }
        accepts_literal(port, input)
    }
}
