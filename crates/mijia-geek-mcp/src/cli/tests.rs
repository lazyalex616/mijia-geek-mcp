use super::*;
use mijia_service::ports::Operation;

mod native;

fn parse(args: &[&str]) -> Parsed<Command> {
    let owned = args.iter().map(|v| v.to_string()).collect::<Vec<_>>();
    Command::parse(&owned)?.ok_or("unexpected passthrough")
}

#[test]
fn bridge_commands_are_explicit_and_validate_receipts() {
    let preview = parse(&["bridge", "reset", "Desk"]).unwrap();
    assert_eq!(
        preview.args,
        json!({"bridge":{"name":"Desk","op":"reset"},"execute":false})
    );
    for bad in [
        &["bridge", "reset", "Desk", "off"][..],
        &["bridge", "status", "Desk", "--execute"],
        &["bridge", "refresh", "Desk", "--dry-run", "--execute"],
    ] {
        assert!(parse(bad).is_err())
    }
    let req = parse(&["bridge", "reset", "Desk", "--execute"])
        .unwrap()
        .args;
    let mut report = json!({"complete":true,"execute":true,"transport":"geek_bridge","items":[{"name":"Desk","op":"reset","actual":0,"status":"reset"}]});
    assert!(!args_untrusted_bridge(&req, &report));
    report["items"][0]["name"] = json!("Other");
    assert!(args_untrusted_bridge(&req, &report));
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
fn climate_accepts_canonical_names_and_explicit_localized_inputs() {
    let request = |words: &[&str]| parse(words).unwrap().args;
    assert_eq!(request(&["ac"]), json!({}));
    assert_eq!(request(&["ac", "Study"]), json!({"device":"Study"}));
    for (field, value, expected, n) in [
        ("开关", "开", "power", json!(true)),
        ("power", "off", "power", json!(false)),
        ("模式", "制冷", "mode", json!(0)),
        ("mode", "HEAT", "mode", json!(1)),
        ("mode", "fan", "mode", json!(2)),
        ("mode", "除湿", "mode", json!(3)),
        ("fan", "自动", "fan", json!(0)),
        ("fan", "low", "fan", json!(1)),
        ("风速", "中风", "fan", json!(2)),
        ("风速", "3", "fan", json!(3)),
        ("temperature", "16.0", "temperature", json!(16)),
        ("温度", "32", "temperature", json!(32)),
    ] {
        let mut args = json!({"device":"Studio","property":expected,"value":n,"execute":false});
        assert_eq!(request(&["ac", "Studio", field, value]), args);
        assert_eq!(request(&["ac", "Studio", field, value, "--dry-run"]), args);
        args["execute"] = json!(true);
        assert_eq!(request(&["ac", "Studio", field, value, "--execute"]), args);
    }
    for words in [
        &["ac", "--execute"][..],
        &["ac", "Studio", "--execute"],
        &["ac", "Studio", "temperature", "15"],
        &["ac", "Studio", "temperature", "33"],
        &["ac", "Studio", "温度", "17.5"],
        &["ac", "Studio", "mode", "auto"],
        &["ac", "Studio", "mode", "自动"],
        &["ac", "Studio", "fan", "4"],
        &["ac", "Studio", "power", "toggle"],
        &["ac", "Studio", "室内温度", "21"],
        &["ac", "Studio", "fault", "0"],
        &["ac", "Studio", "mode", "0", "--execute", "--dry-run"],
        &["ac", "Studio", "fan", "auto", "--allow-ha"],
        &["ac", "Studio", "--room", "Bedroom"],
    ] {
        assert!(parse(words).is_err(), "{words:?}");
    }
}

#[test]
fn ac_never_confirms_a_wrong_route_or_numeric_write() {
    let request = parse(&["ac", "Studio", "temperature", "25", "--execute"])
        .unwrap()
        .args;
    let response = json!({"route":"vrf_lan","localOnly":true,"complete":true,"execute":true,
        "transport":"native_miio","count":1,
        "devices":[{"name":"Studio空调","deviceKey":"1".repeat(32),"online":true,"transport":"native_miio"}],
        "change":{"status":"verified","property":"temperature","value":25.0,"actual":25,"device":"Studio空调",
            "deviceKey":"1".repeat(32),"transport":"native_miio","readbackTransport":"native_miio"}});
    assert!(climate::verify(&request, &response).is_ok());
    for (pointer, value) in [
        ("/localOnly", json!(false)),
        ("/route", json!("cloud")),
        ("/execute", json!(false)),
        ("/change/status", json!("preview")),
        ("/change/property", json!("fan")),
        ("/change/value", json!(24)),
        ("/change/actual", json!(24)),
        ("/change/actual", json!(null)),
        ("/change/device", json!("Another")),
        ("/change/deviceKey", json!("2".repeat(32))),
        ("/devices/0/transport", json!("ha_adapter")),
        ("/change/readbackTransport", json!("ha_adapter")),
    ] {
        let mut invalid = response.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        assert!(matches!(
            climate::verify(&request, &invalid),
            Err(Error::Unknown(_))
        ));
    }
}

#[test]
fn legacy_ac_single_receipt_requires_full_consistency_without_keys() {
    let request = parse(&["ac", "Studio", "温度", "25", "--execute"])
        .unwrap()
        .args;
    let mut response = json!({"route":"vrf_lan","localOnly":true,"complete":true,"execute":true,
        "transport":"native_miio","count":1,
        "devices":[{"name":"Studio空调","online":true,"transport":"native_miio"}],
        "change":{"status":"verified","property":"temperature","value":25.0,"actual":25,"device":"Studio空调",
            "transport":"native_miio","readbackTransport":"native_miio"}});
    assert!(climate::verify(&request, &response).is_ok());
    for (pointer, value) in [
        ("/change/device", json!("Elsewhere")),
        ("/change/property", json!("fan")),
        ("/change/readbackTransport", json!("ha_adapter")),
        ("/change/actual", json!(27)),
        ("/change/value", json!(24)),
    ] {
        let mut bad = response.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(climate::verify(&request, &bad).is_err());
    }
    for key in [json!("a".repeat(32)), Value::Null] {
        let mut bad = response.clone();
        bad["devices"][0]["deviceKey"] = key.clone();
        assert!(climate::verify(&request, &bad).is_err());
        let mut bad = response.clone();
        bad["change"]["deviceKey"] = key;
        assert!(climate::verify(&request, &bad).is_err());
    }
    let batch = parse(&[
        "ac",
        "batch",
        r#"[{"device":"Studio","property":"temperature","value":25}]"#,
        "--execute",
    ])
    .unwrap();
    response["changes"] = json!([response["change"]]);
    response.as_object_mut().unwrap().shift_remove("change");
    assert!(climate::verify(&batch.args, &response).is_err());
}

#[test]
fn ac_bulk_parser_rejects_ambiguity_and_makes_no_implicit_power_change() {
    let req = |args: &[&str]| parse(args).unwrap().args;
    assert_eq!(
        req(&["ac", "West", "制冷", "26", "低风"]),
        json!({"steps":[
        {"device":"West","property":"mode","value":0},
        {"device":"West","property":"temperature","value":26},
        {"device":"West","property":"fan","value":1}],"execute":false})
    );
    assert_eq!(
        req(&["ac", "West,East", "关机", "--execute"]),
        json!({"steps":[
        {"device":"West","property":"power","value":false},
        {"device":"East","property":"power","value":false}],"execute":true})
    );
    assert_eq!(
        req(&[
            "ac",
            "batch",
            r#"[{"device":"West","property":"power","value":true,"before":false}]"#
        ]),
        json!({"steps":[{"device":"West","property":"power","value":true,"before":false}],"execute":false})
    );
    assert_eq!(req(&["ac", "all"]), json!({}));
    for bad in [
        &["ac", "all", "--execute"][..],
        &["ac", "all,West", "开机"],
        &["ac", "West,West", "关机"],
        &["ac", "West", "开", "关"],
        &["ac", "West", "制冷", "模式", "制热"],
        &["ac", "West", "制冷", "33"],
        &["ac", "West", "模式", "自动"],
        &["ac", "preset", "save", "A", "West", "关机", "--execute"],
        &["ac", "preset", "list", "--execute"],
        &["ac", "preset", "../A"],
        &[
            "ac",
            "batch",
            r#"[{"device":"West","property":"power","value":true,"execute":true}]"#,
        ],
        &[
            "ac",
            "batch",
            r#"[{"device":"West","property":"power","value":1}]"#,
        ],
        &[
            "ac",
            "batch",
            r#"[{"device":"West","property":"power","value":true,"before":null}]"#,
        ],
        &[
            "ac",
            "batch",
            r#"[{"device":"West","property":"power","value":true,"deviceKey":null}]"#,
        ],
        &[
            "ac",
            "batch",
            r#"[{"device":"West","property":"power","value":true,"value":false}]"#,
        ],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn ac_multi_receipt_is_bound_to_the_correct_device_and_readback() {
    let request = parse(&["ac", "One,Two", "关机", "--execute"]).unwrap().args;
    let mut reply = json!({"transport":"native_miio","localOnly":true,"route":"vrf_lan","count":2,
        "complete":true,"execute":true,"devices":[],"changes":[]});
    for (name, k) in [("One", "1"), ("Two", "2")] {
        reply["devices"].as_array_mut().unwrap().push(json!({"name":name,"power":false,"online":true,"transport":"native_miio","deviceKey":k.repeat(32)}));
        reply["changes"].as_array_mut().unwrap().push(json!({"device":name,"property":"power","value":false,"status":"verified","actual":false,
            "transport":"native_miio","readbackTransport":"native_miio","deviceKey":k.repeat(32)}));
    }
    assert!(climate::verify(&request, &reply).is_ok());
    for (ptr, bad) in [
        ("/changes/0/actual", json!(true)),
        ("/changes/1/device", json!("One")),
        ("/changes/1/deviceKey", json!("1".repeat(32))),
        ("/changes/0/readbackTransport", json!("ha_adapter")),
        ("/changes/1/status", json!("preview")),
        ("/changes/1", Value::Null),
    ] {
        let mut broken = reply.clone();
        *broken.pointer_mut(ptr).unwrap() = bad;
        assert!(matches!(
            climate::verify(&request, &broken),
            Err(Error::Unknown(_))
        ));
    }
}

#[tokio::test]
async fn ac_all_previews_only_real_bound_names_after_verified_roster() {
    struct Fake;
    impl Tools for Fake {
        fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
            assert_eq!(name, "mijia_climate");
            Box::pin(async move {
                let mut output = json!({"route":"vrf_lan","count":2,"complete":true,"localOnly":true,"execute":false,"transport":"native_miio",
                    "devices":[{"name":"West","deviceKey":"a".repeat(32),"online":true,"transport":"native_miio"},
                        {"name":"East","deviceKey":"b".repeat(32),"online":true,"transport":"native_miio"}]});
                if args != json!({}) {
                    assert_eq!(
                        args,
                        json!({"steps":[
                        {"device":"West","deviceKey":"a".repeat(32),"property":"power","value":false},
                        {"device":"East","deviceKey":"b".repeat(32),"property":"power","value":false}
                    ],"execute":false})
                    );
                    output["changes"] = args["steps"].clone();
                    for change in output["changes"].as_array_mut().unwrap() {
                        change["status"] = json!("preview");
                        change["transport"] = json!("native_miio");
                    }
                }
                Ok(output)
            })
        }
    }
    let report = parse(&["ac", "all", "关机"])
        .unwrap()
        .call(&Fake)
        .await
        .unwrap();
    assert_eq!(report["changes"].as_array().unwrap().len(), 2);
    let report = parse(&["ac", "East,West"])
        .unwrap()
        .call(&Fake)
        .await
        .unwrap();
    assert_eq!(report["devices"][0]["name"], "East");
}

#[test]
fn device_projections_and_capabilities_preserve_diagnostics() {
    let fields = parse(&["devices", "--fields", "name, online"])
        .unwrap()
        .fields
        .unwrap();
    for list in ["name,,online", "name,name", "unknown"] {
        assert!(parse(&["devices", "--fields", list]).is_err());
    }
    let data = json!({"count":1,"warnings":["issue"],"devices":[{"name":"Switcher","did":"id","error":"offline","online":false,
        "properties":[{"list":[{"value":0}],"limits":{"only":false}}]}]});
    assert_eq!(
        display::project_devices(&data, &fields).unwrap(),
        json!({"count":1,"warnings":["issue"],"devices":[{"name":"Switcher","error":"offline","online":false}]})
    );
    let view = display::compact(&data, &Task::Tool("mijia_control_capabilities"));
    assert_eq!(
        view["devices"][0]["properties"],
        data["devices"][0]["properties"]
    );
    assert_eq!(view["warnings"], json!(["issue"]));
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
async fn numeric_history_needs_no_device_detail_permission() {
    // TestTools only accepts a detail lookup for Studio/Sensor by name.
    let cmd = parse(&["history", "sensor", "2/1", "--days", "7"]).unwrap();
    assert_eq!(cmd.call(&TestTools(false)).await.unwrap()["complete"], true);
    for invalid in ["0/1", "2/0", "2/4294967296", "2/"] {
        let bad = parse(&["history", "sensor", invalid]).unwrap();
        assert!(bad.call(&TestTools(false)).await.is_err());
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
