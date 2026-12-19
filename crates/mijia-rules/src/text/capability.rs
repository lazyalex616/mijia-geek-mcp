//! 将可读名称解析为当前设备规格中的唯一能力。导出仍使用数字地址。
use serde_json::{Value, json};

use super::{Parse, lex::literal};
use crate::validation::{accepts_literal, supported_format};

// 英文候选只匹配规范短名，不能按子串把目标温度和当前温度混为一谈。
// 开关、动作及事件按所在能力表分开查找。
const NAMES: &[&[&str]] = &[
    &["on", "switch", "开关", "电源开关", "电源", "通电"],
    &["brightness", "亮度", "明暗"],
    &["color-temperature", "color-temp", "色温", "冷暖"],
    &["color", "颜色"],
    &["rgb", "RGB颜色"],
    &["color-mode", "色彩模式"],
    &["night-light", "夜灯"],
    &["mode", "模式", "工作模式"],
    &["fan-level", "风速", "风档", "风速档位", "档位"],
    &["speed-level", "速度档位"],
    &["motor-control", "电机控制"],
    &["target-position", "目标位置"],
    &["current-position", "当前位置"],
    &["horizontal-swing", "水平摆风", "左右摆风"],
    &["vertical-swing", "垂直摆风", "上下摆风"],
    &["target-temperature", "目标温度", "设定温度"],
    &[
        "temperature",
        "environment-temperature",
        "current-temperature",
        "温度",
        "当前温度",
        "室温",
    ],
    &["relative-humidity", "humidity", "湿度", "相对湿度"],
    &["target-humidity", "目标湿度", "设定湿度"],
    &["volume", "音量", "声音大小"],
    &["mute", "静音"],
    &["illumination", "illuminance", "光照度", "照度"],
    &["battery-level", "电池电量", "剩余电量", "电量", "电池剩余"],
    &["electric-power", "功率", "实时功率"],
    &["power-consumption", "耗电量"],
    &["pm2.5-density", "pm25-density", "PM2.5", "PM2.5浓度"],
    &["co2-density", "二氧化碳浓度", "CO2浓度"],
    &["air-quality", "空气质量"],
    &["motion-state", "移动状态"],
    &["illumination-degree", "光照等级"],
    &["switch-status", "开关状态"],
    &["has-someone-duration", "有人时长"],
    &["no-one-duration", "无人时长"],
    &["no-one-determine-time", "无人判定时间"],
    &["contact-state", "接触状态"],
    &["no-motion-duration", "无人移动时长"],
    &["occupancy-status", "有人状态", "人体存在", "有人"],
    &["charging-state", "充电状态"],
    &["status", "状态"],
    &["fault", "故障"],
    &["text", "文本", "文字"],
    &["play-text", "播放文本", "播报", "文字播报"],
    &["play", "播放"],
    &["pause", "暂停"],
    &["stop", "停止"],
    &["start-sweep", "开始清扫"],
    &["stop-sweeping", "停止清扫"],
    &["start-charge", "开始充电", "回充"],
    &["click", "single-click", "单击"],
    &["double-click", "双击"],
    &["triple-click", "三击"],
    &["long-press", "长按"],
    &["motion-detected", "检测到移动", "有人移动"],
    &["door-opened", "开门"],
    &["door-closed", "关门"],
];

fn normalized(s: &str) -> String {
    s.trim().to_ascii_lowercase().replace(['_', ' '], "-")
}

fn same_name(a: &str, b: &str) -> bool {
    !a.trim().is_empty() && normalized(a) == normalized(b)
}

fn short_name(item: &Value) -> Option<&str> {
    item["name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let urn = item["propertyUrn"].as_str()?;
            urn.strip_prefix("urn:miot-spec-v2:property:")?
                .split(':')
                .next()
        })
}

