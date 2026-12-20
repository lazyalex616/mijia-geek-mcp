use super::*;
const HUB: HubIdentity = HubIdentity([1; 32]);
fn view(book: Book) -> Session {
    Session {
        slot: "test".into(),
        book,
        flushed: None,
        unavailable: false,
    }
}
fn sample() -> Value {
    json!({"devices":[{"did":"private.id","name":"private.room","online":true,"properties":[
        {"name":"temperature","siid":3,"piid":1001,"value":22.007,"source":"hub","transport":"native_mips"},
        {"siid":3,"piid":1002,"error":"timeout"},
        {"siid":3,"piid":1003,"source":"hub","value":21.9,"cached":true}
    ]}]})
}
#[test]
fn observations_and_qualification_are_not_executions() {
    let mut b = Book::default();
    let d = sample();
    b.observe(HUB, "mijia_get_properties", &json!({}), &d, 20, 1);
    let capabilities = json!({"devices":[{"did":"private.id","properties":[{"siid":3,"piid":1001,"allowed":true}]}]});
    b.observe(
        HUB,
        "mijia_control_capabilities",
        &json!({}),
        &capabilities,
        40,
        2,
    );
    let mut cmd = json!({"localOnly":true,"items":[{"did":"private.id","siid":3,"piid":1001,"status":"preview",
        "transport":"native_mips","value":22.007}]});
    assert!(!b.observe(HUB, "mijia_control", &json!({}), &cmd, 45, 3));
    assert_eq!(b.total.calls, 3);
    assert_eq!(b.total.timeouts, 1);
    assert_eq!(b.total.failures, 1);
    assert_eq!(b.total.eligible, 1);
    assert_eq!(b.total.previews, 1);
    assert_eq!(b.total.read_samples, 1);
    assert_eq!(b.total.cached_samples, 1);
    assert_eq!(b.total.verified_writes, 0);
    assert_eq!(b.total.view()["meanLatencyMs"], 35);
    let item = &mut cmd["items"][0];
    item["status"] = json!("verified");
    item["actual"] = json!(22.007);
    item["readbackTransport"] = json!("native_mips");
    cmd["execute"] = json!(true);
    let exec = json!({"execute":true});
    assert!(b.observe(HUB, "mijia_control", &exec, &cmd, 32, 4));
    assert_eq!(b.total.verified_writes, 1);
    cmd["items"][0]["readbackTransport"] = json!("ha_adapter");
    b.observe(HUB, "mijia_control", &exec, &cmd, 32, 5);
    assert_eq!(b.total.verified_writes, 1);
    assert_eq!(b.total.uncertain, 1);
    let raw = serde_json::to_string(&b).unwrap();
    for marker in ["private", "22.007", "temperature", "21.9", "native_mips"] {
        assert!(!raw.contains(marker))
    }
    let restored: Book = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        restored.devices[&digest(HUB, "hub", "private.id")].ports["3/1001"].last_verified,
        4
    );
    let report = view(restored)
        .view(
            6,
            &Index::new(),
            Some(&digest(HUB, "hub", "private.id")),
            false,
            true,
            &Default::default(),
        )
        .unwrap();
    assert_eq!(report["devices"][0]["portCount"], 3);
    assert_eq!(report["summary"]["verifiedWrites"], 1);
    assert!(report["issues"].as_array().unwrap().is_empty());
}
#[test]
fn vrf_identity_faults_intervals_and_no_raw_fields() {
    let mut b = Book::default();
    let now = DAY * 2;
    let id = "abc01234867528391113746309826731";
    let mut input = json!({"localOnly":true,"transport":"native_miio","devices":[
        {"deviceKey":id,"online":true,"transport":"native_miio","fault":1,"power":false,"allowed":["power"]}]});
    for i in 1..=3 {
        b.observe(HUB, "mijia_climate", &json!({}), &input, 1, now + i);
    }
    assert_eq!(b.total.eligible, 3);
    assert_eq!(b.total.fault_incidents, 1);
    assert_eq!(b.total.read_samples, 6);
    assert_eq!(b.total.verified_writes, 0);
    let stored = digest(HUB, "vrf", id);
    assert_ne!(stored, digest(HubIdentity([2; 32]), "vrf", id));
    assert_ne!(stored, digest(HUB, "hub", id));
    assert!(b.devices[&stored].active_fault(now + 4));
    input["devices"][0]["online"] = json!(false);
    b.observe(HUB, "mijia_climate", &json!({}), &input, 1, now + 5);
    input["devices"][0]["online"] = json!(true);
    input["devices"][0]["fault"] = json!(0);
    for i in 1..=10 {
        b.observe(HUB, "mijia_climate", &json!({}), &input, 1, now + i * DAY);
    }
    assert_eq!(b.total.online_transitions, 2);
    assert_eq!(b.daily.len(), 7);
    assert_eq!(b.devices[&stored].daily.len(), 7);
    assert!(!b.devices[&stored].active_fault(now + 10 * DAY));
    assert!(!serde_json::to_string(&b).unwrap().contains(id));
}
#[test]
fn timeout_counts_whole_calls_and_ignores_unsupported_sources() {
    assert!(!collect::accepted("mijia_auth", &json!({})));
    assert!(!collect::accepted(
        "mijia_control",
        &json!({"automation":{"op":"pause"}})
    ));
    let mut b = Book::default();
    let reply = json!({"devices":[{"did":"A","properties":[{"siid":1,"piid":2,"error":"timeout"},{"siid":1,"piid":3,"error":"timeout"}]},
        {"did":"B","properties":[{"siid":1,"piid":2,"source":"cloud","value":4}]}]});
    for i in 0..3 {
        b.observe(HUB, "mijia_snapshot", &json!({}), &reply, 125, i);
    }
    assert_eq!(b.total.timeouts, 3);
    assert_eq!(b.total.calls, 3);
    assert_eq!(b.total.read_samples, 0);
    let report = view(b)
        .view(5, &Index::new(), None, true, true, &Default::default())
        .unwrap();
    assert_eq!(report["summary"]["repeatedFailures"], 1);
    assert_eq!(report["summary"]["timeoutPercent"], 100.0);
    assert_eq!(report["devices"], json!([]));
}

