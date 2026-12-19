use mijia_rules::{
    text::{Context, capability_aliases, capability_matches, parse, render},
    validation::capabilities,
};
use serde_json::{Value, json};

fn context() -> Context {
    let mut ctx = Context::empty("Rdemo".parse().unwrap());
    let brightness = json!({"siid":2,"piid":8,"serviceName":"light","name":"brightness","desc":"Light-Brightness","access":["read","write","notify"],"dtype":"uint8","unit":"percentage","range":{"min":1,"max":100,"step":1}});
    let lamp = json!({
        "did":"00012","name":"主灯","aliases":["主卧吸顶灯","睡眠 灯"],"roomName":"主卧","urn":"urn:test:light","found":true,
        "properties":[
          {"siid":2,"piid":7,"name":"on","serviceName":"light","access":["read","write","notify"],"dtype":"bool"},
          brightness,
          {"siid":2,"piid":9,"name":"mode","serviceName":"light","access":["read","write","notify"],"dtype":"uint8","list":[{"value":17,"description":"Auto"},{"value":52,"description":"睡眠"}]},
          {"siid":7,"piid":2,"name":"target-temperature","serviceName":"air-conditioner","access":["read","write"],"dtype":"float","unit":"celsius","range":{"min":16,"max":30,"step":0.5}},
          {"siid":8,"piid":2,"name":"temperature","serviceName":"environment","access":["read"],"dtype":"float","unit":"celsius"},
          {"siid":5,"piid":1,"name":"color-temperature","serviceName":"light","access":["write"],"dtype":"uint16","unit":"kelvin","range":{"min":2700,"max":6500,"step":100}}
        ],
        "events":[{"siid":9,"eiid":6,"serviceName":"button","name":"double-click","arguments":[]}],
        "actions":[
            {"siid":2,"piid":7,"name":"play-text","type":"prop"},
            {"siid":4,"aiid":8,"serviceName":"voice","name":"play-text","type":"action","in":[
                {"siid":4,"piid":18,"name":"text","dtype":"string"},
                {"siid":4,"piid":12,"name":"volume","dtype":"uint8","range":{"min":0,"max":100,"step":5},"unit":"percentage"}
            ]},
            {"siid":4,"aiid":9,"name":"pause","type":"action","in":[]}
        ]
    });
    ctx.devices.insert("00012".into(), lamp);
    ctx.devices.insert(
        "lamp2".into(),
        json!({"name":"主灯","aliases":["00012"],"roomName":"客厅"}),
    );
    ctx
}

#[test]
fn name_alias_and_room_match_exactly_before_resolving_any_field() {
    let mut ctx = context();
    assert_eq!(ctx.resolve("00012").unwrap(), "00012");
    assert_eq!(ctx.resolve("主卧/主灯").unwrap(), "00012");
    assert_eq!(ctx.resolve("客厅/主灯").unwrap(), "lamp2");
    assert_eq!(ctx.resolve("\"主卧/睡眠 灯\"").unwrap(), "00012");
    assert!(ctx.resolve("主灯").is_err());
    assert!(parse("a set 主灯 开关 = 开", &ctx, &[]).is_err());
    assert!(parse("a set 主卧/主 开关 = 开", &ctx, &[]).is_err());
    ctx.devices.get_mut("lamp2").unwrap()["aliases"] = json!(["主卧吸顶灯"]);
    assert!(ctx.resolve("主卧吸顶灯").is_err());
    assert_eq!(ctx.resolve("主卧/主卧吸顶灯").unwrap(), "00012");
}