// 不把当前设备的 display 文案当作新能力。英文短名、别名和中文名都做完整匹配。
fn synonyms(item: &Value, name: &str) -> &'static [&'static str] {
    let key = normalized(name);
    if item["dtype"] == "bool" && matches!(key.as_str(), "on" | "switch" | "power") {
        return &["开关", "电源开关", "电源", "通电", "on", "switch", "power"];
    }
    NAMES
        .iter()
        .copied()
        .find(|g| g.iter().any(|s| s.eq_ignore_ascii_case(&key)))
        .unwrap_or_default()
}

/// 可展示的名称按中文、规范短名和其他同义词排序，保留规范短名原始拼写。
pub fn capability_aliases(item: &Value) -> Vec<String> {
    let Some(name) = short_name(item)
        .or_else(|| item["desc"].as_str())
        .filter(|s| !s.trim().is_empty())
    else {
        return Vec::new();
    };
    let mut names = vec![name.to_owned()];
    names.extend(
        synonyms(item, name)
            .iter()
            .filter(|s| **s != name)
            .map(|s| (*s).to_owned()),
    );
    names.sort_by_key(|n| n.is_ascii());
    names
}

/// 按当前设备的服务、能力名称或数字地址匹配。调用者需要保留全部匹配项以便消歧。
pub fn capability_matches(item: &Value, token: &str) -> bool {
    let token = token.trim();
    if token.is_empty() {
        return false;
    }
    for (id, sep) in [("piid", "/"), ("aiid", ".a"), ("eiid", ".e")] {
        if let Some((service, field)) = token.split_once(sep)
            && let (Ok(siid), Ok(iid)) = (service.parse::<u64>(), field.parse::<u64>())
        {
            return item["siid"].as_u64() == Some(siid) && item[id].as_u64() == Some(iid);
        }
    }
    let field = if let Some((service, field)) = token.split_once('/') {
        if !item["serviceName"]
            .as_str()
            .is_some_and(|s| same_name(s, service))
            && !item["siid"]
                .as_u64()
                .is_some_and(|s| s.to_string() == service)
        {
            return false;
        }
        field
    } else {
        token
    };
    if item["desc"].as_str().is_some_and(|s| same_name(s, field)) {
        return true;
    }
    let Some(name) = short_name(item).or_else(|| item["desc"].as_str()) else {
        return false;
    };
    let key = normalized(field);
    normalized(name) == key
        || synonyms(item, name)
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&key))
}

pub(super) fn named<'a>(device: &'a Value, token: &str, kind: &str) -> Parse<&'a Value> {
    let name = if token.starts_with('"') {
        serde_json::from_str::<String>(token).map_err(|_| "无效的能力名称")?
    } else {
        token.to_owned()
    };
    let (table, id) = match kind {
        "do" => ("actions", "aiid"),
        "event" => ("events", "eiid"),
        _ => ("properties", "piid"),
    };
    let mut matches = device[table]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item[id].is_u64() && capability_matches(item, &name));
    let found = matches
        .next()
        .ok_or("未找到该属性、事件或动作，请核对设备规格或使用数字地址")?;
    if matches.next().is_some() {
        return Err("同名能力有多个候选，请指定服务或使用数字地址");
    }
    if id == "piid" {
        if !found["dtype"].as_str().is_some_and(supported_format) {
            return Err("设备没有给出受支持的属性格式");
        }
        let access = match kind {
            "set" => "write",
            "in" => "notify",
            _ => "read",
        };
        if !found["access"]
            .as_array()
            .is_some_and(|a| a.iter().any(|op| op == access))
        {
            return Err("所选属性不支持该读写或订阅操作");
        }
    }
    Ok(found)
}

// 仅以设备实际枚举列表为准，不约定 0/1 或枚举位置的含义。
const ENUM_NAMES: &[&[&str]] = &[
    &["auto", "automatic", "自动"],
    &["no-one", "无人", "没人"],
    &["has-one", "有人"],
    &["weak", "弱"],
    &["strong", "强"],
    &["manual", "手动"],
    &["cool", "cooling", "制冷"],
    &["heat", "heating", "制热"],
    &["dry", "dehumidify", "除湿"],
    &["fan", "fan-only", "送风"],
    &["sleep", "睡眠"],
    &["silent", "quiet", "静音"],
    &["eco", "节能"],
    &["low", "低", "低档"],
    &["medium", "中", "中档"],
    &["high", "高", "高档"],
    &["reading", "阅读"],
    &["warm", "暖色"],
    &["open", "打开"],
    &["close", "关闭"],
    &["on", "开", "开启", "打开"],
    &["off", "关", "关闭"],
];

