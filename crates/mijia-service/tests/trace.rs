//! Test the trace contract with synthetic in-memory reads only.
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use mijia_rules::{nodes::lookup, revision::Revisions};
use mijia_service::{
    Error,
    inventory::Inventory,
    ports::*,
    trace::{trace, variables},
};
use serde_json::{Value, json};

const NOW: u64 = 1_767_268_800_000; // Thursday, 20:00 China time.

#[derive(Default)]
struct Fake {
    nodes: Vec<Value>,
    log: Option<String>,
    requested: Mutex<Vec<Value>>,
}

impl Fake {
    fn inventory(self: &Arc<Self>) -> Inventory {
        Inventory::new(
            Lease {
                hub: self.clone(),
                generation: 1,
            },
            self.clone(),
            self.clone(),
        )
    }
}

impl Clock for Fake {
    fn millis(&self) -> u64 {
        NOW
    }
}
impl Models for Fake {
    fn definition(&self, _: String) -> Operation<'_, Arc<Value>> {
        panic!("must reuse snapshot")
    }
}
impl Hub for Fake {
    fn is_connected(&self) -> bool {
        true
    }
    fn close(&self) -> Operation<'_, ()> {
        panic!("no disconnect")
    }
    fn write(&self, _: WriteMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        panic!("no writes")
    }
}
impl HubReader for Fake {
    fn read(&self, m: ReadMethod, args: Value, _: Duration) -> Operation<'_, Value> {
        Box::pin(async move {
            self.requested.lock().unwrap().push(args.clone());
            match m {
                ReadMethod::GetGraphList => {
                    Ok(json!([{"id":"test","enable":true,"userData":{"name":"Demo"}}]))
                }
                ReadMethod::GetGraph => Ok(json!({"id":args["id"],"nodes":self.nodes})),
                ReadMethod::GetLog => self
                    .log
                    .as_ref()
                    .map(|v| json!(v))
                    .ok_or(Error::Disconnected),
                ReadMethod::GetVarValue => Ok(match args["id"].as_str().unwrap() {
                    "abc" => json!({"id":"abc","scope":"global","value":0}),
                    "unknown" => return Err(Error::Unavailable("private scope error")),
                    "wrong" => json!({"id":"not_requested","value":"must not return"}),
                    "wrongScope" => json!({"scope":"other","value":"must not return"}),
                    "empty" => json!({"value":""}),
                    "big" => json!({"value":"#".repeat(5000)}),
                    "zero" => json!({"value":0}),
                    _ => panic!("unexpected variable lookup"),
                }),
                _ => panic!("unexpected read {m:?}"),
            }
        })
    }
}

fn node(id: &str, kind: &str, fields: Value) -> Value {
    let mut value = lookup(kind).unwrap().template(id);
    value["props"] = fields;
    value
}

fn by_id<'a>(rows: &'a Value, id: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["nodeId"] == id || r["id"] == id)
        .unwrap()
}

fn sample(nodes: Vec<Value>, log: Option<String>) -> Inventory {
    Arc::new(Fake {
        nodes,
        log,
        ..Default::default()
    })
    .inventory()
}

#[tokio::test]
async fn only_referenced_variables_are_read_once_and_errors_are_isolated() {
    let fake = Arc::new(Fake::default());
    let inv = fake.inventory();
    let nodes = [
        node("a", "varGet", json!({"id":"abc","scope":"global"})),
        node(
            "b",
            "varSetString",
            json!({"id":"empty","scope":"Rtest","elements":[{"type":"var","id":"abc","scope":"global"}]}),
        ),
        node(
            "c",
            "deviceOutput",
            json!({"aiid":5,"ins":[{"id":"wrong","scope":"global"},{"id":"unknown","scope":"Rtest"}]}),
        ),
        node(
            "d",
            "deviceInputSetVar",
            json!({"eiid":3,"arguments":[{"id":"wrongScope","scope":"Rtest"}]}),
        ),
        node("e", "varChange", json!({"id":"big","scope":"Rtest"})),
    ];
    let data = variables(&inv, &nodes).await.unwrap();
    assert_eq!(data["complete"], false);
    assert_eq!(fake.requested.lock().unwrap().len(), 6);
    assert_eq!(by_id(&data["variables"], "empty")["value"], "");
    assert_eq!(by_id(&data["variables"], "abc")["value"], 0);
    for id in ["wrong", "wrongScope", "big", "unknown"] {
        let item = by_id(&data["variables"], id);
        assert!(item["error"].is_string() && item.get("value").is_none());
    }
    assert!(!data.to_string().contains("must not return"));
    assert!(!data.to_string().contains("private scope error"));
}

