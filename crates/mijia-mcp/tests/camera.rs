//! All requests use a synthetic inventory and a memory-only calibration port.
#[allow(dead_code)]
mod support;

use mijia_mcp::tools::Operations;
use mijia_service::{
    commit::camera::{CalibrationPort, Camera, MODEL, Status},
    ports::{Connections, Operation},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const TOOL: &str = "mijia_calibrate_camera";
const DID: &str = "101";

#[derive(Default, Clone)]
struct Probe {
    calls: Arc<Mutex<Vec<bool>>>,
    reply: Arc<Mutex<Option<Status>>>,
}

impl CalibrationPort for Probe {
    fn request<'a>(&'a self, did: &'a str, execute: bool) -> Operation<'a, Status> {
        assert_eq!(did, DID);
        self.calls.lock().unwrap().push(execute);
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
