#[allow(dead_code)]
mod support;

use mijia_mcp::tools::Operations;
use serde_json::{Value, json};
async fn invoke(ops: &Operations, tool: &str, args: Value) -> Value {
    let r = ops.invoke(tool, args).await;
    assert_ne!(r.is_error, Some(true), "{tool}: {:?}", r.content);
    r.structured_content.unwrap()
}

#[tokio::test]
async fn groups_and_aliases_participate_in_queries_and_text_edits() {
    let (ops, peer) = support::isolated(true);
    let ops = ops.as_ref();
    invoke(ops, "mijia_auth", json!({"passcode":"0".repeat(6)})).await;
    let manager = "mijia_device_preferences";
    let prefs = invoke(
        ops,
        manager,
        json!({"action":"set_device","did":"lamp","aliases":["床头灯"],"favorite":true}),
    )
    .await;
    assert_eq!(prefs["devices"]["lamp"]["favorite"], true);
    invoke(ops,manager,json!({"action":"set_group","name":"夜间","filter":{"room":"卧室","capability":"write:亮度","category":"照明","online":false}})).await;
    invoke(
        ops,
        manager,
        json!({"action":"set_group","name":"常用","dids":["lamp"]}),
    )
    .await;
    let rooms = invoke(ops, "mijia_get_rooms", json!({"refresh":true})).await;
    assert_eq!(rooms["deviceCount"], 1);
    assert_eq!(rooms["rooms"][0]["offline"], 1);
    for name in ["夜间", "常用", "收藏", "favorites"] {
        let list = invoke(
            ops,
            "mijia_get_devices",
            json!({"group":name,"includeCapabilities":true,"query":"床头","online":false}),
        )
        .await;
        assert_eq!(list["count"], 1);
        assert_eq!(list["devices"][0]["category"], "light");
        assert!(
            list["devices"][0]["capabilities"]
                .as_array()
                .unwrap()
                .contains(&json!("亮度"))
        );
    }
    let empty = invoke(
        ops,
        "mijia_get_devices",
        json!({"group":"夜间","online":true}),
    )
    .await;
    assert_eq!(empty["count"], 0);
    let detail = invoke(
        ops,
        "mijia_get_device",
        json!({"dids":["卧室/床头灯","missing"],"capability":"亮度"}),
    )
    .await;
    assert_eq!(detail["notFound"], json!(["missing"]));
    assert_eq!(detail["devices"][0]["properties"][0]["name"], "brightness");
    assert_eq!(
        detail["devices"][0]["properties"][0]["serviceName"],
        "light"
    );
    let health = invoke(
        ops,
        "mijia_health_check",
        json!({"refresh":true,"minutes":30}),
    )
    .await;
    assert_eq!(health["summary"]["offlineDevices"], 1);
    assert_eq!(health["summary"]["graphCount"], 1);
    assert!(peer.writes().is_empty());
    let created = invoke(
        ops,
        "mijia_create_graph",
        json!({"name":"示例","enable":false,"text":"a onLoad -> b\nb set 卧室/床头灯 亮度 = 30%"}),
    )
    .await;
    for search in [
        json!({"group":"夜间","property":"light/亮度"}),
        json!({"device":"床头灯","property":"2/2"}),
        json!({"property":"brightness"}),
    ] {
        let results = invoke(ops, "mijia_query_rules", search).await;
        assert_eq!(results["hits"][0]["graphId"], created["graphId"]);
    }
    let usage = invoke(ops, "mijia_find_device_usage", json!({"group":"常用"})).await;
    assert_eq!(
        usage["devices"][0]["graphs"][0]["nodes"][0]["role"],
        "write"
    );
    let health = invoke(ops, "mijia_health_check", json!({})).await;
    assert_eq!(
        health["devices"][0]["graphs"][0]["graphId"],
        created["graphId"]
    );
    assert_eq!(peer.writes().len(), 1);
    let updated = invoke(ops, manager, json!({"action":"delete_group","name":"夜间"})).await;
    assert!(updated["groups"].get("夜间").is_none());
    assert!(
        ops.invoke("mijia_get_devices", json!({"group":"夜间"}))
            .await
            .is_error
            .unwrap_or(false)
    );
}

#[tokio::test]
async fn unverified_hub_cannot_persist_or_enumerate_another_hubs_preferences() {
    let (ops, peer) = support::isolated(false);
    let ops = ops.as_ref();
    invoke(ops, "mijia_auth", json!({"passcode":"0".repeat(6)})).await;
    let name = "mijia_device_preferences";
    assert_eq!(
        invoke(ops, name, json!({})).await,
        json!({"devices":{},"groups":{}})
    );
    assert_eq!(
        ops.invoke(
            name,
            json!({"action":"set_device","did":"lamp","favorite":true})
        )
        .await
        .is_error,
        Some(true)
    );
    assert!(peer.writes().is_empty());
}
