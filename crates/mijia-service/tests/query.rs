use mijia_rules::{
    model::Graph,
    text::{Context, parse},
};
use mijia_service::{
    ports::ReadMethod,
    query::{logs, shape},
};
use serde_json::{Value, json};

#[test]
fn split_detail_focus_and_full_revisions() {
    let source: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/hub/scenarios.json")).unwrap();
    let ctx = Context::empty("Rdemo".parse().unwrap());
    let mut raw = source["graphs"]["demo"].clone();
    let graph = Graph::try_from(raw.clone()).unwrap();
    let summary = shape(&graph, &json!({}), &ctx).unwrap();
    assert_eq!(summary["hash"], "eff114b7f6403aad");
    assert_eq!(summary["layoutHash"], "9631aae30524fd11");
    assert_eq!(
        shape(&graph, &json!({"detail":"full"}), &ctx).unwrap()["graph"],
        raw
    );
    assert_eq!(
        shape(&graph, &json!({"ifNoneMatch":summary["hash"]}), &ctx).unwrap(),
        json!({"id":"demo","unchanged":true,"hash":summary["hash"]})
    );
    let nodes = parse(
        "a onLoad -> b\nb delay 1s -> c\nc delay 2s\n<<< memo\n# id: ignored\n>>>",
        &ctx,
        &[],
    )
    .unwrap()
    .nodes;
    raw["nodes"] = json!(nodes);
    let graph = Graph::try_from(raw).unwrap();
    let focused = shape(&graph, &json!({"focus":["b","missing"]}), &ctx).unwrap();
    assert_eq!(focused["nodeCount"], 4);
    assert_eq!(focused["missingIds"], json!(["missing"]));
    assert_eq!(
        focused["text"],
        "a onLoad -> b\nb delay 1s -> c\nc delay 2s"
    );
    assert_eq!(
        focused["hash"],
        shape(&graph, &json!({}), &ctx).unwrap()["hash"]
    );
}

#[test]
fn log_counts_include_the_entire_window_and_use_utc_plus_eight() {
    let now = 1767268800000;
    let log = format!(
        "3|{}|l|g1|a.output|b.input|null\r\n3|{now}|i|g1|b|1\r\n3|{now}|i|g1|c|a|b\r\n3|{now}|i|g1|c|success\r\n3|{now}|i|g2|c|1",
        now - 30 * 60000
    );
    let all = logs(&log, &json!({"graph":"g1"}), now).unwrap();
    assert_eq!(all["total"], 4);
    let lines: Vec<_> = all["lines"].as_str().unwrap().lines().collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0], "2026-01-01 19:30:00.000 a.output -> b.input");
    assert_eq!(lines[2], "2026-01-01 20:00:00.000 c = a|b");
    let last = logs(&log, &json!({"limit":1,"nodes":["b"]}), now).unwrap();
    assert_eq!(
        last,
        json!({"total":1,"lines":"2026-01-01 20:00:00.000 g1 b = 1"})
    );
    assert_eq!(
        logs(&log, &json!({"summary":true,"limit":1,"graph":"g1"}), now).unwrap(),
        json!({"total":2,"counts":{"g1/b":1,"g1/c":1}})
    );
}

#[test]
fn diagnostics_are_closed_over_twelve_read_methods() {
    let methods = [
        "getApiList",
        "getBackupConfig",
        "getBackupList",
        "getBackupProgress",
        "getDevList",
        "getGraph",
        "getGraphList",
        "getLog",
        "getVarConfig",
        "getVarList",
        "getVarScopeList",
        "getVarValue",
    ];
    for name in methods {
        // Adding a new diagnostic also requires reviewing this closed list.
        let method: ReadMethod = serde_json::from_value(json!(name)).unwrap();
        use ReadMethod::*;
        let expected = match method {
            GetApiList => "getApiList",
            GetBackupConfig => "getBackupConfig",
            GetBackupList => "getBackupList",
            GetBackupProgress => "getBackupProgress",
            GetDevList => "getDevList",
            GetGraph => "getGraph",
            GetGraphList => "getGraphList",
            GetLog => "getLog",
            GetVarConfig => "getVarConfig",
            GetVarList => "getVarList",
            GetVarScopeList => "getVarScopeList",
            GetVarValue => "getVarValue",
        };
        assert_eq!(expected, name);
        assert_eq!(json!(method), name);
    }
    for name in ["createVar", "deleteVar", "setGraph", "restore", "unknown"] {
        assert!(serde_json::from_value::<ReadMethod>(json!(name)).is_err());
    }
}
