//! Local scene import, device descriptions and commissioning.
use super::*;
use crate::cli::scenario;
use std::collections::BTreeSet;

fn clean_device(v: &Value) -> Result<&str> {
    v.as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
        })
        .ok_or(BAD)
}
fn keys(v: &Value, allowed: &[&str]) -> bool {
    v.as_object()
        .is_some_and(|m| m.keys().all(|k| allowed.contains(&k.as_str())))
}
fn normalize(a: &Value) -> Result<Value> {
    if keys(a, &["delay_ms"])
        && a["delay_ms"]
            .as_u64()
            .is_some_and(|v| (1..=30_000).contains(&v))
    {
        return Ok(json!({"wait_ms":a["delay_ms"]}));
    }
    let did = clean_device(&a["did"])?;
    let number = |k: &str| {
        a[k].as_u64()
            .filter(|v| *v > 0 && *v <= u32::MAX as u64)
            .ok_or(BAD)
    };
    let s = number("siid")?;
    let d = format!("did:{did}");
    if keys(a, &["did", "siid", "piid", "value"])
        && (a["value"].is_number() || a["value"].is_boolean() || a["value"].is_string())
    {
        return Ok(
            json!({"devices":[{"device":d,"property":format!("{s}/{}",number("piid")?),"value":a["value"]}]}),
        );
    }
    if keys(a, &["did", "siid", "aiid", "in"]) && a.get("in").is_none_or(Value::is_array) {
        return Ok(
            json!({"devices":[{"device":d,"action":format!("{s}/{}",number("aiid")?),"in":a.get("in").cloned().unwrap_or_else(||json!([]))}]}),
        );
    }
    Err(BAD)
}
pub(super) fn inspect(input: &Value) -> Result<Value> {
    if let Some(arr) = input.as_array().or_else(|| input["scenes"].as_array()) {
        let rows=arr.iter().map(|s|json!({"name":s["name"],"actionListPresent":s["actions"].is_array(),"requiresIndividualReview":true})).collect::<Vec<_>>();
        return Ok(json!({"inventory":rows,"convertible":false,"execute":false}));
    }
    if !input.is_object() {
        return Err(BAD);
    }
    let supported = keys(input, &["name", "home_id", "scene_id", "actions"]);
    let Some(items) = input["actions"]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 32)
    else {
        return Ok(
            json!({"convertible":false,"reason":"missing or unbounded action list","execute":false}),
        );
    };
    let mut steps = vec![];
    let mut blocked = vec![];
    for (i, item) in items.iter().enumerate() {
        match normalize(item) {
            Ok(v) => steps.push(v),
            Err(_) => blocked.push(i),
        }
    }
    let allow = supported && blocked.is_empty() && steps.iter().any(|x| x.get("devices").is_some());
    Ok(
        json!({"convertible":allow,"unrecognizedFields":!supported,"blockedIndexes":blocked,"plan":allow.then(||json!({"steps":steps})),"execute":false,"requiresPreflight":true}),
    )
}
async fn checked(c: &dyn Tools, plan: &Value, out: &str) -> Result<Value> {
    let result = scenario::validate(c, plan).await?;
    if result["complete"] != true || result["execute"] != false {
        return Ok(json!({"saved":false,"preflight":result,"execute":false}));
    }
    save(out, plan)?;
    Ok(
        json!({"saved":true,"file":out,"execute":false,"preflight":result,"next":"mijia scene run FILE"}),
    )
}
pub(super) async fn convert(c: &dyn Tools, v: &Value, out: &str) -> Result<Value> {
    let check = inspect(v)?;
    if check["convertible"] != true {
        return Ok(check);
    }
    checked(c, &check["plan"], out).await
}
pub(super) async fn group(c: &dyn Tools, g: &str, p: &str, val: &str, out: &str) -> Result<Value> {
    let v: Value = serde_json::from_str(val).map_err(|_| BAD)?;
    if !v.is_number() && !v.is_boolean() {
        return Err(BAD);
    }
    let (service, _) = p
        .split_once('/')
        .filter(|(s, n)| !s.is_empty() && !n.is_empty())
        .ok_or(BAD)?;
    if !matches!(service, "light" | "switch" | "speaker") {
        return Err(BAD);
    }
    let roster = c
        .call(
            "mijia_get_devices",
            json!({"group":g,"response_format":"json"}),
        )
        .await?;
    let rows = roster["devices"]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 32)
        .ok_or(BAD)?;
    if g.trim().is_empty()
        || roster["truncated"] == true
        || roster["count"] != rows.len()
        || ["missingDids", "unresolved"].iter().any(|&k| {
            roster
                .get(k)
                .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
        })
    {
        return Err(BAD);
    }
    let mut items = vec![];
    for d in rows {
        if d["online"] != true
            || (service == "switch" && d["category"] != "switch")
            || d["model"].as_str().is_some_and(|s| s.contains(".group"))
        {
            return Err(Error::Invalid(
                "offline, overlapping group or wrong device class",
            ));
        }
        items.push(
            json!({"device":format!("did:{}",clean_device(&d["did"])?),"property":p,"value":v}),
        );
    }
    checked(c, &json!({"steps":[{"devices":items}]}), out).await
}