#[tokio::test]
async fn logged_unmet_route_is_distinct_from_the_present_trigger_state() {
    let mut start = node(
        "source.old",
        "deviceInput",
        json!({"did":"lamp","siid":2,"piid":1,"operator":"=","v1":false}),
    );
    start["outputs"]["output"] = json!(["both.input0"]);
    let mut variable = node(
        "count",
        "varChange",
        json!({"scope":"global","id":"abc","operator":"between","v1":0,"v2":3}),
    );
    variable["outputs"]["output"] = json!(["both.input1"]);
    let mut gate = node("test.old", "condition", json!({}));
    gate["outputs"]["met"] = json!(["yes.input"]);
    gate["outputs"]["unmet"] = json!(["no.input"]);
    let mut both = node("both", "logicAnd", json!({}));
    both["outputs"]["output"] = json!(["test.old.condition"]);
    let nodes = vec![
        gate,
        both,
        start,
        variable,
        node("no", "delay", json!({})),
        node("yes", "delay", json!({})),
    ];
    let hash = Revisions::of(&nodes).unwrap().hash;
    let log = format!(
        "3|{NOW}|l|test|test.old.unmet|no.input|sensitive\n3|{}|i|test|test.old|private\n3|{}|i|another|source.old|private\n3|{}|i|test|yes|success\n3|{}|i|test|no|success",
        NOW - 1,
        NOW - 23,
        NOW + 1,
        NOW - 60001
    );
    let inv = sample(nodes, Some(log));
    let mut snapshot = json!({"graphHash":hash,"devices":[{"did":"lamp","properties":[{"siid":2,"piid":1,"value":false,"stale":false,"source":"local"}]}],
        "variables":[{"scope":"global","id":"abc","value":0}]});
    let args = json!({"id":"test","minutes":1});
    let run = trace(&inv, &args, NOW, &snapshot).await.unwrap();
    assert_eq!(run["complete"], true);
    assert!(!run.to_string().contains("sensitive") && !run.to_string().contains("private"));
    assert_eq!(run["history"]["total"], 2);
    assert_eq!(run["history"]["events"][0]["at"], NOW - 1);
    assert_eq!(run["history"]["events"][1]["fromPort"], "unmet");
    assert_eq!(run["history"]["events"][1]["toNode"], "no");
    assert_eq!(
        run["history"]["branchEvidence"],
        json!([{"nodeId":"test.old","fromPort":"unmet","loggedLinks":1,"lastAt":NOW}])
    );
    assert_eq!(
        by_id(&run["current"]["conditions"], "test.old")["branchIfTriggered"],
        "met"
    );
    assert_eq!(run["current"]["blockingCards"], json!([]));
    snapshot["variables"][0]["value"] = json!(10);
    let run = trace(
        &inv,
        &json!({"id":"test","minutes":1,"limit":1}),
        NOW,
        &snapshot,
    )
    .await
    .unwrap();
    assert_eq!(run["history"]["truncated"], true);
    assert_eq!(run["history"]["events"][0]["at"], NOW);
    assert_eq!(run["current"]["blockingCards"], json!(["test.old"]));
    snapshot["graphHash"] = json!("wrong");
    assert!(matches!(
        trace(&inv, &args, NOW, &snapshot).await,
        Err(Error::Conflict(_))
    ));
}

