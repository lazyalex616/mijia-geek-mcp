//! All requests use a synthetic inventory and a memory-only calibration port.
#[allow(dead_code)]
mod support;

use mijia_mcp::tools::Operations;
use mijia_service::{
    commit::Coordinator,
    commit::camera::{CalibrationPort, Camera, MODEL, Status},
    inventory::Inventory,
    ports::{Connections, Operation, WallClock},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const TOOL: &str = "mijia_calibrate_camera";
const DID: &str = "101";

#[derive(Default, Clone)]
struct Probe {
    calls: Arc<Mutex<Vec<bool>>>,
    events: Arc<Mutex<Vec<u64>>>,
    reply: Arc<Mutex<Option<Status>>>,
}

impl CalibrationPort for Probe {
    fn control<'a>(&'a self, did: &'a str, args: &'a Value) -> Operation<'a, Value> {
        assert_eq!(did, DID);
        self.calls.lock().unwrap().push(args["execute"] == true);
        Box::pin(async move {
            match args["op"].as_str() {
                Some("position") => {
                    Ok(json!({"status":"ok","position":{"angle":50,"elevation":50}}))
                }
                Some("list") => Ok(json!({"status":"ok","presets":[]})),
                _ => Ok(json!({"status":if args["execute"]==true{"sent"}else{"preview"}})),
            }
        })
    }
    fn request<'a>(&'a self, did: &'a str, execute: bool) -> Operation<'a, Status> {
        assert_eq!(did, DID);
        self.calls.lock().unwrap().push(execute);
        self.response()
    }

    fn visual_request<'a>(&'a self, did: &'a str, event_ms: u64) -> Operation<'a, Status> {
        assert_eq!(did, DID);
        self.events.lock().unwrap().push(event_ms);
        self.response()
    }
}

impl Probe {
    fn response(&self) -> Operation<'_, Status> {
        let reply = *self.reply.lock().unwrap();
        Box::pin(async move {
            match reply {
                Some(status) => Ok(status),
                None => std::future::pending().await,
            }
        })
    }
}

fn devices(online: bool) -> Value {
    json!({"devList":{(DID):{"model":MODEL, "online":online, "did":101}}})
}

fn fixture(trusted: bool) -> (Operations, Arc<support::Fake>, Probe) {
    let (ops, hub) = support::isolated(trusted);
    hub.replace_devices(devices(true));
    let probe = Probe::default();
    let camera = Camera::new(DID.into(), Box::new(probe.clone())).unwrap();
    let ops = Arc::into_inner(ops).unwrap().with_camera(Some(camera));
    (ops, hub, probe)
}

async fn login(ops: &Operations) {
    let reply = ops
        .invoke("mijia_auth", json!({"passcode":"0".repeat(6)}))
        .await;
    assert_eq!(reply.structured_content.unwrap()["connected"], true);
}

async fn denied(ops: &Operations, args: Value) {
    let reply = ops.invoke(TOOL, args).await;
    assert_eq!(reply.is_error, Some(true));
    let message = &reply.content[0].as_text().unwrap().text;
    assert!(!message.contains(DID) && !message.contains("private"));
}

#[tokio::test(start_paused = true)]
async fn local_visual_path_requires_trust_lock_and_fresh_inventory_without_manual_fallback() {
    for trusted in [false, true] {
        let (ops, hub, probe) = fixture(trusted);
        login(&ops).await;
        let inventory = Arc::new(Inventory::new(
            hub.active().unwrap(),
            Arc::new(WallClock),
            hub.clone(),
        ));
        let writer = Coordinator::new(hub.clone(), inventory, hub.clone(), Arc::new(WallClock));
        let camera = Camera::new(DID.into(), Box::new(probe.clone())).unwrap();
        let event = 1234;
        if !trusted {
            assert!(writer.visual_calibration(&camera, event).await.is_err());
            assert!(probe.events.lock().unwrap().is_empty());
            continue;
        }
        let guard = hub.writer().lock().await;
        assert!(writer.visual_calibration(&camera, event).await.is_err());
        drop(guard);
        hub.replace_devices(devices(false));
        assert!(writer.visual_calibration(&camera, event).await.is_err());
        hub.replace_devices(json!({"devList":{(DID):{"model":"other","online":true}}}));
        assert!(writer.visual_calibration(&camera, event).await.is_err());
        assert!(probe.events.lock().unwrap().is_empty());
        hub.replace_devices(devices(true));
        *probe.reply.lock().unwrap() = Some(Status::Sent);
        assert_eq!(
            writer.visual_calibration(&camera, event).await.unwrap()["status"],
            "sent"
        );
        *probe.reply.lock().unwrap() = None;
        assert_eq!(
            writer.visual_calibration(&camera, event + 1).await.unwrap()["status"],
            "unknown"
        );
        assert_eq!(*probe.events.lock().unwrap(), [event, event + 1]);
        assert!(probe.calls.lock().unwrap().is_empty());
        assert!(hub.writes().is_empty());
    }
}

