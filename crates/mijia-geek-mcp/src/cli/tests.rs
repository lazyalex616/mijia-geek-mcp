use super::*;
use mijia_service::ports::Operation;

fn parse(args: &[&str]) -> Parsed<Command> {
    let owned = args.iter().map(|v| v.to_string()).collect::<Vec<_>>();
    Command::parse(&owned)?.ok_or("unexpected passthrough")
}

#[test]
fn strict_options_prevent_accidental_writes_and_invalid_filters() {
    for input in [
        &["batch", r#"{"items":[],"execute":true}"#][..],
        &[
            "batch",
            r#"[{"device":"d","action":"play","execute":true}]"#,
        ],
        &[
            "batch",
            r#"[{"device":"d","action":"play","action":"pause"}]"#,
        ],
        &[
            "batch",
            r#"[{"device":"d","action":"play","property":"mode","value":0}]"#,
        ],
        &["batch", "[]", "--execute"],
        &["scene", "save", "test", "[]", "--execute"],
        &["scene", "list", "--execute"],
        &["scene", "../escape"],
        &["scene", "outside:a"],
        &["set", "d", "p", "1", "--execute", "--dry-run"],
        &["set", "d", "p", "1", "--execute", "--execute"],
        &["set", "d", "p", "[1]"],
        &["set", "d", "p", "1", "--room", "x"],
        &["devices", "--offline", "--online"],
        &["devices", "--room", "--query", "x"],
        &["lights", "--on", "--off"],
        &["lights", "--allow-ha"],
        &["get", "x", "--execute"],
        &["history", "d", "--days", "366"],
        &["history", "d", "--days", "0"],
        &["history", "d", "--days", "1", "--minutes", "5"],
        &["rules", "trace", "x", "--limit", "501"],
    ] {
        assert!(parse(input).is_err(), "{input:?}")
    }
}

#[test]
fn explicit_control_and_report_requests() {
    let req = |input: &[&str]| parse(input).unwrap().args;
    assert_eq!(
        req(&["devices", "--room", "Studio", "--online", "--query", "Desk"]),
        json!({"room":"Studio","online":true,"query":"Desk","response_format":"json"})
    );
    assert_eq!(
        req(&["lights", "--on", "--fresh"]),
        json!({"category":"light","properties":["light/on"],"maxAgeSeconds":0})
    );
    assert_eq!(
        req(&["get", "Desk", "light/brightness", "--allow-ha"]),
        json!({"device":"Desk","properties":["light/brightness"],"allowHa":true})
    );
    assert_eq!(
        req(&["history", "Studio/Sensor", "--days", "365"]),
        json!({"did":"Studio/Sensor","minutes":525600})
    );
    assert_eq!(
        req(&["set", "Desk", "light/on", "off"]),
        json!({"items":[{"device":"Desk","property":"light/on","value":false}],"execute":false})
    );
    assert_eq!(
        req(&["set", "Desk", "brightness", "25", "--execute"]),
        json!({"items":[{"device":"Desk","property":"brightness","value":25}],"execute":true})
    );
    assert_eq!(
        req(&["action", "Speaker", "play-text", "Hello there", "--dry-run"]),
        json!({"items":[{"device":"Speaker","action":"play-text","in":["Hello there"]}],"execute":false})
    );
    assert_eq!(
        req(&["action", "Speaker", "play-text", "123"])["items"][0]["in"],
        json!(["123"])
    );
    assert_eq!(
        req(&[
            "scene",
            "Reading",
            r#"[{"device":"Desk","property":"brightness","value":25},{"device":"Speaker","action":"pause"}]"#
        ]),
        json!({"scene":"Reading","items":[{"device":"Desk","property":"brightness","value":25},{"device":"Speaker","action":"pause","in":[]}],"execute":false})
    );
}

#[test]
fn lights_never_merge_stale_cloud_or_missing_values_into_off() {
    let d = |name: &str, val: Value, stale: bool, source: &str| {
        json!({"name":name,"online":true,
        "properties":[{"serviceName":"light","name":"on","value":val,"stale":stale,"source":source}]})
    };
    let data = json!({"count":6,"complete":false,"devices":[
        d("A",json!(true),false,"hub"),d("B",json!(false),false,"hub_event"),
        d("C",json!(true),true,"hub"),d("D",json!(false),false,"ha_cache"),
        d("E",Value::Null,false,"hub"),{"name":"F","online":false}
    ]});
    let out = display::lights(&data, Some(false), false).unwrap();
    assert_eq!(out["off"], json!(["B"]));
    assert!(out.get("on").is_none());
    assert_eq!(out["unknown"].as_array().unwrap().len(), 4);
    assert_eq!(out["complete"], false);
    assert_eq!(
        display::lights(&data, None, false).unwrap()["on"],
        json!(["A"])
    );
}

struct TestTools(bool);
impl Tools for TestTools {
    fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
        Box::pin(async move {
            match name {
                "mijia_get_device" => {
                    assert_eq!(
                        args,
                        json!({"dids":["Studio/Sensor"],"capability":"温度","response_format":"json"})
                    );
                    let mut data = json!({"devices":[{"did":"sensor","properties":[{"name":"temperature","siid":2,"piid":1}]}]});
                    if self.0 {
                        data["devices"][0]["properties"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!({"name":"temperature","siid":4,"piid":1}));
                    }
                    Ok(data)
                }
                "mijia_get_history" => {
                    assert!(!self.0);
                    assert_eq!(
                        args,
                        json!({"did":"sensor","siid":2,"piid":1,"minutes":10080})
                    );
                    Ok(json!({"complete":true}))
                }
                "mijia_get_graphs" => {
                    let mut data = json!({"count":1,"graphs":[{"id":"g1","name":"Morning"}]});
                    if self.0 {
                        data["graphs"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!({"id":"g2","name":"Morning"}));
                        data["count"] = json!(2);
                    }
                    Ok(data)
                }
                "mijia_trace" => {
                    assert!(!self.0);
                    assert_eq!(args, json!({"id":"g1","minutes":45}));
                    Ok(json!({"complete":true}))
                }
                _ => panic!("unexpected call {name}"),
            }
        })
    }
}