#[tokio::test]
async fn missing_and_untrusted_inputs_do_not_claim_a_negative_branch() {
    let mut n = node(
        "check",
        "deviceGet",
        json!({"did":"lamp","siid":2,"piid":1,"operator":"include","v1":[0,2]}),
    );
    n["outputs"]["output"] = json!(["action.trigger"]);
    let action = node(
        "action",
        "deviceOutput",
        json!({"did":"lamp","siid":2,"piid":1,"value":0}),
    );
    let inv = sample(vec![n, action], None);
    for (offline, property, reason) in [
        (true, json!({"siid":2,"piid":1,"value":1}), "device_offline"),
        (
            false,
            json!({"siid":2,"piid":1,"value":1,"stale":true}),
            "stale_property",
        ),
        (
            false,
            json!({"siid":2,"piid":1,"error":"not_readable"}),
            "not_readable",
        ),
        (
            false,
            json!({"siid":2,"piid":1,"value":false}),
            "type_mismatch",
        ),
        (false, json!({"siid":2,"piid":1}), "missing_value"),
    ] {
        let input = json!({"devices":[{"did":"lamp","online":!offline,"properties":[property]}]});
        let run = trace(&inv, &json!({"id":"test"}), NOW, &input)
            .await
            .unwrap();
        assert_eq!(run["complete"], false);
        assert_eq!(run["history"]["available"], false);
        let condition = &run["current"]["conditions"][0];
        assert!(condition["met"].is_null());
        assert_eq!(condition["reason"], reason);
        assert_eq!(run["current"]["blockingCards"], json!([]));
        assert!(condition.get("branchIfQueried").is_none());
    }
    let input = json!({"devices":[{"did":"lamp","properties":[{"siid":2,"piid":1,"value":1}]}]});
    let run = trace(&inv, &json!({"id":"test"}), NOW, &input)
        .await
        .unwrap();
    assert_eq!(run["current"]["blockingCards"], json!(["check"]));
    assert_eq!(run["current"]["comparisons"][0]["matches"], false);
}

#[tokio::test]
async fn output_receipt_does_not_establish_physical_or_historical_state() {
    let data =
        json!({"did":"lamp","siid":2,"piid":1,"dtype":"boolean","id":"zero","scope":"Rtest"});
    let set = node("out", "deviceOutput", data.clone());
    let captured = node("capture", "deviceGetSetVar", data);
    let inv = sample(
        vec![set, captured],
        Some(format!(
            "3|{}|i|test|out|success\n3|{NOW}|i|test|removed|secret",
            NOW - 1
        )),
    );
    let input = json!({"variables":[{"scope":"Rtest","id":"zero","value":0}],"devices":[{"did":"lamp","properties":[{"siid":2,"piid":1,"value":false,"observedAt":NOW-20}]}]});
    let run = trace(&inv, &json!({"id":"test"}), NOW, &input)
        .await
        .unwrap();
    assert_eq!(run["history"]["skipped"], 1);
    assert_eq!(run["complete"], false);
    let outputs = &run["current"]["comparisons"];
    assert_eq!(by_id(outputs, "out")["matches"], true);
    assert_eq!(by_id(outputs, "out")["sampleAfterReceipt"], false);
    assert_eq!(by_id(outputs, "capture")["matches"], true);
    assert!(!run.to_string().contains("secret"));
}

#[tokio::test]
async fn midnight_calendar_and_logic_cycles_do_not_invent_an_execution() {
    let range = json!({"start":{"hour":19,"minute":0,"second":0},"end":{"hour":2,"minute":0,"second":0},"filter":{"day":[4]}});
    let night = node("night", "timeRange", range.clone());
    let mut holiday = node("holiday", "timeRange", range);
    holiday["props"]["filter"] = json!({"inHoliday":true});
    let mut cyclic = node("cyclic", "logicNot", json!({}));
    cyclic["outputs"]["output"] = json!(["cyclic.input"]);
    let inv = sample(vec![night, holiday, cyclic], Some(String::new()));
    for (t, expected) in [
        (NOW, true),
        (NOW + 5 * 3600000, true),
        (NOW + 6 * 3600000, false),
    ] {
        let run = trace(&inv, &json!({"id":"test"}), t, &json!({}))
            .await
            .unwrap();
        let checks = &run["current"]["conditions"];
        assert_eq!(by_id(checks, "night")["met"], expected);
        assert_eq!(by_id(checks, "cyclic")["met"], Value::Null);
        assert_eq!(
            by_id(checks, "holiday")["reason"],
            "holiday_calendar_unavailable"
        );
        assert_eq!(run["history"]["total"], 0);
    }
    for args in [
        json!({"id":"test","minutes":0}),
        json!({"id":"test","limit":501}),
        json!({"id":"test","minutes":10081}),
        json!({"id":"test","limit":null}),
    ] {
        assert!(trace(&inv, &args, NOW, &json!({})).await.is_err());
    }
}