#[test]
fn named_properties_convert_types_and_round_trip_as_numeric_addresses() {
    let ctx = context();
    let text = "a set 主卧吸顶灯 开关 = 开\nb set 主卧吸顶灯 亮度 = 30%\nc in 主卧/主灯 开关 = 关 preload\nd set 00012 目标温度 = 23.5℃\ne get 主卧/主灯 室温 between 18°C 28°C\nf set 主卧吸顶灯 色温 = 4000K\ng getvar 主卧吸顶灯 light/亮度 $R.val\nh set 主卧/主灯 2/亮度 = 20％";
    let nodes = parse(text, &ctx, &[]).unwrap().nodes;
    assert_eq!(
        nodes[0]["props"],
        json!({"did":"00012","siid":2,"piid":7,"value":true})
    );
    assert_eq!(nodes[1]["props"]["value"], 30);
    assert_eq!(nodes[2]["props"]["v1"], false);
    assert_eq!(nodes[2]["props"]["preload"], true);
    assert_eq!(nodes[3]["props"]["value"], 23.5);
    assert_eq!(nodes[4]["props"]["siid"], 8);
    assert_eq!(nodes[4]["props"]["v2"], 28);
    assert_eq!(nodes[5]["props"]["value"], 4000);
    assert_eq!(nodes[6]["props"]["id"], "val");
    assert_eq!(nodes[7]["props"]["value"], 20);
    assert_eq!(capabilities(&nodes, &ctx.devices), []);
    let exported = render(&nodes, &ctx).unwrap();
    assert!(exported.contains("a set 00012 2/7 = true"));
    assert_eq!(parse(&exported, &ctx, &[]).unwrap().nodes, nodes);
}

#[test]
fn properties_and_actions_are_never_selected_by_first_match() {
    let mut ctx = context();
    let dev = ctx.devices.get_mut("00012").unwrap();
    let mut other = dev["properties"][1].clone();
    other["siid"] = json!(3);
    other["serviceName"] = json!("night-light");
    dev["properties"].as_array_mut().unwrap().push(other);
    let mut other = dev["actions"][1].clone();
    other["siid"] = json!(12);
    dev["actions"].as_array_mut().unwrap().push(other);
    for bad in ["a set 主卧吸顶灯 亮度 = 20%", "a do 主卧吸顶灯 播报 []"] {
        let err = parse(bad, &ctx, &[]).unwrap_err();
        assert!(err.message.contains("多个候选"));
    }
    let nodes=parse("a set 主卧吸顶灯 night_light/亮度 = 40%\nb do 主卧吸顶灯 4/播报 [{\"piid\":18,\"value\":\"hello\"},{\"piid\":12,\"value\":20}]",&ctx,&[]).unwrap().nodes;
    assert_eq!(nodes[0]["props"]["siid"], 3);
    assert_eq!(nodes[1]["props"]["siid"], 4);
}

#[test]
fn identifiers_and_units_fail_closed() {
    let mut ctx = context();
    for bad in [
        "a set 主卧吸顶灯 亮度 = 30°C",
        "a set 主卧吸顶灯 色温 = 40%",
        "a set 主卧吸顶灯 色温 = 4001K",
        "a set 主卧吸顶灯 亮度 = 0%",
        "a set 主卧吸顶灯 亮度 = 101%",
        "a set 主卧吸顶灯 亮度 = 12.5%",
        "a set 主卧吸顶灯 亮度 = 开",
        "a set 主卧吸顶灯 目标温度 = 22.7℃",
        "a set 主卧吸顶灯 温度 = 24℃",
        "a in 主卧吸顶灯 温度 > 24℃",
        "a in 主卧吸顶灯 亮度",
        "a do 主卧吸顶灯 双击",
        "a do 主卧吸顶灯 亮度",
        "a set 主卧吸顶灯 不存在 = 2",
    ] {
        assert!(parse(bad, &ctx, &[]).is_err(), "{bad}");
    }
    ctx.devices.get_mut("00012").unwrap()["properties"][1]["unit"] = Value::Null;
    assert!(parse("a set 主卧吸顶灯 亮度 = 10%", &ctx, &[]).is_err());
    assert!(parse("a set 主卧吸顶灯 2/8 = 10", &ctx, &[]).is_ok());
}