#[tokio::test]
async fn history_by_property_and_trace_by_name_reject_ambiguity() {
    for cmd in [
        parse(&["history", "Studio/Sensor", "温度", "--days", "7"]).unwrap(),
        parse(&["rules", "trace", "Morning", "--minutes", "45"]).unwrap(),
    ] {
        assert!(cmd.call(&TestTools(true)).await.is_err());
        assert_eq!(cmd.call(&TestTools(false)).await.unwrap()["complete"], true);
    }
}

#[test]
fn a_preview_cannot_acknowledge_an_execution() {
    let req = parse(&["set", "Desk", "light/on", "on", "--execute"]).unwrap();
    let mut data = json!({"execute":false,"localOnly":true,"complete":true,"items":[{"property":"light/on","status":"preview"}]});
    assert!(matches!(
        control::verify(&req.args, &data),
        Err(Error::Unknown(_))
    ));
    data["execute"] = json!(true);
    assert!(control::verify(&req.args, &data).is_err());
    data["items"][0]["status"] = json!("verified");
    assert!(control::verify(&req.args, &data).is_ok());
    data["items"][0]["property"] = json!("indicator-light/on");
    assert!(control::verify(&req.args, &data).is_err());
}

#[test]
fn compact_state_keeps_an_unresolved_fault_signal_without_an_invented_code() {
    let signal = json!({"name":"fault","value":true,"declaredDtype":"uint8","dtype":"bool",
        "faultActive":true,"faultCodeKnown":false,"label":"检测到故障信号，具体故障码未知"});
    let data = json!({"devices":[{"properties":[signal]}]});
    for name in ["mijia_get_properties", "mijia_snapshot"] {
        let view = display::compact(&data, &Task::Tool(name));
        assert_eq!(view["devices"][0]["properties"][0], signal);
    }
}
