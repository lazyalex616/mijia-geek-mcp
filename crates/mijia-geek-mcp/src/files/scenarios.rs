//! Isolated CLI scenarios using the production planner for every graph edit.
use super::*;
use mijia_rules::{GraphId, model::Graph, nodes, text::Context, validation::Variables};
use mijia_service::{
    plan::{self, Edit, Intent, Patch},
    ports::Operation,
};
use std::sync::Mutex;

const NEW: &str = "1000000000002";
fn hub() -> String {
    "a".repeat(64)
}

fn graph(id: &str) -> Graph {
    let card = |kind: &str, id: &str| nodes::lookup(kind).unwrap().template(id);
    let mut start = card("onLoad", "private.start");
    start["outputs"]["output"] = json!(["room.lamp.trigger"]);
    start["cfg"]["pos"] = json!({"x":10,"y":30});
    let mut lamp = card("deviceOutput", "room.lamp");
    lamp["cfg"]["urn"] = json!("urn:miot-spec-v2:device:light:private.source");
    lamp["props"] = json!({"did":"oldDevice","siid":2,"piid":1,"value":true});
    lamp["cfg"]["pos"] = json!({"x":1140,"y":30});
    let mut note = card("nop", "privateNote");
    note["cfg"]["contents"] = json!([{"insert":"private note\n"}]);
    note["cfg"]["pos"] = json!({"x":10,"y":-700});
    let mut variable = card("varSetString", "var");
    variable["props"] = json!({"scope":"global","id":"privateUser","elements":[{"type":"const","value":"private value"}]});
    variable["cfg"]["pos"] = json!({"x":10,"y":600});
    Graph::try_from(
        json!({"id":id,"cfg":{"id":id,"enable":true,"userData":{"name":"private rule"}},
        "nodes":[start,lamp,note,variable]}),
    )
    .unwrap()
}

fn device(id: &str) -> Value {
    let (urn, siid) = if id == "oldDevice" {
        ("urn:miot-spec-v2:device:light:private.source", 2)
    } else {
        ("urn:miot-spec-v2:device:light:target", 5)
    };
    json!({"found":true,"urn":urn,"did":id,"name":id,"properties":[
        {"siid":siid,"piid":1,"serviceName":"light","name":"on","dtype":if id=="wrong"{"float"}else{"bool"},"access":["read","write"]}]})
}

struct Peer {
    graphs: Mutex<HashMap<String, Graph>>,
    calls: Mutex<Vec<(String, Value)>>,
    fail: Option<&'static str>,
}

impl Peer {
    fn new() -> Self {
        Self {
            graphs: Mutex::new(
                ["first", "second", "third"]
                    .into_iter()
                    .map(|id| (id.to_owned(), graph(id)))
                    .collect(),
            ),
            calls: Mutex::new(vec![]),
            fail: None,
        }
    }
    fn writes(&self) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, args)| args["dryRun"] == false)
            .count()
    }

    fn plan(&self, name: &str, args: &Value) -> Result<Value> {
        let create = name == "mijia_create_graph";
        let id = if create {
            NEW
        } else {
            args["id"].as_str().unwrap()
        };
        let mut graphs = self.graphs.lock().unwrap();
        let current = graphs.get(id).cloned();
        let graph_id: GraphId = id.parse()?;
        let mut ctx = Context::empty(graph_id.scope());
        for d in ["oldDevice", "newDevice"] {
            ctx.devices.insert(d.into(), device(d));
        }
        let mut vars = Variables::new();
        vars.insert(
            "global".into(),
            HashMap::from([("privateUser".into(), "string".into())]),
        );
        vars.insert(ctx.scope.to_string(), HashMap::new());
        let intent = if create {
            Intent::Create {
                id: graph_id,
                name: args["name"].as_str().unwrap().to_owned(),
                enable: args["enable"].as_bool().unwrap(),
                nodes: args["nodes"].as_array().unwrap().clone(),
                variables: serde_json::from_value(args["variables"].clone()).unwrap(),
            }
        } else {
            let edit = if name == "mijia_update_graph" {
                Edit::Replace {
                    nodes: args["nodes"].as_array().cloned(),
                    name: None,
                    enable: None,
                }
            } else {
                Edit::Patch(Box::new(Patch {
                    merge: args["merge"].as_array().cloned().unwrap_or_default(),
                    note_id: args["noteId"].as_str().map(str::to_owned),
                    note: args["note"].as_array().cloned().unwrap_or_default(),
                    positions: args.get("positions").cloned(),
                    ..Patch::default()
                }))
            };
            Intent::Existing {
                id: graph_id,
                base: serde_json::from_value(args.clone()).unwrap(),
                edit,
            }
        };
        let candidate = plan::candidate(&intent, current, &ctx, 1)?;
        let plan = plan::validate(candidate, &ctx, vars)?;
        let mut result = plan.preview();
        result["dryRun"] = args["dryRun"].clone();
        if args["dryRun"] == false {
            if Some(id) == self.fail {
                return Err(Error::Unknown("fixture failure".into()));
            }
            graphs.insert(id.into(), plan.graph().unwrap().clone());
            if name == "mijia_update_graph" {
                return Ok(json!({"success":true}));
            }
            if create {
                return Ok(json!({"graphId":id}));
            }
        }
        Ok(result)
    }
}