fn enum_value(prop: &Value, token: &str) -> Parse<Value> {
    let key = normalized(token);
    // 相同中文词可能出现在不同的英文枚举中，所有候选必须一起消歧。
    if key.is_empty() {
        return Err("枚举名称不能为空");
    }
    // 有些设备把时长写进枚举标签。比较换算后的标签，返回真实枚举值，而非时长本身。
    let duration =
        time_unit(prop).and_then(|scale| duration_in(token, scale).ok().map(|n| (scale, n)));
    let mut matches = prop["list"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let desc = normalized(entry["description"].as_str()?);
            (desc == key
                || duration.as_ref().is_some_and(|(scale, n)| {
                    duration_in(
                        &entry["description"]
                            .as_str()
                            .unwrap_or_default()
                            .to_ascii_lowercase(),
                        *scale,
                    )
                    .is_ok_and(|other| crate::same_value(&other, n))
                })
                || ENUM_NAMES
                    .iter()
                    .any(|g| g.contains(&key.as_str()) && g.contains(&desc.as_str())))
            .then(|| entry.get("value"))
            .flatten()
        });
    let found = matches.next().ok_or("枚举值未在设备规格中定义")?;
    if matches.any(|v| v != found) {
        return Err("枚举描述对应多个值，请提供数字枚举值");
    }
    Ok(found.clone())
}

fn time_unit(prop: &Value) -> Option<u64> {
    match normalized(prop["unit"].as_str()?).as_str() {
        "second" | "seconds" | "s" => Some(1_000),
        "minute" | "minutes" | "min" => Some(60_000),
        "millisecond" | "milliseconds" | "ms" => Some(1),
        "hour" | "hours" | "h" => Some(3_600_000),
        _ => None,
    }
}

fn with_unit(prop: &Value, text: &str) -> Parse<Value> {
    if let Some(scale) = time_unit(prop) {
        return duration_in(text, scale);
    }
    let unit = prop["unit"]
        .as_str()
        .ok_or("设备未声明单位，不能自动换算")?;
    let unit = normalized(unit);
    let suffixes: &[&str] = match unit.as_str() {
        "%" | "percentage" | "percent" => &["%", "％"],
        "celsius" | "°c" | "℃" => &["°C", "℃", "摄氏度"],
        "fahrenheit" | "°f" | "℉" => &["°F", "℉", "华氏度"],
        "kelvin" | "k" => &["K", "开尔文"],
        "watt" | "w" => &["W", "瓦"],
        "lux" | "lx" => &["lx", "勒克斯"],
        _ => return Err("不支持该数值单位"),
    };
    let number = suffixes
        .iter()
        .find_map(|s| text.strip_suffix(s))
        .ok_or("单位与设备规格不符")?;
    let value = literal(number.trim())?;
    if !value.is_number() {
        return Err("单位前需要数字");
    }
    if suffixes[0] == "%" && !value.as_f64().is_some_and(|v| (0.0..=100.0).contains(&v)) {
        return Err("百分比超出范围");
    }
    Ok(value)
}