#[tokio::test]
async fn no_dispatch_without_explicit_binding_login_and_trust() {
    let args = json!({"did": DID, "execute":true});
    let (disabled, _) = support::isolated(true);
    login(&disabled).await;
    denied(&disabled, args.clone()).await;
    let (ops, hub, probe) = fixture(false);
    denied(&ops, args.clone()).await;
    login(&ops).await;
    denied(&ops, args).await;
    assert!(probe.calls.lock().unwrap().is_empty());
    *probe.reply.lock().unwrap() = Some(Status::Ready);
    let reply = ops.invoke(TOOL, json!({"did":DID})).await;
    assert_eq!(reply.structured_content.unwrap()["status"], "ready");
    assert_eq!(*probe.calls.lock().unwrap(), [false]);
    assert!(hub.writes().is_empty());
}

#[tokio::test]
async fn dispatch_requires_exact_fresh_inventory_and_closed_schema() {
    let (ops, hub, probe) = fixture(true);
    login(&ops).await;
    *probe.reply.lock().unwrap() = Some(Status::Ready);
    assert_eq!(
        ops.invoke(TOOL, json!({"did":DID}))
            .await
            .structured_content
            .unwrap()["status"],
        "ready"
    );
    let args = json!({"did": DID, "execute":true});
    for invalid in [
        json!({}),
        json!({"did":1}),
        json!({"did":""}),
        json!({"did":"private","execute":true}),
        json!({"did":"102","execute":true}),
        json!({"did":"0101","execute":true}),
        json!({"did":DID,"execute":1}),
        json!({"did":DID,"execute":"true"}),
        json!({"did":DID,"execute":true,"op":"private"}),
        json!({"did":DID,"execute":true,"event_ms":1234}),
        json!({"did":DID,"execute":true,"socket":"/private"}),
    ] {
        denied(&ops, invalid).await;
    }
    for invalid in [
        devices(false),
        json!({"devList":{}}),
        json!({"devList":{"other":{"name":DID,"model":MODEL,"online":true}}}),
        json!({"devList":{(DID):{"model":"private","online":true}}}),
        json!({"devList":{(DID):{"model":MODEL,"online":true,"did":"private"}}}),
        json!({"devList":{(DID):{"model":MODEL,"online":true,"did":102}}}),
        json!({"devList":{(DID):{"model":MODEL,"online":1}}}),
        json!({"devList":{(DID):{"model":MODEL}}}),
        json!({"error":"private"}),
    ] {
        hub.replace_devices(invalid);
        denied(&ops, args.clone()).await;
    }
    hub.replace_devices(devices(true));
    let _busy = hub.writer().lock().await;
    denied(&ops, args).await;
    assert_eq!(*probe.calls.lock().unwrap(), [false]);
    assert!(hub.writes().is_empty());
}

