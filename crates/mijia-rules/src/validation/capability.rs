use super::{Issue, error};
use crate::same_value;
use serde_json::{Map, Value};
use std::collections::HashSet;

fn integer(dtype: &str) -> bool {
    dtype
        .strip_prefix('u')
        .unwrap_or(dtype)
        .strip_prefix("int")
        .is_some_and(|bits| bits.bytes().all(|b| b.is_ascii_digit()))
}

fn compatible(property: &Value, field: &Value, variable: bool) -> bool {
    let Some(dtype) = property["dtype"].as_str() else {
        return false;
    };
    if variable && field == "number" {
        return integer(dtype) || dtype == "float";
    }
    match dtype {
        "bool" => field == "boolean",
        t if integer(t) => field == "int",
        _ => field == dtype,
    }
}

/// Unknown dtypes accept any finite number, like the reference validator.
fn valid(value: &Value, dtype: &str) -> bool {
    match dtype {
        "bool" => value.is_boolean(),
        "string" => value.is_string(),
        t => value
            .as_f64()
            .is_some_and(|n| n.is_finite() && (!integer(t) || n.fract() == 0.)),
    }
}

fn in_range(value: &Value, property: &Value) -> bool {
    let Some(range) = property.get("range") else {
        return true;
    };
    let (Some(value), Some(min), Some(max)) =
        (value.as_f64(), range["min"].as_f64(), range["max"].as_f64())
    else {
        return false;
    };
    if value < min || value > max {
        return false;
    }
    let Some(step) = range["step"].as_f64().filter(|n| *n > 0.) else {
        return true;
    };
    let residual = (value - min) % step;
    residual < 1e-6 || step - residual < 1e-6
}

fn member(value: &Value, prop: &Value) -> bool {
    prop["list"].as_array().is_none_or(|entries| {
        entries
            .iter()
            .any(|entry| same_value(&entry["value"], value))
    })
}

fn check_scalar(node: &Value, property: &Value, value: &Value, issues: &mut Vec<Issue>) {
    let code = if !valid(value, property["dtype"].as_str().unwrap_or_default()) {
        "action_input_type"
    } else if !member(value, property) {
        "action_input_enum"
    } else if !in_range(value, property) {
        "action_input_range"
    } else {
        return;
    };
    issues.push(error(
        node,
        code,
        format!("属性 {} 不接受该值", property["piid"]),
    ));
}

fn check_comparison(node: &Value, property: &Value, issues: &mut Vec<Issue>) {
    let dtype = property["dtype"].as_str().unwrap_or_default();
    let p = &node["props"];
    let op = p["operator"].as_str().unwrap_or_default();
    let v = &p["v1"];
    if property["list"].is_array() && (op != "include" || !v.is_array()) {
        issues.push(error(
            node,
            "enum_filter",
            "枚举字段比较需要 include 和数组",
        ));
        return;
    }
    if op == "include" {
        let Some(values) = v.as_array().filter(|_| integer(dtype)) else {
            issues.push(error(node, "invalid_operator", "include 需要整数数组"));
            return;
        };
        for value in values {
            if property["list"].is_array() && (!valid(value, dtype) || !member(value, property)) {
                issues.push(error(node, "enum_value", "不支持的枚举值"));
            } else if !valid(value, dtype) {
                issues.push(error(node, "value_type", "需要整数"));
            } else if !in_range(value, property) {
                issues.push(error(node, "range_value", "值超出范围或不符合步长"));
            }
        }
        return;
    }
    let allowed = match dtype {
        t if integer(t) => matches!(op, "=" | "!=" | ">" | "<" | ">=" | "<=" | "between"),
        "float" => matches!(op, ">" | "<" | "between"),
        _ => op == "=",
    };
    if !allowed {
        issues.push(error(node, "invalid_operator", "不支持的比较符"));
        return;
    }
    if op == "between" && p.get("v2").is_none() {
        issues.push(error(node, "range_between", "缺少上限"));
        return;
    }
    for value in std::iter::once(v).chain((op == "between").then_some(&p["v2"])) {
        if !valid(value, dtype) {
            issues.push(error(node, "value_type", "值的类型与设备属性不一致"));
        } else if !in_range(value, property) {
            issues.push(error(node, "range_value", "值超出范围或不符合步长"));
        }
    }
    if op == "between"
        && let (Some(low), Some(high)) = (v.as_f64(), p["v2"].as_f64())
        && low > high
    {
        issues.push(error(node, "range_order", "下限不能大于上限"));
    }
}

fn arguments(node: &Value, definition: &Value, event: bool, issues: &mut Vec<Issue>) {
    let (input_key, spec_key) = if event {
        ("arguments", "arguments")
    } else {
        ("ins", "in")
    };
    let expected = definition[spec_key]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let Some(inputs) = node["props"][input_key].as_array() else {
        if event || !expected.is_empty() {
            issues.push(error(
                node,
                if event {
                    "missing_event_arguments"
                } else {
                    "missing_action_input"
                },
                "缺少参数",
            ));
        }
        return;
    };
    let piid = |v: &Value| v.as_f64().map(f64::to_bits);
    let mut seen = HashSet::new();
    for entry in inputs {
        if !entry.is_object() {
            issues.push(error(
                node,
                if event {
                    "invalid_event_argument"
                } else {
                    "invalid_action_input"
                },
                "参数格式错误",
            ));
            continue;
        }
        let Some(property) = expected
            .iter()
            .find(|p| p["piid"].is_number() && same_value(&p["piid"], &entry["piid"]))
        else {
            issues.push(error(
                node,
                if event {
                    "unknown_event_argument"
                } else {
                    "unknown_action_input"
                },
                "不支持的参数",
            ));
            continue;
        };
        if !seen.insert(piid(&property["piid"])) {
            issues.push(error(
                node,
                if event {
                    "duplicate_event_argument"
                } else {
                    "duplicate_action_input"
                },
                "参数重复",
            ));
            continue;
        }
        let reference = entry["id"].is_string() && entry["scope"].is_string();
        if event && !reference {
            issues.push(error(
                node,
                "missing_event_argument_variable",
                "缺少变量 ID 或作用域",
            ));
        }
        if event || reference {
            if !compatible(property, &entry["dtype"], true) {
                issues.push(error(
                    node,
                    if event {
                        "event_argument_type"
                    } else {
                        "action_input_type"
                    },
                    "变量类型与参数不兼容",
                ));
            }
        } else {
            check_scalar(node, property, &entry["value"], issues);
        }
    }
    if !event {
        for property in expected {
            if !seen.contains(&piid(&property["piid"])) {
                issues.push(error(
                    node,
                    "missing_action_input",
                    format!("缺少参数 {}", property["piid"]),
                ));
            }
        }
    }
}

