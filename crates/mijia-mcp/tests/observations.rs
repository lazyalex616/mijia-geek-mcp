#[allow(dead_code)]
mod support;
use mijia_mcp::tools::Operations;
use mijia_service::{
    ports::{HubIdentity, Operation},
    telemetry::Reader,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
struct Local(AtomicUsize);
impl Reader for Local {
    fn identity(&self) -> HubIdentity {
        HubIdentity([7; 32])
    }
    fn fetch(&self, request: Value) -> Operation<'_, Value> {
        Box::pin(async move {
            match request["op"].as_str().unwrap() {
                "read" => {
                    let n = self.0.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    let mut rows = request["items"].as_array().unwrap().clone();
                    assert!(rows.len() <= 2);
                    rows.reverse();
                    for row in &mut rows {
                        assert_eq!(row["did"], "lamp");
                        row["source"] = json!("hub");
                        row["value"] = if row["piid"] == 1 {
                            json!(n != 0)
                        } else {
                            json!(34)
                        };
                    }
                    Ok(json!({"items":rows}))
                }
                "routes" => Ok(
                    json!({"connected":true,"devices":[{"did":"lamp","hubRead":true,"hubPush":true,"haProperties":2}]}),
                ),
                _ => panic!("unexpected command"),
            }
        })
    }
}

async fn setup(bound: bool) -> (Arc<Operations>, Arc<Local>, Arc<support::Fake>) {
    let (ops, peer) = support::isolated(bound);
    peer.replace_devices(json!({"devList":{"lamp":{"name":"主灯","roomName":"客厅","urn":"urn:test:light","online":true,"model":"test.light.v1"}}}));
    let reader = Arc::new(Local::default());
    let ops = Arc::new(
        Arc::into_inner(ops)
            .unwrap()
            .with_reader(Some(reader.clone())),
    );
    call(&ops, "auth", json!({"passcode":"0".repeat(6)})).await;
    (ops, reader, peer)
}
async fn call(ops: &Operations, name: &str, args: Value) -> Value {
    let r = ops.invoke(&format!("mijia_{name}"), args).await;
    assert_ne!(r.is_error, Some(true));
    r.structured_content.unwrap()
}
#[tokio::test]
async fn coalesces_lookups_and_keeps_the_requested_order() {
    let (ops, reader, peer) = setup(true).await;
    let args = json!({"device":"客厅/主灯","properties":["亮度","开关","亮度","无效属性"]});
    let (a, b) = tokio::join!(
        call(&ops, "get_properties", args.clone()),
        call(&ops, "get_properties", args.clone())
    );
    for result in [a, b] {
        assert_eq!(result["summary"]["failed"], 1);
        assert_eq!(result["complete"], false);
        let row = &result["devices"][0]["properties"];
        assert_eq!(row[0]["value"], 34);
        assert_eq!(row[1]["value"], false);
        assert_eq!(row[2]["value"], 34);
        assert!(row[3]["error"].is_string());
    }
    assert_eq!(reader.0.load(Ordering::SeqCst), 1);
    let cached = call(&ops, "get_properties", args).await;
    assert_eq!(cached["summary"]["cached"], 3);
    assert!(peer.writes().is_empty());
}
#[tokio::test]
async fn tools_work_together_without_modifying_automations() {
    let (ops, _, peer) = setup(true).await;
    let source = call(&ops, "get_data_sources", json!({})).await;
    assert_eq!(source["localReadDevices"], 1);
    assert_eq!(source["cloudReads"], false);
    let first = call(
        &ops,
        "snapshot",
        json!({"room":"客厅","variableScope":"global"}),
    )
    .await;
    assert_eq!(first["variables"][0]["id"], "test");
    let next = call(
        &ops,
        "snapshot",
        json!({"refresh":true,"variableScope":"global"}),
    )
    .await;
    let diff = call(
        &ops,
        "compare_snapshot",
        json!({"before":first["snapshotId"],"after":next["snapshotId"]}),
    )
    .await;
    assert_eq!(diff["changed"], 1);
    let history = call(&ops, "get_history", json!({"did":"主灯","siid":2,"piid":1})).await;
    assert_eq!(history["total"], 2);
    let trace = call(&ops, "trace", json!({"id":"demo"})).await;
    assert_eq!(trace["id"], "demo");
    assert!(trace["current"].is_object() && trace["history"].is_object());
    for (name, mut args) in [
        ("health_check", json!({})),
        ("get_devices", json!({})),
        ("get_device", json!({"dids":["lamp"]})),
    ] {
        args["withReadings"] = json!(true);
        let data = call(&ops, name, args).await;
        assert_eq!(data["readings"]["summary"]["fresh"], 2);
    }
    assert!(peer.writes().is_empty());
}
#[tokio::test]
async fn missing_hub_binding_cannot_reach_reader() {
    let (ops, reader, peer) = setup(false).await;
    let data = call(
        &ops,
        "get_properties",
        json!({"device":"lamp","allowHa":true}),
    )
    .await;
    assert_eq!(data["complete"], false);
    assert_eq!(data["summary"]["failed"], 2);
    assert_eq!(reader.0.load(Ordering::SeqCst), 0);
    assert!(peer.writes().is_empty());
}