#[tokio::test(start_paused = true)]
async fn sent_does_not_claim_completion_and_lost_receipts_are_not_replayed() {
    let (ops, hub, probe) = fixture(true);
    login(&ops).await;
    for (index, (execute, reply, expected)) in [
        (false, Some(Status::Ready), "ready"),
        (true, Some(Status::Sent), "sent"),
        (true, Some(Status::Cooldown), "cooldown"),
        (true, Some(Status::Rejected), "rejected"),
        (true, Some(Status::Unknown), "unknown"),
        (true, Some(Status::Ready), "unknown"),
        (true, None, "unknown"),
    ]
    .into_iter()
    .enumerate()
    {
        *probe.reply.lock().unwrap() = reply;
        let result = ops
            .invoke(TOOL, json!({"did":DID, "execute":execute}))
            .await;
        let receipt = result.structured_content.unwrap();
        assert_eq!(receipt["status"], expected);
        assert!(!receipt.to_string().contains(DID));
        let message = receipt["message"].as_str().unwrap();
        if expected == "sent" || expected == "unknown" {
            assert!(message.contains("画面"));
            assert!(!message.contains("已到位"));
        }
        if expected == "unknown" {
            assert!(message.contains("切勿自动重试"));
        }
        let calls = probe.calls.lock().unwrap();
        assert_eq!(calls.len(), index + 1);
        assert_eq!(calls[index], execute);
    }
    for reply in [None, Some(Status::Sent)] {
        *probe.reply.lock().unwrap() = reply;
        denied(&ops, json!({"did":DID})).await;
    }
    assert!(hub.writes().is_empty());
}

#[tokio::test]
async fn camera_control_is_explicitly_bound_and_typed() {
    let ptz = "mijia_camera_ptz";
    let marks = "mijia_camera_presets";
    let (ops, hub, probe) = fixture(true);
    login(&ops).await;
    for (tool, args) in [
        (ptz, json!({"did":DID,"op":"position","execute":true})),
        (ptz, json!({"did":DID,"op":"list"})),
        (ptz, json!({"did":DID,"op":"nudge","direction":"clockwise"})),
        (
            ptz,
            json!({"did":DID,"op":"nudge","direction":"up","steps":2}),
        ),
        (
            ptz,
            json!({"did":"102","op":"nudge","direction":"down","execute":true}),
        ),
        (marks, json!({"did":DID,"op":"list","execute":true})),
        (marks, json!({"did":DID,"op":"goto","index":0})),
        (
            marks,
            json!({"did":DID,"op":"add","name":"test","angle":12,"elevation":102}),
        ),
        (
            marks,
            json!({"did":DID,"op":"add","name":"test","angle":12,"elevation":1,"index":1}),
        ),
        (
            marks,
            json!({"did":DID,"op":"goto","index":1,"execute":"true"}),
        ),
    ] {
        assert_eq!(ops.invoke(tool, args).await.is_error, Some(true));
    }
    assert!(probe.calls.lock().unwrap().is_empty());
    for (tool, args, status) in [
        (ptz, json!({"did":DID,"op":"position"}), "ok"),
        (
            ptz,
            json!({"did":DID,"op":"nudge","direction":"right"}),
            "preview",
        ),
        (
            ptz,
            json!({"did":DID,"op":"nudge","direction":"up","execute":true}),
            "sent",
        ),
        (marks, json!({"did":DID,"op":"list"}), "ok"),
        (marks, json!({"did":DID,"op":"goto","index":1}), "preview"),
        (
            marks,
            json!({"did":DID,"op":"add","name":"test","angle":12,"elevation":1}),
            "preview",
        ),
    ] {
        let result = ops.invoke(tool, args).await;
        assert_eq!(result.structured_content.unwrap()["status"], status);
    }
    assert_eq!(
        *probe.calls.lock().unwrap(),
        [false, false, true, false, false, false]
    );
    assert!(hub.writes().is_empty());
}

fn signal_rule() -> Value {
    json!({"id":"demo","cfg":{"id":"demo","enable":true,"userData":{"name":"demo"}},"nodes":[
      {"id":"pulse","type":"varChange","cfg":{"name":"varChange","version":1},"props":{"scope":"global","id":"camMaxReturn","operator":">","v1":0,"preload":false,"varType":"number"},"inputs":{},"outputs":{"output":["home.trigger"]}},
      {"id":"home","type":"deviceOutput","cfg":{"name":"deviceOutput","version":1},"props":{"did":"202","siid":10,"piid":2,"value":1},"inputs":{"trigger":null},"outputs":{"output":[]}}
    ]})
}

