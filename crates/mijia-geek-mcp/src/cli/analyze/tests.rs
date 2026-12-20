use super::*;
use mijia_service::ports::Operation;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct Peer {
    changed: bool,
    traces: AtomicUsize,
    reads: AtomicUsize,
}
impl Tools for Peer {
    fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
        Box::pin(async move {
            let hub = "a".repeat(64);
            let id = &args["id"];
            Ok(match name {
                "mijia_status" if args["op"] == "conflicts" => json!({"local":{"available":true}}),
                "mijia_status" => {
                    assert_eq!(args["verify"], true);
                    json!({"connected":true,"responsive":true,"hubKey":hub})
                }
                "mijia_get_graphs" => json!({"count":3,"graphs":[
                    {"id":"a","name":"A","enable":true},{"id":"b","name":"B","enable":true},
                    {"id":"c","name":"C BAK","enable":true}]}),
                "mijia_get_graph" => {
                    assert_ne!(*id, "c");
                    json!({"graph":{"id":id,"cfg":{"enable":true},"nodes":[
                        {"id":"load","type":"onLoad","outputs":{"output":["writer.trigger"]}},
                        {"id":"writer","type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"value":id=="a"}}
                    ]},"hash":id,"layoutHash":"layout","hubKey":hub})
                }
                "mijia_call_api" => {
                    assert_eq!(args["method"], "getVarScopeList");
                    if self.reads.load(Ordering::Relaxed) == 0 {
                        json!({"result":["global"]})
                    } else {
                        json!({"result":{"scopes":["global"]}})
                    }
                }
                "mijia_get_variables" => {
                    assert_eq!(args["scope"], "global");
                    let n = self.reads.fetch_add(1, Ordering::Relaxed);
                    let name = if n > 0 && self.changed {
                        "renamed"
                    } else {
                        "lamp mode"
                    };
                    json!({"count":1,"variables":[{"scope":"global","id":"mode","type":"string","userData":{"name":name},"value":format!("private{n}")}]})
                }
                "mijia_trace" => {
                    self.traces.fetch_add(1, Ordering::Relaxed);
                    assert_eq!(args["allowHa"], false);
                    let at = if id == "a" { 5000 } else { 8000 };
                    json!({"id":id,"hash":id,"enable":true,"history":{"available":true,"events":[
                        {"at":at,"kind":"receipt","nodeId":"writer"}
                    ]},"current":{"actual":"private"}})
                }
                _ => panic!("unexpected {name}"),
            })
        })
    }
}
#[tokio::test]
async fn snapshot_reads_all_definitions_twice_and_rejects_renames() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("backup.json");
    let changed = Peer {
        changed: true,
        ..Default::default()
    };
    assert!(matches!(
        backup(&changed, &path).await,
        Err(Error::Conflict(_))
    ));
    assert!(!path.exists());
    let peer = Peer::default();
    assert_eq!(backup(&peer, &path).await.unwrap()["graphs"], 2);
    let data = open(&json!(path)).unwrap();
    assert!(!data.to_string().contains("private"));
    assert_eq!(data["variables"]["global"]["mode"]["name"], "lamp mode");
    assert_eq!(data["rules"]["a"]["hubKey"], data["hubKey"]);
    assert!(data["rules"].get("c").is_none());
    assert!(backup(&peer, &path).await.is_err());
    assert_eq!(peer.reads.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn only_explicit_evidence_uses_a_bounded_local_trace() {
    let peer = Peer::default();
    let simple = conflicts(&peer, false).await.unwrap();
    assert_eq!(simple["staticOnly"], true);
    assert_eq!(peer.traces.load(Ordering::Relaxed), 0);
    let scored = conflicts(&peer, true).await.unwrap();
    assert_eq!(scored["staticOnly"], false);
    assert_eq!(scored["evidence"]["boostedCandidates"], 1);
    assert_eq!(
        scored["candidates"][0]["evidence"]["closestOtherRuleMs"],
        3000
    );
    assert_eq!(peer.traces.load(Ordering::Relaxed), 2);
    assert!(!scored.to_string().contains("private"));
}

#[test]
fn diff_ignores_legacy_envelopes_and_reports_note_edits_separately_from_movement() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.json");
    let b = dir.path().join("b.json");
    let args = json!(["diff", a, b]);
    let save = |p: &Path, v: &Value| std::fs::write(p, v.to_string()).unwrap();
    let mut old = json!({"format":"mijia-rules-v1","rules":{"r":{
        "hash":"old","layoutHash":"one","name":"hall",
        "graph":{"id":"r","cfg":{"enable":true},"nodes":[
            {"id":"n","type":"nop","cfg":{"contents":["old"],"pos":{"x":10,"y":5}}}
        ]}}},"variables":{"global":{}}});
    save(&a, &old);
    let mut new = old.clone();
    new["hubKey"] = json!("a".repeat(64));
    new["rules"]["r"]["hubKey"] = new["hubKey"].clone();
    save(&b, &new);
    let report = diff(&args).unwrap();
    assert_eq!(report["hubVerified"], false);
    assert_eq!(report["changes"], json!([]));
    new["rules"]["r"]["hash"] = json!("new");
    new["rules"]["r"]["layoutHash"] = json!("two");
    let cfg = &mut new["rules"]["r"]["graph"]["nodes"][0]["cfg"];
    cfg["contents"] = json!(["new"]);
    cfg["pos"]["x"] = json!(20);
    new["variables"]["global"]["v"] = json!({"type":"string","name":"mode","scope":"global"});
    save(&b, &new);
    let report = diff(&args).unwrap();
    let edit = &report["changes"][0];
    assert_eq!(edit["cards"]["moved"], json!(["n"]));
    assert_eq!(edit["cards"]["noteChanged"], true);
    assert_eq!(
        edit["edits"][0]["fields"]["cfg"]["before"],
        json!({"contents":["old"]})
    );
    assert_eq!(report["variables"][0]["after"]["name"], "mode");
    old["hubKey"] = json!("b".repeat(64));
    save(&a, &old);
    assert!(matches!(diff(&args), Err(Error::Conflict(_))));
}
#[test]
fn graph_analysis_is_static_and_ignores_disabled() {
    let node = |v: bool, enabled: bool| json!({"graph":{"cfg":{"enable":enabled},"nodes":[{"type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"value":v}}]}});
    let r = inspect(&json!({"a":node(true,true),"b":node(false,true),"c":node(false,false)}));
    assert_eq!(r["count"], 1);
    assert_eq!(r["candidates"][0]["type"], "different_values");
    assert_eq!(r["candidates"][0]["writers"].as_array().unwrap().len(), 2);
}
#[test]
fn exported_definitions_have_no_live_values() {
    assert!(
        !var_defs(&json!({"count":1,"variables":[{"id":"x","type":"string","value":"private"}]}))
            .unwrap()
            .to_string()
            .contains("private")
    )
}