#[tokio::test]
async fn redact_sensitive_slots_and_preserve_identity_checks() {
    let sensitive = node(
        "a",
        "varGet",
        json!({"scope":"global","id":"passcode","operator":"=","v1":123}),
    );
    let fake = Arc::new(Fake {
        nodes: vec![sensitive],
        log: Some(String::new()),
        ..Default::default()
    });
    let inv = fake.inventory();
    let vars = variables(&inv, &fake.nodes).await.unwrap();
    assert!(fake.requested.lock().unwrap().is_empty());
    assert_eq!(vars["variables"][0]["error"], "redacted");
    let input =
        json!({"graphId":"test","variables":[{"scope":"global","id":"passcode","value":123}]});
    let result = trace(&inv, &json!({"id":"test"}), NOW, &input)
        .await
        .unwrap();
    assert_eq!(result["current"]["conditions"][0]["reason"], "redacted");
    assert!(result["current"]["conditions"][0].get("actual").is_none());
    let other = json!({"graphId":"another"});
    assert!(matches!(
        trace(&inv, &json!({"id":"test"}), NOW, &other).await,
        Err(Error::Conflict(_))
    ));
}

#[tokio::test]
async fn distinguish_changed_urn_and_unknown_property_from_a_condition_failure() {
    let check = node(
        "a",
        "deviceGet",
        json!({"did":"sensor","siid":2,"piid":1,"operator":"=","v1":true}),
    );
    let inv = sample(vec![check], Some(String::new()));
    for (device, reason) in [
        (
            json!({"did":"sensor","error":"rule_urn_mismatch"}),
            "urn_mismatch",
        ),
        (
            json!({"did":"sensor","properties":[{"name":"2/1","error":"unknown_property"}]}),
            "unknown_property",
        ),
        (
            json!({"did":"sensor","properties":[{"did":"other","siid":2,"piid":1,"value":1}]}),
            "property_target_mismatch",
        ),
        (
            json!({"did":"sensor","properties":[{"siid":2,"piid":1,"value":1,"error":"timeout"}]}),
            "timeout",
        ),
        (
            json!({"did":"sensor","properties":[{"siid":2,"piid":1,"value":1,"name":"secret"}]}),
            "redacted",
        ),
    ] {
        let result = trace(
            &inv,
            &json!({"id":"test"}),
            NOW,
            &json!({"devices":[device],"complete":false}),
        )
        .await
        .unwrap();
        let check = &result["current"]["conditions"][0];
        assert_eq!(check["reason"], reason);
        assert!(check["met"].is_null());
        assert!(check.get("actual").is_none());
        assert_eq!(result["current"]["blockingCards"], json!([]));
    }
}

#[tokio::test]
async fn reverse_chain_uses_boolean_state_ports_only_and_detects_ambiguous_input() {
    let mut start = node(
        "a",
        "varChange",
        json!({"scope":"global","id":"zero","operator":"=","v1":0}),
    );
    start["outputs"]["output"] = json!(["neg.input", "ambiguous.input"]);
    let mut neg = node("neg", "logicNot", json!({}));
    neg["outputs"]["output"] = json!(["any.input0", "ambiguous.input"]);
    let mut alt = node(
        "b",
        "varChange",
        json!({"scope":"global","id":"zero","operator":">","v1":0}),
    );
    alt["outputs"]["output"] = json!(["any.input1"]);
    let mut any = node("any", "logicOr", json!({}));
    any["outputs"]["output"] = json!(["check.condition"]);
    let inv = sample(
        vec![
            node("check", "condition", json!({})),
            any,
            neg,
            alt,
            start,
            node("ambiguous", "logicNot", json!({})),
        ],
        Some(String::new()),
    );
    let run = trace(
        &inv,
        &json!({"id":"test"}),
        NOW,
        &json!({"variables":[{"scope":"global","id":"zero","value":0}]}),
    )
    .await
    .unwrap();
    let checks = &run["current"]["conditions"];
    assert_eq!(by_id(checks, "check")["branchIfTriggered"], "unmet");
    assert_eq!(
        by_id(checks, "ambiguous")["reason"],
        "missing_or_ambiguous_input"
    );
    assert!(by_id(checks, "ambiguous")["met"].is_null());
}