#[tokio::test]
async fn incomplete_groups_never_reach_control_preflight_or_save_a_partial_plan() {
    struct Peer(&'static str);
    impl Tools for Peer {
        fn call<'a>(
            &'a self,
            name: &'a str,
            args: Value,
        ) -> mijia_service::ports::Operation<'a, Value> {
            Box::pin(async move {
                assert_eq!(name, "mijia_get_devices");
                assert_eq!(args["group"], "lights");
                let mut response = json!({"count":1,"devices":[{"did":"A","online":true}]});
                response[self.0] = json!(["B"]);
                Ok(response)
            })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lights.json");
    for field in ["missingDids", "unresolved"] {
        assert!(
            group(
                &Peer(field),
                "lights",
                "light/on",
                "true",
                path.to_str().unwrap()
            )
            .await
            .is_err()
        );
        assert!(!path.exists());
    }
}

pub(super) async fn device(c: &dyn Tools, d: &str) -> Result<Value> {
    let mut r = c
        .call(
            "mijia_get_device",
            json!({"dids":[d],"detail":"full","response_format":"json"}),
        )
        .await?;
    if r["truncated"] == true
        || r["devices"].as_array().is_none_or(|v| v.len() != 1)
        || r["devices"][0]["found"] != true
    {
        return Err(Error::Invalid("expected one complete local device"));
    }
    Ok(r["devices"][0].take())
}
fn permits(p: &Value, v: &str) -> bool {
    p["access"]
        .as_array()
        .is_some_and(|a| a.iter().any(|s| s == v))
}
pub(super) async fn card(c: &dyn Tools, name: &str) -> Result<Value> {
    let d = device(c, name).await?;
    let a = c
        .call("mijia_control_capabilities", json!({"device":d["did"]}))
        .await
        .unwrap_or_default();
    let grant = a["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["did"] == d["did"]);
    let mut props = vec![];
    for p in d["properties"].as_array().into_iter().flatten() {
        let field = p["name"].as_str().unwrap_or_default();
        if mijia_service::samples::private_label(field) {
            continue;
        }
        let allowed = grant
            .and_then(|v| v["properties"].as_array())
            .into_iter()
            .flatten()
            .find(|x| x["siid"] == p["siid"] && x["piid"] == p["piid"]);
        let label = match field {
            "on" => "开关",
            "brightness" => "亮度",
            "color-temperature" => "色温",
            "mode" => "模式",
            "volume" => "音量",
            "mute" => "静音",
            "battery-level" => "剩余电量",
            "temperature" => "温度",
            "relative-humidity" => "相对湿度",
            "target-temperature" => "目标温度",
            "fan-level" => "风速",
            "fault" => "故障",
            "occupancy-status" => "有人状态",
            "contact-state" => "门磁状态",
            "electric-power" | "active-power" => "功率",
            "power-consumption" | "electric-energy" => "累计电量",
            "target-humidity" => "目标湿度",
            "water-level" => "水位",
            "water-shortage" => "缺水",
            "filter-life-level" => "滤芯剩余寿命",
            "filter-left-time" => "滤芯剩余时间",
            "illumination" => "照度",
            "motion-state" => "移动状态",
            "off-delay-time" => "延迟关闭时间",
            "heat-level" => "加热档位",
            "wind-reverse" => "反向送风",
            "swing" => "摆风",
            "dry" => "干燥",
            "blow" => "吹风",
            "fan-speed" => "转速",
            "child-lock" => "童锁",
            _ => p["desc"].as_str().unwrap_or(field),
        };
        props.push(json!({"label":label,"service":p["serviceName"],"name":field,"port":[p["siid"],p["piid"]],"type":p["dtype"],"unit":p["unit"],"range":p["range"],"values":p["list"],"readable":permits(p,"read"),"notify":permits(p,"notify"),"writableByModel":permits(p,"write"),"authorized":allowed.map(|g|g["allowed"]==true),"limits":allowed.map(|g|&g["limits"])}));
    }
    let actions=d["actions"].as_array().into_iter().flatten().map(|p|json!({"label":p["desc"],"service":p["serviceName"],"name":p["name"],"port":[p["siid"],p["aiid"]],"authorized":grant.map(|g|g["actions"].as_array().into_iter().flatten().any(|a|a["siid"]==p["siid"]&&a["aiid"]==p["aiid"]&&a["allowed"]==true))})).collect::<Vec<_>>();
    Ok(
        json!({"did":d["did"],"device":d["name"],"room":d["roomName"],"category":d["category"],"model":d["model"],"online":d["online"],"properties":props,"actions":actions,"readOnly":true,"note":"按服务与端口区分多路设备。授权不代表设备在线，执行前仍需预览。"}),
    )
}
pub(super) async fn bridge(c: &dyn Tools, name: &str) -> Result<Value> {
    let d = device(c, name).await?;
    let mut grants = vec![];
    for p in d["properties"].as_array().into_iter().flatten() {
        let (Some(s), Some(i)) = (p["siid"].as_u64(), p["piid"].as_u64()) else {
            continue;
        };
        let (kind, levels) = match (p["serviceName"].as_str(), p["name"].as_str()) {
            (Some("light"), Some("on")) => ("light", None),
            (Some("switch" | "wall-switch"), Some("on")) => ("switch", None),
            (Some("speaker"), Some("mute")) => ("mute", None),
            (Some("speaker"), Some("volume")) => ("volume", Some([30, 10])),
            (Some("light"), Some("brightness")) => ("brightness", Some([60, 15])),
            (Some("light"), Some("color-temperature")) => ("color_temperature", Some([4500, 3000])),
            (_, Some("battery-level")) => ("battery", None),
            (_, Some("temperature")) => ("temperature", None),
            (_, Some("relative-humidity")) => ("humidity", None),
            (_, Some("occupancy-status")) => ("occupancy", None),
            (_, Some("motion-state" | "motion-detected")) => ("motion", None),
            (_, Some("contact-state")) => ("contact", None),
            _ => continue,
        };
        let build = |write| {
            mijia_mcp::tools::bridge_template(
                &d,
                kind,
                s as u32,
                i as u32,
                write,
                if write { levels } else { None },
            )
        };
        if let Ok(v) = build(permits(p, "write")).or_else(|_| build(false)) {
            grants.push(v)
        }
    }
    for e in d["events"].as_array().into_iter().flatten() {
        if let (Some(s), Some(i)) = (e["siid"].as_u64(), e["eiid"].as_u64())
            && let Ok(v) =
                mijia_mcp::tools::bridge_template(&d, "event", s as u32, i as u32, false, None)
        {
            grants.push(v)
        }
    }
    let props = grants
        .iter()
        .filter(|v| v["binding"]["piid"].is_number())
        .cloned()
        .collect::<Vec<_>>();
    let combined = props
        .chunks(8)
        .filter_map(|x| mijia_mcp::tools::bridge_collection(&d, x).ok())
        .collect::<Vec<_>>();
    Ok(
        json!({"device":d["name"],"combinedRead":combined,"count":grants.len(),"templates":grants,"execute":false,"automaticFailover":false,"policyChanged":false}),
    )
}

pub(super) async fn diagnose(c: &dyn Tools) -> Result<Value> {
    let r = home::status(c, json!({"section":"bridge"})).await?;
    let mut check = BTreeSet::new();
    let mut inactive = 0;
    let mut stale = 0;
    for b in r["bindings"].as_array().into_iter().flatten() {
        if b["ready"] != true {
            inactive += 1;
            check.insert("核对绑定图版本、设备和未完成的请求，禁止补发");
        } else if b["fresh"] != true {
            stale += 1;
            check.insert("没有新样本，不能用作当前状态");
        }
    }
    Ok(
        json!({"configured":r["configured"],"bindings":r["bindings"],"problems":inactive,"withoutFreshSample":stale,"next":check,"readOnly":true,"automaticFailover":false}),
    )
}
pub(crate) async fn commission(c: &dyn Tools) -> Result<Value> {
    let s = c.call("mijia_status", json!({"verify":true})).await?;
    if s["responsive"] != true {
        return Err(Error::Disconnected);
    }
    let health = c
        .call("mijia_health_check", json!({"includeBackups":false}))
        .await?;
    let info = c
        .call("mijia_get_data_sources", json!({}))
        .await
        .unwrap_or_default();
    let list = c
        .call("mijia_get_graphs", json!({"response_format":"json"}))
        .await?;
    let h = home::status(c, json!({"section":"health"}))
        .await
        .unwrap_or_default();
    let after = c.call("mijia_status", json!({"verify":true})).await?;
    if !s["hubKey"].is_string() || after["hubKey"] != s["hubKey"] {
        return Err(Error::Replaced);
    }
    Ok(
        json!({"version":env!("CARGO_PKG_VERSION"),"verified":true,"deviceCheck":health["summary"],"allRules":list["count"],
    "hub":info["hubTransport"],"ac":info["vrfTransport"],"cloudRead":info["cloudReads"],"subscriptions":info["subscriptions"],
    "vrfUnits":h["vrf"].as_array().map(Vec::len),"problems":h["issues"],"readOnly":true,"next":"mijia demo"}),
    )
}
#[test]
fn scenes_never_remove_conditions_or_allow_cloud_actions() {
    for input in [
        json!({"scene_id":"x"}),
        json!({"actions":[{"did":"d","siid":2,"piid":1,"value":true,"execute":true}]}),
        json!({"actions":[{"cloud":1}]}),
        json!({"conditions":[1],"actions":[{"did":"d","siid":2,"piid":1,"value":true}]}),
    ] {
        assert_eq!(inspect(&input).unwrap()["convertible"], false);
    }
    let v =
        inspect(&json!({"actions":[{"did":"d","siid":2,"piid":1,"value":true},{"delay_ms":100}]}))
            .unwrap();
    assert_eq!(v["plan"]["steps"][0]["devices"][0]["device"], "did:d");
    assert_eq!(v["plan"]["steps"][1]["wait_ms"], 100);
}

pub(super) async fn live_card(c: &dyn Tools, name: &str) -> Result<Value> {
    let mut out = card(c, name).await?;
    let addr = out["did"].clone();
    let skip = out["online"] != true || out["model"] == "yeelink.remote.contrl";
    let mut wanted = vec![];
    for p in out["properties"].as_array().ok_or(BAD)? {
        if p["readable"] == true
            && p["type"] != "string"
            && p["service"] != "device-information"
            && wanted.len() < 24
        {
            wanted.push(format!("{}/{}", p["port"][0], p["port"][1]))
        }
    }
    if skip || wanted.is_empty() {
        out["liveStatus"] = json!(if out["model"] == "yeelink.remote.contrl" {
            "event_only"
        } else {
            "unavailable"
        });
        return Ok(out);
    }
    let r = c
        .call(
            "mijia_get_properties",
            json!({"device":addr,"properties":wanted,"allowHa":false,"maxAgeSeconds":0}),
        )
        .await?;
    let Some([d]) = r["devices"].as_array().map(Vec::as_slice) else {
        return Err(BAD);
    };
    if d["did"] != addr || d["model"] != out["model"] {
        return Err(Error::Replaced);
    }
    let mut n = 0;
    for p in out["properties"].as_array_mut().ok_or(BAD)? {
        if let Some(v) = d["properties"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|v| v["siid"] == p["port"][0] && v["piid"] == p["port"][1])
        {
            if v["transport"] == "native_mips"
                && v["stale"] == false
                && v["source"] == "hub"
                && v["cached"] != true
                && v["error"].is_null()
                && (v["value"].is_number() || v["value"].is_boolean())
            {
                n += 1;
                let label = p["values"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|s| s["value"] == v["value"])
                    .map(|s| s.get("comment").unwrap_or(&s["description"]).clone())
                    .unwrap_or_else(|| v["label"].clone());
                p["current"] = json!({"value":v["value"],"label":label,"at":v["readAt"],"transport":"native_mips"});
            } else {
                p["unavailable"] = json!(true)
            }
        }
    }
    out["liveStatus"] = json!(if n == wanted.len() {
        "complete_requested"
    } else {
        "partial"
    });
    out["readCount"] = json!(n);
    out["requested"] = json!(wanted.len());
    Ok(out)
}
