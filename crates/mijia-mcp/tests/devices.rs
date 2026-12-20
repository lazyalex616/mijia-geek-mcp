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
async fn usage_distinguishes_invalid_searches_from_devices_with_no_references() {
    let (ops, peer) = support::isolated(true);
    let ops = ops.as_ref();
    invoke(ops, "mijia_auth", json!({"passcode":"0".repeat(6)})).await;
    let tool = "mijia_find_device_usage";
    for (args, hint) in [
        (json!({}), "必须提供"),
        (json!({"query":"  "}), "必须提供"),
        (
            json!({"dids":["", "  "], "query":"不存在"}),
            "mijia_get_devices",
        ),
        (json!({"query":"不存在"}), "mijia_get_devices"),
    ] {
        let result = ops.invoke(tool, args).await;
        assert_eq!(result.is_error, Some(true));
        assert!(result.structured_content.is_none());
        assert!(result.content[0].as_text().unwrap().text.contains(hint));
    }

    // A blank or unmatched query must not widen or discard an explicit DID.
    for query in ["  ", "不存在"] {
        let report = invoke(ops, tool, json!({"dids":["missing"],"query":query})).await;
        assert_eq!(report["devices"].as_array().unwrap().len(), 1);
        assert_eq!(report["devices"][0]["did"], "missing");
        assert_eq!(report["devices"][0]["found"], false);
    }
    let union = invoke(ops, tool, json!({"dids":["missing"],"query":" LIGHT "})).await;
    let devices = union["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().any(|d| d["did"] == "missing"));
    assert!(
        devices
            .iter()
            .any(|d| d["did"] == "lamp" && d["nodeCount"] == 0)
    );
    assert_eq!(union["scannedGraphs"], 1);

    let empty = invoke(ops, tool, json!({"group":"favorites"})).await;
    assert_eq!(empty["devices"], json!([]));
    assert_eq!(empty["scannedGraphs"], 0);
    assert!(peer.writes().is_empty());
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
#[tokio::test]
async fn previews_never_commit_or_consume_drafts() {
    let (ops, peer) = support::isolated(true);
    let ops = ops.as_ref();
    invoke(ops, "mijia_auth", json!({"passcode":"0".repeat(6)})).await;
    let data = invoke(ops, "mijia_get_graphs", json!({"response_format":"json"})).await;
    let id = &data["graphs"][0]["id"];
    let g = invoke(
        ops,
        "mijia_get_graph",
        json!({"id":id,"detail":"full","format":"json"}),
    )
    .await;
    let draft = invoke(ops, "mijia_graph_draft_begin", json!({"name":"draft"})).await;
    let draft = &draft["draftId"];
    let nodes = json!([mijia_rules::nodes::lookup("onLoad")
        .unwrap()
        .template("init")]);
    invoke(
        ops,
        "mijia_graph_draft_append",
        json!({"draftId":draft,"nodes":nodes}),
    )
    .await;
    for (tool, mut arg) in [
        (
            "mijia_create_graph",
            json!({"name":"preview","nodes":nodes}),
        ),
        (
            "mijia_update_graph",
            json!({"id":id,"baseHash":g["hash"],"name":"renamed"}),
        ),
        (
            "mijia_toggle_graph",
            json!({"id":id,"baseHash":g["hash"],"enable":false}),
        ),
        ("mijia_delete_graph", json!({"id":id,"baseHash":g["hash"]})),
        ("mijia_graph_draft_commit", json!({"draftId":draft})),
    ] {
        arg["dryRun"] = json!(true);
        let out = invoke(ops, tool, arg).await;
        assert_eq!(out["dryRun"], true);
        assert!(peer.writes().is_empty());
    }
    assert_eq!(
        invoke(ops, "mijia_graph_draft_status", json!({"draftId":draft})).await["nodeCount"],
        1
    );
}