fn check_device(node: &Value, device: &Value, kind: &str, issues: &mut Vec<Issue>) {
    let p = &node["props"];
    if node["cfg"]["urn"] != device["urn"] {
        issues.push(error(node, "urn_mismatch", "设备 URN 与规则不符"));
        return;
    }
    if !p["siid"].is_number() {
        issues.push(error(
            node,
            if p.get("aiid").is_some() {
                "missing_action"
            } else {
                "missing_siid"
            },
            "缺少服务 ID",
        ));
        return;
    }
    let lookup = |field: &str, id: &str| {
        device[field].as_array()?.iter().find(|entry| {
            same_value(&entry["siid"], &p["siid"])
                && entry[id].is_number()
                && same_value(&entry[id], &p[id])
        })
    };
    if matches!(kind, "deviceInput" | "deviceInputSetVar") && p["eiid"].is_number() {
        if let Some(event) = lookup("events", "eiid") {
            if kind == "deviceInputSetVar" {
                arguments(node, event, true, issues);
            }
        } else {
            issues.push(error(node, "unknown_event", "找不到该事件"));
        }
        return;
    }
    if kind == "deviceOutput" && p["aiid"].is_number() {
        if let Some(action) = lookup("actions", "aiid") {
            arguments(node, action, false, issues);
        } else {
            issues.push(error(node, "unknown_action", "找不到该动作"));
        }
        return;
    }
    let Some(property) = lookup("properties", "piid") else {
        issues.push(error(node, "unknown_property", "找不到该属性"));
        return;
    };
    let access = match kind {
        "deviceInput" | "deviceInputSetVar" => "notify",
        "deviceGet" | "deviceGetSetVar" => "read",
        _ => "write",
    };
    if !property["access"]
        .as_array()
        .is_some_and(|values| values.iter().any(|v| v == access))
    {
        issues.push(error(
            node,
            "access_denied",
            format!("该属性不支持 {access}"),
        ));
    }
    let capture = matches!(kind, "deviceInputSetVar" | "deviceGetSetVar");
    let dynamic = kind == "deviceOutput"
        && ["id", "scope", "dtype"]
            .iter()
            .any(|key| p.get(key).is_some());
    if let Some(dtype) = p.get("dtype")
        && !compatible(property, dtype, capture || dynamic)
    {
        issues.push(error(node, "dtype_mismatch", "属性类型不匹配"));
    }
    if dynamic {
        if !["id", "scope", "dtype"]
            .iter()
            .all(|key| p[key].is_string())
        {
            issues.push(error(
                node,
                "incomplete_variable_reference",
                "变量引用不完整",
            ));
        } else if let Some(range) = property.get("range")
            && ["min", "max", "step"]
                .iter()
                .any(|k| !same_value(&range[k], &p[k]))
        {
            issues.push(error(node, "range_mismatch", "变量范围与设备属性不符"));
        }
    } else if kind == "deviceOutput" {
        check_scalar(node, property, &p["value"], issues);
    } else if !capture {
        check_comparison(node, property, issues);
    }
}

pub fn capabilities(nodes: &[Value], devices: &Map<String, Value>) -> Vec<Issue> {
    let mut issues = vec![];
    let mut unavailable = HashSet::new();
    for did in nodes.iter().filter_map(|n| n["props"]["did"].as_str()) {
        let device = devices.get(did);
        let missing = device
            .is_none_or(|d| d["found"] == false || d["urn"].as_str().is_none_or(str::is_empty));
        if (missing || device.is_some_and(|d| d.get("specError").is_some()))
            && unavailable.insert(did)
        {
            issues.push(Issue {
                node_id: "(graph)".into(),
                kind: if missing {
                    "unknown_device"
                } else {
                    "spec_unavailable"
                },
                message: format!("设备 {did} 或其能力说明不可用"),
                warning: false,
            });
        }
    }
    for node in nodes {
        if !node["props"].is_object() {
            issues.push(error(node, "missing_props", "缺少属性对象"));
            continue;
        }
        let Some(
            kind @ ("deviceInput" | "deviceOutput" | "deviceGet" | "deviceInputSetVar"
            | "deviceGetSetVar"),
        ) = node["type"].as_str()
        else {
            continue;
        };
        let Some(did) = node["props"]["did"].as_str() else {
            issues.push(error(node, "unknown_device", "缺少设备 ID"));
            continue;
        };
        if !unavailable.contains(did)
            && let Some(device) = devices.get(did)
        {
            check_device(node, device, kind, &mut issues);
        }
    }
    issues
}