use mijia_service::{
    ports::{
        Clock, Connections, Lease, LoginCode, Models, Operation, Owner, RandomIds, State, Update,
    },
    samples::{Archive, ArchivedHistory, ArchivedPoint, HistoryQuery},
    telemetry::Reader,
};
use std::sync::{
    Arc, Mutex as StdMutex,
    atomic::{AtomicU64, Ordering::Relaxed},
};
struct Stub {
    pending: StdMutex<Value>,
    clock: AtomicU64,
    stores: AtomicU64,
    writer: Mutex<()>,
}
impl Clock for Stub {
    fn millis(&self) -> u64 {
        self.clock.load(Relaxed)
    }
}
impl Connections for Stub {
    fn writer(&self) -> &Mutex<()> {
        &self.writer
    }
    fn active(&self) -> Option<Lease> {
        None
    }
    fn login(&self, _: String, _: LoginCode, _: bool) -> Operation<'_, ()> {
        panic!()
    }
    fn disconnect(&self) -> Operation<'_, ()> {
        panic!()
    }
}
impl Models for Stub {
    fn definition(&self, _: String) -> Operation<'_, Arc<Value>> {
        panic!("no model requests")
    }
}
struct Dummy;
impl Archive for Dummy {
    fn append(&self, _: HubIdentity, _: Vec<ArchivedPoint>, _: u64) -> Result<()> {
        panic!("metrics are separate from readings")
    }
    fn load(&self, _: HubIdentity, _: &HistoryQuery) -> Result<ArchivedHistory> {
        panic!()
    }
}
impl State for Stub {
    fn archive(&self) -> Option<Arc<dyn Archive>> {
        Some(Arc::new(Dummy))
    }
    fn claim_writer(&self) -> Operation<'_, Box<dyn Owner>> {
        panic!()
    }
    fn read(&self, doc: Document) -> Operation<'_, Value> {
        assert_eq!(doc, Document::Measurements);
        Box::pin(async { Ok(self.pending.lock().unwrap().clone()) })
    }
    fn update(&self, doc: Document, edit: Update) -> Operation<'_, Value> {
        assert_eq!(doc, Document::Measurements);
        self.stores.fetch_add(1, Relaxed);
        Box::pin(async move { edit(&mut self.pending.lock().unwrap()) })
    }
    fn claim(&self, _: uuid::Uuid) -> Operation<'_, Box<dyn Owner>> {
        panic!()
    }
}
struct Scope(HubIdentity);
impl Reader for Scope {
    fn identity(&self) -> HubIdentity {
        self.0
    }
    fn fetch(&self, _: Value) -> Operation<'_, Value> {
        panic!("no network fetch for metrics")
    }
}

#[tokio::test]
async fn measurements_isolate_hubs_and_coalesce_hot_reads() {
    let peer = Arc::new(Stub {
        pending: StdMutex::new(json!({})),
        clock: AtomicU64::new(DAY),
        stores: AtomicU64::new(0),
        writer: Mutex::new(()),
    });
    let open = |hub| {
        Operations::new(
            peer.clone(),
            peer.clone(),
            peer.clone(),
            peer.clone(),
            Arc::new(RandomIds),
            None,
        )
        .with_reader(Some(Arc::new(Scope(hub))))
    };
    let ops = open(HUB);
    let args = json!({"device":"private.room"});
    let query = json!({"summaryOnly":true});
    for _ in 0..40 {
        ops.record_metrics("mijia_get_properties", &args, &sample(), 11)
            .await
    }
    assert_eq!(peer.stores.load(Relaxed), 1);
    assert_eq!(ops.metrics(&query).await.unwrap()["summary"]["calls"], 40);
    peer.clock.fetch_add(WRITE_MS, Relaxed);
    ops.record_metrics("mijia_get_properties", &args, &sample(), 11)
        .await;
    assert_eq!(peer.stores.load(Relaxed), 2);
    let report = open(HUB).metrics(&query).await.unwrap();
    assert_eq!(report["summary"]["calls"], 41);
    assert_eq!(report["summary"]["readSamples"], 41);
    assert!(report["persistent"] == true);
    assert_eq!(
        open(HubIdentity([7; 32])).metrics(&query).await.unwrap()["summary"]["calls"],
        0
    );
    assert!(!peer.pending.lock().unwrap().to_string().contains("private"));
}