// 不使用计时卡片的毫秒四舍五入逻辑。换算结果仍须符合目标属性的类型和步长。
fn duration_in(text: &str, target: u64) -> Parse<Value> {
    let (number, scale) = [
        ("milliseconds", 1_u64),
        ("millisecond", 1),
        ("seconds", 1_000),
        ("second", 1_000),
        ("minutes", 60_000),
        ("minute", 60_000),
        ("hours", 3_600_000),
        ("hour", 3_600_000),
        ("ms", 1),
        ("毫秒", 1),
        ("s", 1_000),
        ("秒", 1_000),
        ("min", 60_000),
        ("分钟", 60_000),
        ("h", 3_600_000),
        ("小时", 3_600_000),
    ]
    .iter()
    .find_map(|(suffix, scale)| text.strip_suffix(suffix).map(|n| (n, *scale)))
    .ok_or("单位与设备规格不符")?;
    let number = literal(number.trim())?;
    if scale == target && number.is_number() {
        return Ok(number);
    }
    let value = number.as_f64().ok_or("时长单位前需要数字")? * scale as f64 / target as f64;
    if !value.is_finite() || value.abs() > 9_007_199_254_740_991.0 {
        return Err("换算后的时间超出范围");
    }
    Ok(if value.fract() == 0. {
        json!(value as i64)
    } else {
        json!(value)
    })
}

fn human(prop: &Value, text: &str) -> Parse<Value> {
    let value = if prop["list"].is_array() {
        enum_value(prop, text)?
    } else if prop["dtype"] == "bool" {
        match normalized(text).as_str() {
            "开" | "开启" | "打开" | "on" => json!(true),
            "关" | "关闭" | "off" => json!(false),
            _ => return Err("布尔属性需填写开、关或 true、false"),
        }
    } else {
        with_unit(prop, text)?
    };
    if !accepts_literal(prop, &value) {
        return Err("该值不符合设备规格的类型、范围或步长");
    }
    Ok(value)
}

pub(super) fn scalar(prop: Option<&Value>, token: &str) -> Parse<Value> {
    match (prop, literal(token)) {
        (Some(p), Ok(Value::String(text))) if p["list"].is_array() && p["dtype"] != "string" => {
            human(p, &text)
        }
        (_, Ok(v)) => Ok(v),
        (Some(p), Err(_)) => human(p, token),
        (None, Err(e)) => Err(e),
    }
}

pub(super) fn comparison(prop: Option<&Value>, token: &str, op: &str) -> Parse<Value> {
    let mut value = scalar(prop, token)?;
    if op == "include"
        && let Some(prop) = prop
        && prop["list"].is_array()
        && let Some(entries) = value.as_array_mut()
    {
        for entry in entries {
            if let Some(name) = entry.as_str() {
                *entry = human(prop, name)?;
            }
        }
    }
    Ok(value)
}

// 具名对象不能让同键覆盖。按动作定义的输入顺序编码，保留数字语法下的原始数组。
pub(super) fn action_inputs(action: &Value, token: &str) -> Parse<Value> {
    use serde::de::{Deserializer, MapAccess, Visitor};
    struct Named;
    impl<'de> Visitor<'de> for Named {
        type Value = Vec<(String, Value)>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("named action arguments")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut args = Vec::new();
            while let Some(pair) = map.next_entry()? {
                args.push(pair);
            }
            Ok(args)
        }
    }
    let mut parser = serde_json::Deserializer::from_str(token);
    let values = parser
        .deserialize_map(Named)
        .map_err(|_| "动作输入应为具名参数对象")?;
    parser.end().map_err(|_| "动作参数对象后有多余内容")?;
    let fields = action["in"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut ordered = vec![Value::Null; fields.len()];
    for (name, mut value) in values {
        let mut matched = fields
            .iter()
            .enumerate()
            .filter(|(_, field)| capability_matches(field, &name));
        let (at, field) = matched.next().ok_or("动作未声明此输入参数")?;
        if matched.next().is_some() || !ordered[at].is_null() {
            return Err("动作参数重复或有歧义，请使用含 piid 的参数数组");
        }
        if !accepts_literal(field, &value) {
            value = human(field, value.as_str().ok_or("动作输入不符合设备规格")?)?;
        }
        let piid = field["piid"].as_u64().ok_or("动作参数缺少 piid")?;
        ordered[at] = json!({"piid":piid,"value":value});
    }
    if ordered.iter().any(Value::is_null) {
        return Err("缺少动作输入参数");
    }
    Ok(Value::Array(ordered))
}
