//! A constrained library. Bind scalar device addresses, never free-form card code.
use super::*;
use mijia_rules::text::Context;
const LIB: &[(&str, &str, &str)] = &[
    ("light", "有人开灯", "a in {trigger} -> z\nz set {target}"),
    (
        "night",
        "夜间起夜照明",
        "a in {trigger} -> gate\nhours range 22:00:00-06:00:00 -> gate.condition\ngate condition -> z\nz set {target}",
    ),
    (
        "arrival",
        "回家模式，开门时核对第二个条件",
        "a in {trigger} -> check\ncheck get {guard} -> z\nz set {target}",
    ),
    (
        "away",
        "持续无人十分钟，复核后执行离家动作",
        "a in {trigger} -> wait\nwait last 10min -> check\ncheck get {guard} -> z\nz set {target}",
    ),
    (
        "sleep",
        "睡眠模式，定时核对条件",
        "a at 23:00:00 -> check\ncheck get {guard} -> z\nz set {target}",
    ),
    (
        "door",
        "门窗未关五分钟提醒",
        "a in {trigger} -> wait\nwait last 5min -> z\nz set {target}",
    ),
    (
        "ventilate",
        "湿度升高且符合条件时通风",
        "a in {above} -> check\ncheck get {guard} -> z\nz set {target}",
    ),
    (
        "comfort",
        "温度上下限分开联动，输出须绑定可写的本地端口",
        "a in {above} -> z\nb in {below} -> y\nz set {target}\ny set {reset}",
    ),
    (
        "vacant",
        "持续无人且再次确认后关灯",
        "a in {trigger} -> wait\nwait last 5min -> check\ncheck get {guard} -> z\nz set {target}",
    ),
    (
        "cooldown",
        "十分钟内只发一次请求",
        "a in {trigger} -> one\none ntimes 1 -> z, wait\nwait delay 10min -> one.zero\nz set {target}",
    ),
    (
        "manual",
        "手动优先，手动操作后十分钟暂停自动控制",
        "a in {trigger} -> gate\nmanual in {override} -> hold, pause\nhold register -> invert\ninvert logicNot -> gate.condition\npause delay 10min -> hold.setFalse\ngate condition -> z\nz set {target}",
    ),
    (
        "offline",
        "失联保护，未能取得肯定读数就不执行",
        "a in {trigger} -> check\ncheck get {guard} -> z\nz set {target}",
    ),
    (
        "sunset",
        "日落前半小时的照明",
        "a sunset -30 @{coordinates} -> z\nz set {target}",
    ),
    (
        "interval",
        "触发后每三十分钟复核一次，收到停止信号解除",
        "a in {trigger} -> timer\nb in {stop} -> timer.stop\ntimer loop 30min -> check\ncheck get {guard} -> z\nz set {target}",
    ),
];
fn find(name: &str) -> Result<(&'static str, &'static str)> {
    LIB.iter()
        .find(|x| x.0 == name)
        .map(|x| (x.1, x.2))
        .ok_or(BAD)
}
fn slots(template: &str) -> Vec<&str> {
    template
        .split('{')
        .skip(1)
        .filter_map(|p| p.split_once('}').map(|x| x.0))
        .collect()
}
pub(super) fn list() -> Value {
    json!({"recipes":LIB.iter().map(|(code,title,text)|json!({"name":code,"description":title,"slots":slots(text)})).collect::<Vec<_>>(),"execute":false})
}
pub(super) fn show(name: &str) -> Result<Value> {
    let (title, body) = find(name)?;
    let mut bind = json!({});
    for key in slots(body) {
        bind[key] = if key == "coordinates" {
            json!([null, null])
        } else {
            json!({"did":null,"siid":null,"piid":null,"value":null})
        };
    }
    Ok(
        json!({"name":name,"description":title,"body":body,"bindings":bind,"execute":false,"enable":false,"note":"绑定明确的设备 ID、服务号、属性号和值。只生成预览，启用前核对异常分支。"}),
    )
}
fn address(p: &Value) -> Result<(&str, u64, u64)> {
    let did = p["did"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        })
        .ok_or(BAD)?;
    let port = |k: &str| {
        p[k].as_u64()
            .filter(|v| *v > 0 && *v <= u32::MAX as u64)
            .ok_or(BAD)
    };
    Ok((did, port("siid")?, port("piid")?))
}
fn expand(template: &str, b: &Value) -> Result<String> {
    let fields = slots(template);
    if b.as_object().is_none_or(|m| m.len() != fields.len()) {
        return Err(BAD);
    }
    let mut body = template.to_owned();
    for k in fields {
        let v = &b[k];
        let replacement = if k == "coordinates" {
            let [x, y] = v.as_array().map(Vec::as_slice).unwrap_or_default() else {
                return Err(BAD);
            };
            let lat = x
                .as_f64()
                .filter(|n| (-90.0..=90.).contains(n))
                .ok_or(BAD)?;
            let lon = y
                .as_f64()
                .filter(|n| (-180.0..=180.).contains(n))
                .ok_or(BAD)?;
            format!("{lat},{lon}")
        } else {
            let (d, s, i) = address(v)?;
            let value = &v["value"];
            if v.as_object().is_none_or(|m| m.len() != 4)
                || !(value.is_boolean() || value.as_f64().is_some_and(f64::is_finite))
            {
                return Err(BAD);
            }
            let op = match k {
                "above" => ">",
                "below" => "<",
                _ => "=",
            };
            format!("{d} {s}/{i} {op} {value}")
        };
        body = body.replace(&format!("{{{k}}}"), &replacement);
    }
    if b.get("below").is_some()
        && (address(&b["above"])? != address(&b["below"])?
            || !b["above"]["value"]
                .as_f64()
                .zip(b["below"]["value"].as_f64())
                .is_some_and(|(hi, lo)| hi > lo))
    {
        return Err(BAD);
    }
    Ok(body)
}
pub(super) async fn preview(c: &dyn Tools, name: &str, b: &Value) -> Result<Value> {
    let (title, template) = find(name)?;
    let body = expand(template, b)?;
    let status = c.call("mijia_status", json!({"verify":true})).await?;
    if !status["hubKey"].is_string() || status["responsive"] != true {
        return Err(Error::Disconnected);
    }
    let text = format!(
        "<<< description\n{title}\n启用前请检查触发条件、执行目标与异常分支。\n>>>\n{body}"
    );
    let mut ctx = Context::empty("Rpreview".parse()?);
    for k in slots(template).into_iter().filter(|k| *k != "coordinates") {
        let (did, s, i) = address(&b[k])?;
        if !ctx.devices.contains_key(did) {
            let r = super::plans::device(c, did).await?;
            if r["did"] != did {
                return Err(BAD);
            }
            ctx.devices.insert(did.into(), r);
        }
        let d = &ctx.devices[did];
        if matches!(k, "target" | "reset") {
            let p = d["properties"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|p| p["siid"] == s && p["piid"] == i)
                .ok_or(BAD)?;
            if !matches!(
                p["serviceName"].as_str(),
                Some(
                    "light"
                        | "switch"
                        | "fan"
                        | "speaker"
                        | "air-conditioner"
                        | "ventilation-fan"
                        | "bath-heater"
                )
            ) || (p["serviceName"] == "switch" && d["category"] != "switch")
            {
                return Err(Error::Invalid("unsupported target class"));
            }
        }
    }
    let cards = mijia_rules::text::parse(&text, &ctx, &[])?.nodes;
    let out = c
        .call(
            "mijia_create_graph",
            json!({"text":text,"name":title,"enable":false,"dryRun":true}),
        )
        .await?;
    if out["dryRun"] != true || out["nodeCount"] != cards.len() || out["enable"] != false {
        return Err(BAD);
    }
    Ok(
        json!({"execute":false,"text":text,"preview":out,"graph":{"cfg":{"name":title,"enable":false},"nodes":cards}}),
    )
}
#[test]
fn library_has_valid_names_ports_and_no_code_injection() {
    for (key, _, text) in LIB {
        let mut b = show(key).unwrap()["bindings"].take();
        for k in slots(text) {
            b[k] = if k == "coordinates" {
                json!([30, 120])
            } else {
                json!({"did":"demo","siid":2,"piid":1,"value":if k=="above"{28}else{20}})
            };
        }
        assert!(!expand(text, &b).unwrap().contains('{'));
        b["target"]["did"] = json!("demo\nmalformed");
        assert!(expand(text, &b).is_err());
    }
}
