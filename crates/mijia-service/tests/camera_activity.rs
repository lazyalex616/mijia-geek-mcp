//! The status reporter may run during a write. Other camera operations stay exclusive.
//! Synthetic devices only. No real clock delays, network, secrets or persistence.
use mijia_service::{
    Error,
    commit::{
        Coordinator,
        camera::{CalibrationPort, Camera, MODEL, Status},
    },
    inventory::Inventory,
    ports::*,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
    time::Duration,
};
use uuid::Uuid;

#[derive(Default)]
struct Gateway {
    writer: tokio::sync::Mutex<()>,
    generation: AtomicU64,
    offline: AtomicBool,
    reads: AtomicU64,
    calls: AtomicU64,
    replace_on_read: AtomicBool,
    replace_on_report: AtomicBool,
    devices: Mutex<Value>,
}

struct Client(Arc<Gateway>);

impl HubReader for Gateway {
    fn read(&self, method: ReadMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        Box::pin(async move {
            assert_eq!(method, ReadMethod::GetDevList);
            self.reads.fetch_add(1, SeqCst);
            tokio::task::yield_now().await;
            if self.replace_on_read.load(SeqCst) {
                self.generation.fetch_add(1, SeqCst);
            }
            Ok(self.devices.lock().unwrap().clone())
        })
    }
}
impl Hub for Gateway {
    fn identity(&self) -> Option<HubIdentity> {
        Some(HubIdentity([1; 32]))
    }
    fn is_connected(&self) -> bool {
        !self.offline.load(SeqCst)
    }
    fn close(&self) -> Operation<'_, ()> {
        panic!("unexpected close")
    }
    fn write(&self, _: WriteMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        panic!("unexpected write")
    }
}
impl Models for Gateway {
    fn definition(&self, _: String) -> Operation<'_, Arc<Value>> {
        panic!("unexpected definition")
    }
}
impl State for Gateway {
    fn claim_writer(&self) -> Operation<'_, Box<dyn Owner>> {
        panic!("unexpected claim")
    }
    fn read(&self, _: Document) -> Operation<'_, Value> {
        panic!("unexpected read")
    }
    fn update(&self, _: Document, _: Update) -> Operation<'_, Value> {
        panic!("unexpected update")
    }
    fn claim(&self, _: Uuid) -> Operation<'_, Box<dyn Owner>> {
        panic!("unexpected claim")
    }
}
impl Connections for Client {
    fn writer(&self) -> &tokio::sync::Mutex<()> {
        &self.0.writer
    }
    fn active(&self) -> Option<Lease> {
        Some(Lease {
            generation: self.0.generation.load(SeqCst),
            hub: self.0.clone(),
        })
    }
    fn login(&self, _: String, _: LoginCode, _: bool) -> Operation<'_, ()> {
        panic!("unexpected login")
    }
    fn disconnect(&self) -> Operation<'_, ()> {
        panic!("unexpected disconnect")
    }
}
impl CalibrationPort for Client {
    fn control<'a>(&'a self, did: &'a str, args: &'a Value) -> Operation<'a, Value> {
        Box::pin(async move {
            assert_eq!(args["op"], "activity");
            self.0.calls.fetch_add(1, SeqCst);
            if self.0.replace_on_report.load(SeqCst) {
                self.0.generation.fetch_add(1, SeqCst);
            }
            Ok(json!({"did":did}))
        })
    }
    fn request<'a>(&'a self, _: &'a str, _: bool) -> Operation<'a, Status> {
        panic!("unexpected calibration")
    }
}

fn fixture() -> (Arc<Gateway>, Camera, Coordinator) {
    let gw = Arc::new(Gateway::default());
    *gw.devices.lock().unwrap() = json!({"devList":{
        "101":{"did":101,"model":MODEL,"online":true},
        "202":{"did":"202","model":"xiaomi.camera.pc02","online":true}
    }});
    let client = Arc::new(Client(gw.clone()));
    let inv = Arc::new(Inventory::new(
        client.active().unwrap(),
        Arc::new(WallClock),
        gw.clone(),
    ));
    let coord = Coordinator::new(client, inv, gw.clone(), Arc::new(WallClock));
    let camera = Camera::new("101".into(), Box::new(Client(gw.clone())))
        .unwrap()
        .with_peers(vec![("202".into(), "xiaomi.camera.pc02".into())])
        .unwrap();
    (gw, camera, coord)
}

#[tokio::test]
async fn only_activity_can_run_during_a_write_and_overlapping_reads_share_one_fetch() {
    let (gw, cam, coord) = fixture();
    let _guard = gw.writer.lock().await;
    let activity = json!({"op":"activity"});
    let peer = json!({"op":"activity","execute":false});
    let (a, b) = tokio::join!(
        coord.camera_control(&cam, "101", &activity),
        coord.camera_control(&cam, "202", &peer)
    );
    assert_eq!(a.unwrap()["did"], "101");
    assert_eq!(b.unwrap()["did"], "202");
    assert_eq!(gw.reads.load(SeqCst), 1);
    for op in [
        "list",
        "position",
        "alignment",
        "nudge",
        "goto",
        "add",
        "update",
        "delete",
    ] {
        assert!(matches!(
            coord.camera_control(&cam, "101", &json!({"op":op})).await,
            Err(Error::Busy(_))
        ));
    }
    assert!(matches!(
        coord
            .camera_control(&cam, "101", &json!({"op":"nudge","execute":true}))
            .await,
        Err(Error::Busy(_))
    ));
    assert!(matches!(
        coord.calibrate_camera(&cam, "101", true).await,
        Err(Error::Busy(_))
    ));
    assert!(matches!(
        coord
            .camera_control(&cam, "101", &json!({"op":"activity","execute":true}))
            .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(gw.reads.load(SeqCst), 1);
    assert_eq!(gw.calls.load(SeqCst), 2);
}

#[tokio::test]
async fn activity_keeps_fresh_identity_model_online_and_connection_checks() {
    let (gw, cam, coord) = fixture();
    let activity = json!({"op":"activity"});
    let query = || coord.camera_control(&cam, "101", &activity);
    assert!(query().await.is_ok());
    assert!(matches!(
        coord.camera_control(&cam, "303", &activity).await,
        Err(Error::Invalid(_))
    ));
    for invalid in [
        json!({"did":"101","model":MODEL,"online":false}),
        json!({"did":"202","model":MODEL,"online":true}),
        json!({"did":"101","model":"other","online":true}),
    ] {
        gw.devices.lock().unwrap()["devList"]["101"] = invalid;
        assert!(query().await.is_err());
    }
    gw.offline.store(true, SeqCst);
    assert!(matches!(query().await, Err(Error::Disconnected)));
    assert_eq!(gw.reads.load(SeqCst), 4);
    assert_eq!(gw.calls.load(SeqCst), 1);
}

#[tokio::test]
async fn activity_rejects_replacement_during_either_await() {
    for during_read in [true, false] {
        let (gw, cam, coord) = fixture();
        gw.replace_on_read.store(during_read, SeqCst);
        gw.replace_on_report.store(!during_read, SeqCst);
        assert!(matches!(
            coord
                .camera_control(&cam, "101", &json!({"op":"activity"}))
                .await,
            Err(Error::Replaced)
        ));
        assert_eq!(gw.calls.load(SeqCst), u64::from(!during_read));
    }
}