fn signal_fixture() -> (Operations, Arc<support::Fake>) {
    let (ops, hub) = support::isolated(true);
    let c = Camera::new(DID.to_owned(), Box::<Probe>::default())
        .unwrap()
        .with_peers(vec![("202".to_owned(), "xiaomi.camera.pc02".to_owned())])
        .unwrap();
    let ops = Arc::into_inner(ops).unwrap().with_camera(Some(c));
    hub.install_signal_fixture(signal_rule());
    (ops, hub)
}

#[tokio::test]
async fn repeat_return_rearms_the_gateway_and_checks_the_last_event() {
    let (ops, hub) = signal_fixture();
    login(&ops).await;
    let graph = "demo".parse().unwrap();
    for (generation, marker) in [(2, 17), (1, 19)] {
        assert_eq!(
            ops.return_signal(&graph, generation, "202", marker).await,
            None
        );
    }
    assert!(hub.writes().is_empty());
    for expected in [1, 3, 5] {
        assert_eq!(ops.return_signal(&graph, 1, "202", 17).await, Some(true));
        assert_eq!(hub.writes().len(), expected);
    }
}

#[tokio::test]
async fn return_reasons_reject_without_exposing_raw_hub_errors() {
    let (ops, hub) = signal_fixture();
    let graph = "demo".parse().unwrap();
    assert_eq!(
        ops.try_return_signal(&graph, 1, "202", 17).await,
        Err("disconnected")
    );
    login(&ops).await;
    assert_eq!(
        ops.try_return_signal(&graph, 1, "203", 17).await,
        Err("cameraUnbound")
    );
    let guard = hub.writer().lock().await;
    assert_eq!(
        ops.try_return_signal(&graph, 1, "202", 17).await,
        Err("writerBusy")
    );
    drop(guard);
    assert_eq!(
        ops.try_return_signal(&graph, 2, "202", 17).await,
        Err("leaseChanged")
    );
    assert_eq!(
        ops.try_return_signal(&graph, 1, "202", 18).await,
        Err("markerChanged")
    );
    let other = "other".parse().unwrap();
    assert_eq!(
        ops.try_return_signal(&other, 1, "202", 17).await,
        Err("readFailed")
    );
    for enabled in [true, false] {
        let mut rule = signal_rule();
        if enabled {
            rule["nodes"][0]["outputs"]["output"] = json!([]);
        } else {
            rule["cfg"]["enable"] = json!(false);
        }
        hub.install_signal_fixture(rule);
        assert_eq!(
            ops.try_return_signal(&graph, 1, "202", 17).await,
            Err("graphInactive")
        );
        assert_eq!(ops.return_signal(&graph, 1, "202", 17).await, None);
    }
    assert!(hub.writes().is_empty());
}

#[tokio::test(start_paused = true)]
async fn rearm_requires_a_confirmed_neutral_value_before_dispatch() {
    let (ops, hub) = signal_fixture();
    login(&ops).await;
    let graph = "demo".parse().unwrap();
    assert_eq!(ops.try_return_signal(&graph, 1, "202", 17).await, Ok(true));
    let pending = ops.try_return_signal(&graph, 1, "202", 17);
    tokio::pin!(pending);
    // Hold the signal in its 40 ms neutral interval and simulate a concurrent edit.
    tokio::select! {
        biased;
        result=&mut pending=>panic!("unexpected dispatch: {result:?}"),
        _=tokio::time::sleep(std::time::Duration::from_millis(10))=>{}
    }
    assert_eq!(hub.writes().len(), 2);
    let edited = ops
        .invoke(
            "mijia_set_variable",
            json!({"scope":"global","id":"camMaxReturn","value":23}),
        )
        .await;
    assert_eq!(edited.structured_content.unwrap()["success"], true);
    assert_eq!(pending.await, Err("rearmUnconfirmed"));
    assert_eq!(hub.writes().len(), 3);
}