#[test]
fn enum_names_use_declared_values_including_membership_filters() {
    let mut ctx = context();
    let nodes=parse("a set 主卧吸顶灯 模式 = 自动\nb get 主卧吸顶灯 模式 = 睡眠\nc in 主卧吸顶灯 模式 include [\"自动\",52]",&ctx,&[]).unwrap().nodes;
    assert_eq!(nodes[0]["props"]["value"], 17);
    assert_eq!(nodes[1]["props"]["operator"], "include");
    assert_eq!(nodes[1]["props"]["v1"], json!([52]));
    assert_eq!(nodes[2]["props"]["v1"], json!([17, 52]));
    assert_eq!(capabilities(&nodes, &ctx.devices), []);
    assert!(parse("a set 主卧吸顶灯 模式 = 制冷", &ctx, &[]).is_err());
    ctx.devices.get_mut("00012").unwrap()["properties"][2]["list"]
        .as_array_mut()
        .unwrap()
        .push(json!({"description":"自动","value":88}));
    assert!(parse("a set 主卧吸顶灯 模式 = 自动", &ctx, &[]).is_err());
    assert!(parse("a set 主卧吸顶灯 2/9 = 17", &ctx, &[]).is_ok());
}

#[test]
fn actions_and_events_use_exact_ids_and_input_order() {
    let ctx = context();
    let nodes = parse(
        r#"a in 主卧吸顶灯 双击 preload -> b
b do 主卧吸顶灯 播报 {"音量":"30%","文本":"开"}
c do 主卧吸顶灯 暂停"#,
        &ctx,
        &[],
    )
    .unwrap()
    .nodes;
    assert_eq!(nodes[0]["props"]["eiid"], 6);
    assert_eq!(nodes[1]["props"]["aiid"], 8);
    assert_eq!(
        nodes[1]["props"]["ins"],
        json!([{"piid":18,"value":"开"},{"piid":12,"value":30}])
    );
    assert_eq!(nodes[2]["props"]["ins"], json!([]));
    assert_eq!(capabilities(&nodes, &ctx.devices), []);
    let exported = render(&nodes, &ctx).unwrap();
    assert_eq!(parse(&exported, &ctx, &[]).unwrap().nodes, nodes);
    for args in [
        "",
        r#"{"文本":"ok"}"#,
        r#"{"音量":"32%","文本":"ok"}"#,
        r#"{"音量":30,"文本":"ok","文本":"other"}"#,
        r#"{"音量":30,"文本":"ok","text":"other"}"#,
        r#"{"音量":30,"内容":"ok"}"#,
    ] {
        assert!(
            parse(&format!("b do 主卧吸顶灯 播报 {args}"), &ctx, &[]).is_err(),
            "{args}"
        );
    }
}

#[test]
fn capability_matches_urn_and_qualified_tokens_without_substring_guessing() {
    let prop = json!({"siid":2,"piid":5,"serviceName":"air-conditioner","name":"target-temperature","desc":"Air Conditioner-Target Temperature"});
    for token in [
        "目标温度",
        "target_temperature",
        "Air Conditioner-Target Temperature",
        "AIR_CONDITIONER/设定温度",
        "2/5",
    ] {
        assert!(capability_matches(&prop, token), "{token}");
    }
    for token in ["室温", "temperature", "3/目标温度", "2/6", "温度", ""] {
        assert!(!capability_matches(&prop, token), "{token}");
    }
    assert!(capability_aliases(&json!({"name":"on","dtype":"bool"})).contains(&"开关".to_owned()));
    assert!(!capability_matches(
        &json!({"name":"power","dtype":"float"}),
        "开关"
    ));
    assert!(capability_matches(
        &json!({"propertyUrn":"urn:miot-spec-v2:property:brightness:0000000D"}),
        "亮度"
    ));
}