impl Tools for Peer {
    fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push((name.to_owned(), args.clone()));
            match name {
                "mijia_status" => Ok(json!({"connected":true,"responsive":true,"hubKey":hub()})),
                "mijia_find_device_usage" => Ok(
                    json!({"devices":[{"did":"oldDevice","nodeCount":2,"graphs":[{"graphId":"second","nodes":[{"nodeId":"room.lamp"}]},{"graphId":"first","nodes":[{"nodeId":"room.lamp"}]}]}],"scannedGraphs":3,"unreadableGraphs":[]}),
                ),
                "mijia_get_device" => {
                    Ok(json!({"devices":[device(args["dids"][0].as_str().unwrap())]}))
                }
                "mijia_get_variables" => Ok(
                    json!({"scope":"global","count":1,"variables":[{"scope":"global","id":"privateUser","type":"string","value":"private initial"}]}),
                ),
                "mijia_get_graph" => {
                    let graph = self.graphs.lock().unwrap()[args["id"].as_str().unwrap()].clone();
                    let revision = graph.revisions()?;
                    Ok(
                        json!({"hash":revision.hash,"layoutHash":revision.layout_hash,"hubKey":hub(),"graph":graph}),
                    )
                }
                "mijia_update_graph" | "mijia_patch_graph" | "mijia_create_graph" => {
                    self.plan(name, &args)
                }
                _ => Err(Error::Invalid("unexpected request")),
            }
        })
    }
}

#[tokio::test]
async fn migrations_maintain_legacy_ids_notes_and_support_verified_restore() {
    let temp = tempfile::tempdir().unwrap();
    let peer = Peer::new();
    let ids = ["first".into(), "second".into()];
    let req = transfer::Migration {
        ids: &ids,
        automatic: false,
        from: "oldDevice",
        to: "newDevice",
        map: &json!({}),
        dir: temp.path(),
        export: None,
    };
    let preview = req.run(&peer, &hub(), None).await.unwrap();
    assert_eq!(preview["previews"].as_array().unwrap().len(), 2);
    assert_eq!(peer.writes(), 0);
    assert!(req.run(&peer, &hub(), Some(&"b".repeat(64))).await.is_err());
    assert_eq!(peer.writes(), 0);
    let out = req
        .run(&peer, &hub(), preview["plan"].as_str())
        .await
        .unwrap();
    assert_eq!(peer.writes(), 2);
    let saved = history::fetch(&peer, "first", &hub()).await.unwrap();
    let nodes = &saved["graph"]["nodes"];
    assert_eq!(nodes[1]["id"], "room.lamp");
    assert_eq!(nodes[1]["props"]["siid"], 5);
    assert_eq!(nodes[1]["props"]["did"], "newDevice");
    assert_eq!(nodes[0]["outputs"]["output"][0], "room.lamp.trigger");
    assert!(
        nodes[2]["cfg"]["contents"]
            .to_string()
            .contains("private note")
    );
    let path = Path::new(out["undo"][0].as_str().unwrap());
    let before = history::load(path).unwrap();
    assert_eq!(before["source"], "rules migrate");
    assert!(before["reason"].is_string());
    let preview = workflow::restore(&peer, &hub(), path, None).await.unwrap();
    assert_eq!(peer.writes(), 2);
    assert!(
        workflow::restore(&peer, &"b".repeat(64), path, None)
            .await
            .is_err()
    );
    let restored = workflow::restore(&peer, &hub(), path, preview["plan"].as_str())
        .await
        .unwrap();
    assert_eq!(restored["restored"], true);
    assert_eq!(
        history::fetch(&peer, "first", &hub()).await.unwrap()["hash"],
        before["hash"]
    );
    let undo = Path::new(restored["undo"].as_str().unwrap());
    assert!(history::compare(path, undo).unwrap()["changes"]["noteChanged"] == true);
    fs::write(path, format!("{} ", read(path).unwrap())).unwrap();
    assert!(history::load(path).is_err());
}

