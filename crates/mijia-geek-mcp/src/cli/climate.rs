//! VRF operations are addressed to individual indoor units. Do not expand
//! names, infer a thermostat mode or route a failed call through general HA.
use super::{Error, Parsed, Result, Value, json};

fn value(field: &str, raw: &str) -> Parsed<(&'static str, Value)> {
    let v = raw.to_ascii_lowercase();
    let v = v.as_str();
    let (property, value) = match field.to_ascii_lowercase().as_str() {
        "power" | "电源" | "开关" => (
            "power",
            match v {
                "true" | "on" | "1" | "开" | "开机" | "开启" => json!(true),
                "false" | "off" | "0" | "关" | "关机" | "关闭" => json!(false),
                _ => return Err("AC power requires on or off"),
            },
        ),
        "mode" | "模式" => (
            "mode",
            json!(match v {
                "0" | "cool" | "cooling" | "制冷" | "冷" => 0,
                "1" | "heat" | "heating" | "制热" | "热" => 1,
                "2" | "fan" | "fan_only" | "fan-only" | "送风" => 2,
                "3" | "dry" | "除湿" => 3,
                _ =>
                    return Err("AC mode requires cool, heat, fan or dry. Auto is only a fan speed"),
            }),
        ),
        "fan" | "风速" | "风量" | "风机档位" => (
            "fan",
            json!(match v {
                "0" | "auto" | "自动" | "自动风" => 0,
                "1" | "low" | "低" | "低风" | "低速" => 1,
                "2" | "medium" | "mid" | "中" | "中风" | "中速" => 2,
                "3" | "high" | "高" | "高风" | "高速" => 3,
                _ => return Err("AC fan requires auto, low, medium or high"),
            }),
        ),
        "temperature" | "temp" | "温度" | "设定温度" | "目标温度" => {
            let integer = match v.split_once('.') {
                Some((n, fraction))
                    if !fraction.is_empty() && fraction.bytes().all(|b| b == b'0') =>
                {
                    n
                }
                _ => v,
            };
            let temp = integer
                .parse::<u8>()
                .ok()
                .filter(|v| (16..=32).contains(v))
                .ok_or("AC target must be 16 to 32 Celsius, whole degrees")?;
            ("temperature", json!(temp))
        }
        _ => {
            return Err(
                "use power, mode, temperature or fan. Room temperature and fault are read-only",
            );
        }
    };
    Ok((property, value))
}

pub(super) fn parse(names: &[&str], execute: Option<bool>) -> Parsed<Value> {
    match names {
        [] if execute.is_none() => Ok(json!({})),
        [device] if execute.is_none() => Ok(json!({"device":device})),
        [device, field, raw] => {
            let (property, value) = value(field, raw)?;
            Ok(json!({"device":device,"property":property,"value":value,
                "execute": execute.unwrap_or(false)}))
        }
        _ => Err("expected ac [DEVICE] or ac DEVICE PROPERTY VALUE [--execute|--dry-run]"),
    }
}

pub(super) fn verify(request: &Value, reply: &Value) -> Result<()> {
    let execute = request["execute"] == true;
    let invalid = || {
        if execute {
            Error::Unknown("local AC write".into())
        } else {
            Error::Protocol("invalid local AC response")
        }
    };
    if reply["localOnly"] != true
        || reply["route"] != "vrf_lan"
        || reply["execute"] != execute
        || !reply["complete"].is_boolean()
    {
        return Err(invalid());
    }
    if request.get("property").is_none() {
        if reply.get("change").is_some_and(|v| !v.is_null()) || !reply["devices"].is_array() {
            return Err(invalid());
        }
    } else if reply["complete"] == true {
        let change = &reply["change"];
        let status = change["status"].as_str();
        let valid = if execute {
            matches!(status, Some("verified" | "unchanged"))
        } else {
            status == Some("preview")
        };
        // MIoT temperatures may be encoded as integer or integral float.
        let matches = |actual: &Value| {
            actual == &request["value"]
                || (actual.is_number() && actual.as_f64() == request["value"].as_f64())
        };
        if !valid
            || change["property"] != request["property"]
            || !matches(&change["value"])
            || (execute && change.get("actual").is_some_and(|v| !matches(v)))
        {
            return Err(invalid());
        }
    }
    Ok(())
}