#[test]
fn tts_uses_the_declared_text_argument_and_never_chooses_a_first_match() {
    let mut ctx = context();
    let dev = ctx.devices.get_mut("00012").unwrap();
    dev["properties"][1]["name"] = json!("volume");
    dev["actions"][1]["in"] = json!([{"piid":21,"name":"text","dtype":"string"}]);
    let text = r#"@tts msg 主卧吸顶灯 volume=30% text="测试""#;
    let nodes = parse(text, &ctx, &[]).unwrap().nodes;
    assert_eq!(
        nodes[3]["props"]["ins"],
        json!([{"piid":21,"value":"测试"}])
    );
    let dev = ctx.devices.get_mut("00012").unwrap();
    let mut second = dev["actions"][1].clone();
    second["siid"] = json!(17);
    dev["actions"].as_array_mut().unwrap().push(second);
    assert!(parse(text, &ctx, &[]).is_err());
    let dev = ctx.devices.get_mut("00012").unwrap();
    dev["actions"].as_array_mut().unwrap().pop();
    dev["actions"][1]["in"] = json!([]);
    assert!(parse(text, &ctx, &[]).is_err());
}

#[test]
fn duration_units_convert_without_rounding_and_enum_synonyms_do_not_shadow() {
    let mut ctx = context();
    let dev = ctx.devices.get_mut("00012").unwrap();
    dev["properties"].as_array_mut().unwrap().push(json!({
        "name":"no-motion-duration","siid":8,"piid":99,"access":["read"],"dtype":"uint16","unit":"second"
    }));
    dev["properties"][2]["list"] =
        json!([{"value":2,"description":"on"},{"value":5,"description":"open"}]);
    let result = parse("a get 00012 无人移动时长 > 3分钟", &ctx, &[]).unwrap();
    assert_eq!(result.nodes[0]["props"]["v1"], 180);
    assert!(parse("a get 00012 无人移动时长 > 1500ms", &ctx, &[]).is_err());
    assert!(parse("a set 00012 模式 = 打开", &ctx, &[]).is_err());
    assert_eq!(
        capability_aliases(&ctx.devices["00012"]["properties"][1])[0],
        "亮度"
    );
}

#[test]
fn plural_units_and_presence_descriptions_use_declared_codes() {
    let mut ctx = context();
    let properties = ctx.devices.get_mut("00012").unwrap()["properties"]
        .as_array_mut()
        .unwrap();
    properties.extend([
        json!({"name":"no-motion-duration","siid":7,"piid":20,"access":["notify"],"dtype":"uint16","unit":"minutes","list":[{"value":44,"description":"2 Minutes"},{"value":97,"description":"5 Minutes"}]}),
        json!({"name":"occupancy-status","siid":8,"piid":12,"access":["read"],"dtype":"uint8","list":[{"value":9,"description":"No One"},{"value":4,"description":"Has One"}]}),
        json!({"name":"no-one-determine-time","siid":8,"piid":40,"access":["write"],"dtype":"uint16","unit":"seconds"})
    ]);
    let text = "a in 00012 无人移动时长 = 120秒\nb get 00012 人体存在 = 有人\nc set 00012 无人判定时间 = 3分钟\nd set 00012 电源 = 开\ne set 00012 明暗 = 35%";
    let nodes = parse(text, &ctx, &[]).unwrap().nodes;
    assert_eq!(nodes[0]["props"]["v1"], json!([44]));
    assert_eq!(nodes[1]["props"]["v1"], json!([4]));
    assert_eq!(nodes[2]["props"]["value"], 180);
    assert_eq!(nodes[3]["props"]["value"], true);
    assert_eq!(nodes[4]["props"]["value"], 35);
    assert!(parse("a in 00012 无人移动时长 = 3分钟", &ctx, &[]).is_err());
    assert!(parse("a get 00012 人体存在 = 离线", &ctx, &[]).is_err());
    assert_eq!(capabilities(&nodes, &ctx.devices), []);
}
