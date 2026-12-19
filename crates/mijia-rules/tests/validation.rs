use mijia_rules::{
    text::{Context, parse},
    validation::{Variables, capabilities, edited_fields, structure, variable_issues},
};
use serde_json::{Value, json};

fn kinds(issues: &[mijia_rules::validation::Issue]) -> Vec<&'static str> {
    issues.iter().map(|issue| issue.kind).collect()
}

#[test]
fn condition_chains_and_event_sources() {
    let ctx = Context::empty("Rdemo".parse().unwrap());
    for (kind, port) in [
        ("logicAnd", "input0"),
        ("logicOr", "input1"),
        ("logicNot", "input"),
    ] {
        let text = format!(
            "load onLoad -> cond\nr range 10:00:00-14:00:00 -> logic.{port}\nlogic {kind} -> cond.condition\ncond condition"
        );
        let mut nodes = parse(&text, &ctx, &[]).unwrap().nodes;
        assert!(structure(&nodes).is_empty());
        nodes[2]["outputs"]["output"] = json!([]);
        assert_eq!(
            structure(&nodes).iter().map(|e| e.kind).collect::<Vec<_>>(),
            ["tr_wrong_target", "cond_no_condition"]
        );
    }
    let nodes = parse(
        "a onLoad -> x\nb onLoad -> x\nx delay 1s -> held\nheld last 1s",
        &ctx,
        &[],
    )
    .unwrap()
    .nodes;
    assert!(structure(&nodes).iter().all(|e| e.warning));
    assert_eq!(
        structure(&nodes).iter().map(|e| e.kind).collect::<Vec<_>>(),
        ["multiple_incoming", "event_to_status_last"]
    );
    let invalid = parse(
        "q vget $x = 1 -> | r.trigger\nr range 00:00:00-01:00:00",
        &ctx,
        &[],
    )
    .unwrap();
    assert_eq!(
        structure(&invalid.nodes)
            .iter()
            .map(|e| e.kind)
            .collect::<Vec<_>>(),
        ["output2_to_state", "state_has_incoming"]
    );
    let valid = parse("q vget $x = 1 -> | s\ns vset $x = \"1\"", &ctx, &[]).unwrap();
    assert!(structure(&valid.nodes).is_empty());
}

#[test]
fn comparisons_are_distinct_from_property_writes() {
    let devices = json!({"lamp":{"urn":"model","properties":[
        {"siid":2,"piid":1,"access":["read","write"],"dtype":"uint8","list":[{"value":2},{"value":5}]},
        {"siid":2,"piid":2,"access":["read"],"dtype":"uint8","range":{"min":2,"max":8,"step":2}}
    ],"actions":[{"siid":7,"aiid":3,"in":[{"piid":1,"dtype":"string"}]}]}});
    let devices = devices.as_object().unwrap();
    let mut node = json!({"id":"a","cfg":{"urn":"model"},"type":"deviceGet","props":{"did":"lamp","siid":2,"piid":1,"operator":"include","v1":[2,5]}});
    let check = |n: &Value| {
        capabilities(std::slice::from_ref(n), devices)
            .iter()
            .map(|e| e.kind)
            .collect::<Vec<_>>()
    };
    assert!(check(&node).is_empty());
    node["props"]["v1"] = json!([2, 3, 4]);
    assert_eq!(check(&node), ["enum_value", "enum_value"]);
    node["props"]["piid"] = json!(2);
    assert_eq!(check(&node), ["range_value"]);
    node["type"] = json!("deviceOutput");
    node["props"] = json!({"did":"lamp","siid":2,"piid":1,"value":2});
    assert!(check(&node).is_empty());
    node["props"] = json!({"did":"lamp","siid":7,"aiid":3,"ins":[{"piid":1,"value":"a"},{"piid":1,"value":"b"}]});
    assert_eq!(check(&node), ["duplicate_action_input"]);
    node["cfg"]["urn"] = json!("other");
    assert_eq!(check(&node), ["urn_mismatch"]);
}

#[test]
fn incomplete_inventory_and_missing_variables_are_explicit() {
    let ctx = Context::empty("Rdemo".parse().unwrap());
    let nodes = parse(
        "a set lost 2/1 = false\nb set lost 2/1 = true\nc vget $v = 1",
        &ctx,
        &[],
    )
    .unwrap()
    .nodes;
    let devices = json!({"lost":{"urn":"model","specError":"offline"}});
    let issues = capabilities(&nodes, devices.as_object().unwrap());
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].kind, "spec_unavailable");
    let mut facts = Variables::new();
    assert_eq!(
        variable_issues(&nodes, &facts)[0].kind,
        "variable_scope_unavailable"
    );
    facts.insert("global".into(), Default::default());
    assert_eq!(variable_issues(&nodes, &facts)[0].kind, "unknown_variable");
    facts
        .get_mut("global")
        .unwrap()
        .insert("v".into(), "string".into());
    assert_eq!(
        variable_issues(&nodes, &facts)[0].kind,
        "variable_type_mismatch"
    );
}