#[tokio::test]
async fn migrations_stop_at_ambiguous_write_and_report_all_three_groups() {
    let temp = tempfile::tempdir().unwrap();
    let mut peer = Peer::new();
    peer.fail = Some("second");
    let ids = ["first".into(), "second".into(), "third".into()];
    let mut req = transfer::Migration {
        ids: &ids,
        automatic: false,
        from: "oldDevice",
        to: "wrong",
        map: &json!({}),
        dir: temp.path(),
        export: None,
    };
    assert!(req.run(&peer, &hub(), None).await.is_err());
    req.to = "newDevice";
    let preview = req.run(&peer, &hub(), None).await.unwrap();
    assert_eq!(peer.writes(), 0);
    let err = req
        .run(&peer, &hub(), preview["plan"].as_str())
        .await
        .unwrap_err();
    let Error::Partial(message) = err else {
        panic!("{err}");
    };
    for part in [
        r#""confirmed":["first"]"#,
        r#""inspect":"second""#,
        r#""notSent":["third"]"#,
    ] {
        assert!(message.contains(part));
    }
    assert_eq!(peer.writes(), 2);
    assert_eq!(
        history::versions(temp.path(), "third").unwrap()["versions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn templates_require_bindings_redact_text_and_copy_only_to_local_scope() {
    let temp = tempfile::tempdir().unwrap();
    let peer = Peer::new();
    let file = temp.path().join("copy.json");
    transfer::export(&peer, &hub(), "first", &file)
        .await
        .unwrap();
    let document = read(&file).unwrap();
    for hidden in ["private", "first", "room.lamp", "oldDevice", &hub()] {
        assert!(!document.contains(hidden));
    }
    let template: Value = serde_json::from_str(&document).unwrap();
    let bindings = json!({"devices":{"D1":"newDevice"},"variables":{"V1":"new initial"},"values":{"T1":"new value"}});
    for key in ["devices", "variables", "values"] {
        let mut invalid = bindings.clone();
        invalid[key] = json!({});
        assert!(
            transfer::copy(&peer, &hub(), template.clone(), invalid, "New", None, None)
                .await
                .is_err()
        );
    }
    let preview = transfer::copy(
        &peer,
        &hub(),
        template.clone(),
        bindings.clone(),
        "New",
        None,
        Some(&temp.path().join("copy-preview")),
    )
    .await
    .unwrap();
    assert_eq!(peer.writes(), 0);
    let exported = Path::new(preview["exported"][0].as_str().unwrap());
    assert!(exported.is_file());
    let out = transfer::copy(
        &peer,
        &hub(),
        template,
        bindings,
        "New",
        preview["plan"].as_str(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(out["graphId"], NEW);
    let saved = history::fetch(&peer, NEW, &hub()).await.unwrap();
    assert_eq!(saved["graph"]["cfg"]["enable"], false);
    assert_eq!(saved["graph"]["nodes"][1]["props"]["did"], "newDevice");
    assert_eq!(
        saved["graph"]["nodes"][3]["props"]["scope"],
        format!("R{NEW}")
    );
    assert_eq!(peer.writes(), 1);
}

#[tokio::test]
async fn adaptive_layout_archives_and_verifies_unchanged_logic() {
    let temp = tempfile::tempdir().unwrap();
    let peer = Peer::new();
    let mut raw = graph("first").raw().clone();
    raw["nodes"][1]["cfg"]["pos"] = json!({"x":10,"y":30});
    peer.graphs
        .lock()
        .unwrap()
        .insert("first".into(), Graph::try_from(raw).unwrap());
    let preview = layout::run(&peer, &hub(), "first", temp.path(), None)
        .await
        .unwrap();
    assert_eq!(peer.writes(), 0);
    assert_eq!(preview["improved"], true);
    let result = layout::run(
        &peer,
        &hub(),
        "first",
        temp.path(),
        preview["plan"].as_str(),
    )
    .await
    .unwrap();
    assert_eq!(result["executed"], true);
    assert_eq!(peer.writes(), 1);
    let saved = history::fetch(&peer, "first", &hub()).await.unwrap();
    let undo = history::load(Path::new(result["undo"].as_str().unwrap())).unwrap();
    assert_eq!(saved["hash"], undo["hash"]);
    assert_ne!(saved["layoutHash"], undo["layoutHash"]);
}

#[tokio::test]
async fn migration_discovers_references_and_exports_verified_simulation_graphs() {
    let temp = tempfile::tempdir().unwrap();
    let peer = Peer::new();
    let mut raw = graph("first").raw().clone();
    raw["nodes"][2]["cfg"]["contents"][0]["attributes"] = json!({"color":"red"});
    peer.graphs
        .lock()
        .unwrap()
        .insert("first".into(), Graph::try_from(raw.clone()).unwrap());
    let ids = transfer::discover(&peer, "oldDevice").await.unwrap();
    assert_eq!(ids, ["first", "second"]);
    let mut backup = graph("third").raw().clone();
    backup["cfg"]["userData"]["name"] = json!("old rule BAK");
    peer.graphs
        .lock()
        .unwrap()
        .insert("third".into(), Graph::try_from(backup).unwrap());
    let mut ids = ids;
    ids.push("third".into());
    let out = temp.path().join("sim");
    let req = transfer::Migration {
        ids: &ids,
        automatic: true,
        from: "oldDevice",
        to: "newDevice",
        map: &json!({}),
        dir: temp.path(),
        export: Some(&out),
    };
    let preview = req.run(&peer, &hub(), None).await.unwrap();
    assert_eq!(preview["skippedBackups"], json!(["third"]));
    assert_eq!(preview["exported"].as_array().unwrap().len(), 2);
    let candidate: Value =
        serde_json::from_str(&read(&out.join("candidate-first.json")).unwrap()).unwrap();
    assert_eq!(candidate["nodes"][2], raw["nodes"][2]);
    assert_eq!(candidate["nodes"][1]["props"]["did"], "newDevice");
    assert_eq!(candidate["nodes"][4]["type"], "nop");
    assert!(req.run(&peer, &hub(), None).await.is_err());
    assert_eq!(peer.writes(), 0);
    let mut item = history::fetch(&peer, "first", &hub()).await.unwrap();
    let path = save_revision(temp.path(), &item).unwrap();
    assert_eq!(history::load(&path).unwrap()["source"], "archive");
    item["hubKey"] = Value::Null;
    assert!(save_revision(temp.path(), &item).is_err());
}
#[tokio::test]
async fn group_undo_checks_the_manifest_and_all_current_heads_before_the_first_write() {
    let temp = tempfile::tempdir().unwrap();
    let peer = Peer::new();
    let ids = ["first".into(), "second".into()];
    let req = transfer::Migration {
        ids: &ids,
        automatic: false,
        from: "oldDevice",
        to: "newDevice",
        map: &json!({}),
        dir: temp.path(),
        export: None,
    };
    let plan = req.run(&peer, &hub(), None).await.unwrap();
    let done = req.run(&peer, &hub(), plan["plan"].as_str()).await.unwrap();
    let manifest = Path::new(done["batch"].as_str().unwrap());
    let report = batch::inspect(&peer, &hub(), manifest).await.unwrap();
    assert_eq!(report["canUndo"], true);
    assert_eq!(report["items"][0]["state"], "verified");
    let sample = manifest
        .parent()
        .unwrap()
        .join(report["items"][0]["file"].as_str().unwrap());
    assert_eq!(guard_graph(&sample).unwrap()["graph"]["id"], "first");
    let preview = guard_preview(&peer, manifest).await.unwrap();
    assert_eq!(preview["executed"], false);
    assert_eq!(preview["canUndo"], true);
    assert_eq!(preview["previews"].as_array().unwrap().len(), 2);
    assert_eq!(peer.writes(), 2);
    let migrated = peer.graphs.lock().unwrap()["first"].clone();
    let mut changed = migrated.raw().clone();
    changed["cfg"]["enable"] = json!(false);
    peer.graphs
        .lock()
        .unwrap()
        .insert("first".into(), Graph::try_from(changed).unwrap());
    assert_eq!(
        batch::inspect(&peer, &hub(), manifest).await.unwrap()["canUndo"],
        false
    );
    assert!(
        batch::undo(&peer, &hub(), manifest, preview["plan"].as_str())
            .await
            .is_err()
    );
    assert_eq!(peer.writes(), 2);
    peer.graphs.lock().unwrap().insert("first".into(), migrated);
    assert!(
        batch::undo(&peer, &hub(), manifest, Some(&"0".repeat(64)))
            .await
            .is_err()
    );
    assert!(
        batch::inspect(&peer, &"b".repeat(64), manifest)
            .await
            .is_err()
    );
    assert_eq!(peer.writes(), 2);
    let result = batch::undo(&peer, &hub(), manifest, preview["plan"].as_str())
        .await
        .unwrap();
    assert_eq!(result["receipts"].as_array().unwrap().len(), 2);
    assert_eq!(peer.writes(), 4);
    let after = batch::inspect(&peer, &hub(), manifest).await.unwrap();
    assert!(
        after["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["state"] == "atOriginal")
    );
    for id in &ids {
        assert_eq!(
            history::fetch(&peer, id, &hub()).await.unwrap()["hash"],
            graph(id).revisions().unwrap().hash.as_str()
        );
    }
    assert!(
        batch::undo(&peer, &hub(), manifest, preview["plan"].as_str())
            .await
            .is_err()
    );
    assert_eq!(peer.writes(), 4);
    let raw = read(manifest).unwrap();
    fs::write(manifest, format!("{raw} ")).unwrap();
    assert!(batch::inspect(&peer, &hub(), manifest).await.is_err());
}
#[tokio::test]
async fn partial_batch_never_replays_uncertain_or_unsent_steps() {
    let temp = tempfile::tempdir().unwrap();
    let mut peer = Peer::new();
    peer.fail = Some("second");
    let ids = ["first".into(), "second".into(), "third".into()];
    let req = transfer::Migration {
        ids: &ids,
        automatic: false,
        from: "oldDevice",
        to: "newDevice",
        map: &json!({}),
        dir: temp.path(),
        export: None,
    };
    let plan = req.run(&peer, &hub(), None).await.unwrap();
    assert!(req.run(&peer, &hub(), plan["plan"].as_str()).await.is_err());
    let manifest = fs::read_dir(temp.path().join(".mijia-history"))
        .unwrap()
        .flatten()
        .map(|f| f.path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("batch-")
                && p.extension().is_some_and(|s| s == "json")
        })
        .unwrap();
    let status = batch::inspect(&peer, &hub(), &manifest).await.unwrap();
    let states = status["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["state"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(states, ["verified", "inspect", "notSent"]);
    assert_eq!(status["canUndo"], false);
    assert!(batch::undo(&peer, &hub(), &manifest, None).await.is_err());
    assert_eq!(peer.writes(), 2);
}
