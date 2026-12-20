//! VRF operations target exact indoor units. Expand "all" only against a
//! verified roster and pin every unit before sending a plan.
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

mod receipt;
use super::{Tools, control};
pub(super) use receipt::verify;
use serde::Deserialize;
use std::{collections::HashSet, path::Path};

const PREFIX: &str = "vrf-";
const USAGE: &str =
    "expected ac DEVICE [PROPERTY VALUE ...], ac batch JSON_OR_FILE or ac preset [save|list|NAME]";
const INVALID: &str = "expected 1-32 unique AC properties with exact names and valid values";

fn all(name: &str) -> bool {
    name.eq_ignore_ascii_case("all") || name == "全部"
}
fn label(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= 128
        && !name.chars().any(char::is_control)
}

fn names_list(raw: &str) -> Parsed<Vec<&str>> {
    let names: Vec<_> = raw.split([',', '，']).map(str::trim).collect();
    if !(1..=16).contains(&names.len())
        || names
            .iter()
            .any(|n| !label(n) || (names.len() > 1 && all(n)))
        || names.iter().collect::<HashSet<_>>().len() != names.len()
    {
        return Err(INVALID);
    }
    Ok(names)
}

fn fields(mut args: &[&str]) -> Parsed<Vec<(&'static str, Value)>> {
    let mut out = Vec::new();
    while let Some((word, rest)) = args.split_first() {
        let shorthand = match word.to_ascii_lowercase().as_str() {
            "制冷" | "制热" | "除湿" | "送风" | "cool" | "heat" | "dry" | "fan_only" => {
                Some("mode")
            }
            "自动风" | "低风" | "中风" | "高风" | "low" | "medium" | "high" => Some("fan"),
            "开机" | "关机" | "开" | "关" | "on" | "off" => Some("power"),
            _ if word.parse::<u8>().is_ok() => Some("temperature"),
            _ => None,
        };
        let (key, v) = if let Some(field) = shorthand {
            args = rest;
            value(field, word)?
        } else {
            let (v, tail) = rest.split_first().ok_or(USAGE)?;
            args = tail;
            value(word, v)?
        };
        if out.iter().any(|(k, _)| *k == key) {
            return Err(INVALID);
        }
        out.push((key, v));
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Input {
    device: String,
    property: String,
    value: Value,
    #[serde(default, deserialize_with = "present")]
    device_key: Option<String>,
    #[serde(default, deserialize_with = "present")]
    before: Option<Value>,
}
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
fn key_ok(key: &str) -> bool {
    key.len() == 32
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn checked(key: &str, v: &Value) -> Parsed<Value> {
    match key {
        "power" if v.is_boolean() => Ok(v.clone()),
        "temperature" | "mode" | "fan" if v.is_number() => {
            value(key, &v.to_string()).map(|(_, n)| n)
        }
        _ => Err(INVALID),
    }
}

fn batch(raw: &str, pinned: bool) -> Parsed<Vec<Value>> {
    if raw.len() > 128 * 1024 {
        return Err(INVALID);
    }
    let list: Vec<Input> =
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|_| INVALID)?;
    let mut seen = HashSet::new();
    if !(1..=32).contains(&list.len()) {
        return Err(INVALID);
    }
    list.into_iter()
        .map(|s| {
            if !label(&s.device)
                || all(&s.device)
                || !seen.insert((s.device.clone(), s.property.clone()))
            {
                return Err(INVALID);
            }
            let target = checked(&s.property, &s.value)?;
            let mut step = json!({"device":s.device,"property":s.property,"value":target});
            match s.device_key {
                Some(k) if key_ok(&k) => step["deviceKey"] = json!(k),
                None if !pinned => {}
                _ => return Err("invalid or missing AC device binding"),
            }
            if let Some(v) = s.before {
                step["before"] = checked(&s.property, &v)?;
            }
            Ok(step)
        })
        .collect()
}

pub(super) fn parse(names: &[&str], execute: Option<bool>) -> Parsed<Value> {
    let (names, save) = match names {
        ["preset", "list"] if execute.is_none() => return Ok(json!({"_list":true})),
        ["preset", "save", name, tail @ ..] if execute.is_none() && control::valid_name(name) => {
            (tail, Some(*name))
        }
        ["preset", name] if control::valid_name(name) => {
            let folder = control::directory(false).map_err(|_| "invalid preset directory")?;
            let raw = control::load(&folder.join(format!("{PREFIX}{name}.json")), true)?;
            return Ok(json!({"steps":batch(&raw,true)?,"execute":execute.unwrap_or(false)}));
        }
        ["preset", ..] => return Err(USAGE),
        _ => (names, None),
    };
    let mut out = match names {
        [] if save.is_none() && execute.is_none() => return Ok(json!({})),
        ["batch", raw] => {
            let steps = if raw.trim_start().starts_with('[') {
                batch(raw, false)?
            } else {
                batch(&control::load(Path::new(raw), false)?, false)?
            };
            json!({"steps":steps})
        }
        ["batch", ..] => return Err(USAGE),
        [raw, tail @ ..] => {
            let devices = names_list(raw)?;
            let fields = fields(tail)?;
            let is_all = all(devices[0]);
            if fields.is_empty() {
                if save.is_some() || execute.is_some() {
                    return Err(USAGE);
                }
                return Ok(if is_all {
                    json!({})
                } else if devices.len() == 1 {
                    json!({"device":devices[0]})
                } else {
                    json!({"_select":devices})
                });
            }
            if devices.len() * fields.len() > 32 {
                return Err(INVALID);
            }
            if !is_all && save.is_none() && fields.len() == 1 && devices.len() == 1 {
                json!({"device":devices[0],"property":fields[0].0,"value":fields[0].1})
            } else {
                let mut steps = vec![];
                for name in devices {
                    for (property, v) in &fields {
                        steps.push(json!({"device":name,"property":property,"value":v}));
                    }
                }
                let mut request = json!({"steps":steps});
                if is_all {
                    request["_all"] = json!(true);
                }
                request
            }
        }
        _ => return Err(USAGE),
    };
    out["execute"] = json!(execute.unwrap_or(false));
    if let Some(name) = save {
        out["_save"] = json!(name)
    }
    Ok(out)
}

pub(super) fn list() -> Result<Value> {
    Ok(json!({"presets":control::list_named(PREFIX)?,"complete":true}))
}

fn pin(args: &Value, reply: &Value) -> Result<Vec<u8>> {
    verify(args, reply)?;
    const BAD: Error = Error::Conflict("AC preset needs a fully verified preview");
    if args["execute"] != false || reply["complete"] != true {
        return Err(BAD);
    }
    let mut steps = args["steps"].as_array().ok_or(BAD)?.clone();
    for (idx, step) in steps.iter_mut().enumerate() {
        let change = &reply["changes"][idx];
        step["device"] = change["device"].clone();
        step["deviceKey"] = change["deviceKey"].clone();
    }
    let encoded = serde_json::to_string(&steps).map_err(|_| BAD)?;
    batch(&encoded, true).map_err(|_| BAD)?;
    Ok(encoded.into_bytes())
}

const TOOL: &str = "mijia_climate";

pub(super) async fn call(client: &dyn Tools, mut args: Value) -> Result<Value> {
    let mut options = |key: &str| args.as_object_mut().and_then(|m| m.shift_remove(key));
    let save = options("_save");
    let select = options("_select");
    let expand = options("_all");
    if select.is_some() || expand.is_some() {
        let mut roster = client.call(TOOL, json!({})).await?;
        verify(&json!({}), &roster)?;
        let rows = roster["devices"]
            .as_array()
            .ok_or(Error::Protocol("missing AC roster"))?;
        if let Some(select) = select {
            let mut selected = vec![];
            let mut seen = HashSet::new();
            for name in select.as_array().ok_or(Error::Invalid("AC list"))? {
                let row = receipt::resolve(rows, name)
                    .ok_or(Error::Invalid("ambiguous or missing AC"))?;
                if !seen.insert(row["name"].clone()) {
                    return Err(Error::Invalid("duplicate AC"));
                }
                selected.push(row.clone());
            }
            roster["count"] = json!(selected.len());
            roster["complete"] = json!(
                selected
                    .iter()
                    .all(|r| r["online"] == true && r.get("errors").is_none())
            );
            roster["devices"] = Value::Array(selected);
            return Ok(roster);
        }
        if roster["transport"] != "native_miio"
            || roster["complete"] != true
            || rows
                .iter()
                .any(|r| !r["deviceKey"].as_str().is_some_and(key_ok))
        {
            return Err(Error::Unavailable("incomplete native AC roster"));
        }
        let fields = args["steps"].as_array().ok_or(Error::Invalid("AC plan"))?;
        if fields.len() * rows.len() > 32 {
            return Err(Error::Invalid("AC plan exceeds 32 steps"));
        }
        let mut steps = Vec::new();
        for row in rows {
            for item in fields {
                let mut step = item.clone();
                step["device"] = row["name"].clone();
                step["deviceKey"] = row["deviceKey"].clone();
                steps.push(step);
            }
        }
        args["steps"] = Value::Array(steps);
    }
    let mut response = client.call(TOOL, args.clone()).await?;
    verify(&args, &response)?;
    if let Some(name) = save
        && response["complete"] == true
    {
        control::save_named(
            PREFIX,
            name.as_str().ok_or(Error::Invalid("invalid AC preset"))?,
            &pin(&args, &response)?,
        )?;
        response["saved"] = name;
    }
    Ok(response)
}