#[test]
fn variable_references_cannot_be_hidden_by_event_fields_or_partial_expressions() {
    let variables = Variables::from([(
        "global".to_owned(),
        [("x".to_owned(), "number".to_owned())].into(),
    )]);
    for node in [
        json!({"type":"varGet","props":{"eiid":1}}),
        json!({"type":"deviceGetSetVar","props":{"eiid":1}}),
        json!({"type":"varSetNumber","props":{"id":"x","scope":"global","elements":[{"type":"var","id":"x"}]}}),
    ] {
        assert_eq!(
            kinds(&variable_issues(&[node], &variables)),
            ["incomplete_variable_reference"]
        );
    }
    let event = json!({"type":"deviceInputSetVar","props":{"eiid":1,"arguments":[{"scope":"global","id":"x"}]}});
    assert!(variable_issues(&[event], &variables).is_empty());
}

#[test]
fn legacy_durations_only_block_edited_cards() {
    let nodes = |text: &str| serde_json::from_str::<Vec<Value>>(text).unwrap();
    let before = nodes(
        r#"[{"id":"held","type":"statusLast","props":{}},{"id":"wait","type":"delay","props":{"timeout":-1}}]"#,
    );
    assert!(!kinds(&structure(&before)).contains(&"invalid_duration"));
    assert!(edited_fields(&before, &before).is_empty());
    let added = nodes(
        r#"[{"id":"held","type":"statusLast","props":{}},{"id":"wait","type":"delay","props":{"timeout":-1}},
            {"id":"spin","type":"loop","props":{"interval":1e3}},{"id":"hold","type":"statusLast","props":{"timeout":1000.0}}]"#,
    );
    assert!(edited_fields(&before, &added).is_empty());
    let changed = nodes(
        r#"[{"id":"held","type":"statusLast","props":{"timeout":0}},{"id":"wait","type":"delay","props":{"timeout":1.5}},
            {"id":"spin","type":"loop","props":{"interval":0}}]"#,
    );
    assert_eq!(
        kinds(&edited_fields(&before, &changed)),
        ["invalid_duration"; 3]
    );
}

#[test]
fn unknown_alarm_types_pass_and_mixed_day_filters_fail() {
    let alarm = json!({"id":"a","type":"alarmClock","props":{"type":"countdown","seconds":5}});
    assert!(edited_fields(&[], &[alarm]).is_empty());
    let range = json!({"id":"r","type":"timeRange","props":{"start":{"hour":1,"minute":0,"second":0},
        "end":{"hour":2,"minute":0,"second":0},"filter":{"day":[1],"inHoliday":true}}});
    assert_eq!(kinds(&edited_fields(&[], &[range])), ["invalid_day_filter"]);
}

#[test]
fn numeric_identity_ignores_literal_form_and_hex_requires_hexadecimal_text() {
    let devices: Value = serde_json::from_str(
        r#"{"lamp":{"urn":"model","properties":[
        {"siid":2.0,"piid":1.0,"access":["read"],"dtype":"uint8","list":[{"value":5.0}]},
        {"siid":2,"piid":2,"access":["write"],"dtype":"hex"},
        {"siid":2,"piid":3,"access":["write"],"dtype":"uint8","range":{"min":0,"max":10,"step":1}}]}}"#,
    )
    .unwrap();
    let devices = devices.as_object().unwrap();
    let check = |kind: &str, props: Value| {
        kinds(&capabilities(
            &[json!({"id":"a","type":kind,"cfg":{"urn":"model"},"props":props})],
            devices,
        ))
    };
    assert!(
        check(
            "deviceGet",
            json!({"did":"lamp","siid":2,"piid":1,"operator":"include","v1":[5]})
        )
        .is_empty()
    );
    assert!(
        check(
            "deviceOutput",
            json!({"did":"lamp","siid":2,"piid":2,"value":"Ff0033"})
        )
        .is_empty()
    );
    for value in [json!(3), json!(""), json!("0x03"), json!("GG")] {
        assert_eq!(
            check(
                "deviceOutput",
                json!({"did":"lamp","siid":2,"piid":2,"value":value})
            ),
            ["action_input_type"]
        );
    }
    assert_eq!(
        check(
            "deviceOutput",
            json!({"did":"lamp","siid":2,"piid":2,"id":"var","scope":"global","dtype":"hex"})
        ),
        ["dtype_mismatch"]
    );
    let dynamic = serde_json::from_str(
        r#"{"did":"lamp","siid":2,"piid":3,"id":"v","scope":"global","dtype":"number","min":0.0,"max":10,"step":1.0}"#,
    )
    .unwrap();
    assert!(check("deviceOutput", dynamic).is_empty());
}
