//! Cold boot and recovery across the public Operations contract. All devices,
//! stored data, authorizations and Geek connections are in-memory fixtures.
#[allow(dead_code)]
mod support;

use mijia_mcp::tools::Operations;
use mijia_service::{
    control::{
        Address, Command,
        climate::{VrfRoster, VrfUnit},
    },
    ports::{
        Connections, Document, HubIdentity, LoginCode, Models, Operation, Owner, RandomIds, State,
        Update, WallClock,
    },
    telemetry::Reader,
};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::Notify;
use uuid::Uuid;

const HOME: HubIdentity = HubIdentity([7; 32]);
const OTHER: HubIdentity = HubIdentity([8; 32]);
const MODEL: &str = "pmfbj.light.xsx340";

struct Disk {
    peer: Arc<support::Fake>,
    directory: Mutex<Value>,
    loaded: Notify,
    cached: AtomicUsize,
}
impl State for Disk {
    fn claim_writer(&self) -> Operation<'_, Box<dyn Owner>> {
        self.peer.claim_writer()
    }
    fn claim(&self, id: Uuid) -> Operation<'_, Box<dyn Owner>> {
        self.peer.claim(id)
    }
    fn read(&self, doc: Document) -> Operation<'_, Value> {
        if doc != Document::LocalRoster {
            return self.peer.read(doc);
        }
        Box::pin(async move {
            self.loaded.notify_one();
            Ok(self.directory.lock().unwrap().clone())
        })
    }
    fn update(&self, doc: Document, edit: Update) -> Operation<'_, Value> {
        if doc != Document::LocalRoster {
            return self.peer.update(doc, edit);
        }
        Box::pin(async move { edit(&mut self.directory.lock().unwrap()) })
    }
}
impl Models for Disk {
    fn cached(&self, urn: String) -> Operation<'_, Arc<Value>> {
        self.cached.fetch_add(1, Ordering::SeqCst);
        self.peer.definition(urn)
    }
    fn definition(&self, _: String) -> Operation<'_, Arc<Value>> {
        panic!("the disconnected directory must never request a cloud definition")
    }
}

struct Native {
    id: HubIdentity,
    starts: AtomicUsize,
    sends: AtomicUsize,
    power: AtomicBool,
    vrf_reads: AtomicUsize,
    available: AtomicBool,
}
impl Reader for Native {
    fn identity(&self) -> HubIdentity {
        self.id
    }
    fn native_hub(&self) -> bool {
        true
    }
    fn start_native(&self) {
        self.starts.fetch_add(1, Ordering::SeqCst);
    }
    fn native_vrf(&self) -> Option<VrfRoster> {
        Some(VrfRoster {
            parent: "42".into(),
            units: vec![VrfUnit {
                did: "proxy.42.3".into(),
                name: "Studio AC".into(),
                room: "Studio".into(),
            }],
        })
    }
    fn allows(&self, a: &Address) -> bool {
        matches!(a,Address::Property{did,siid:2,piid:1} if did=="lamp")
    }
    fn control(&self, command: Command) -> Operation<'_, Value> {
        Box::pin(async move {
            assert!(self.available.load(Ordering::SeqCst));
            assert!(self.allows(command.address()));
            self.sends.fetch_add(1, Ordering::SeqCst);
            self.power
                .store(command.wire()["value"].as_bool().unwrap(), Ordering::SeqCst);
            Ok(json!({"transport":"native_mips","status":"accepted","code":0}))
        })
    }
    fn fetch(&self, req: Value) -> Operation<'_, Value> {
        Box::pin(async move {
            match req["op"].as_str().unwrap() {
                "routes" => Ok(
                    json!({"hubTransport":"native_mips","vrfTransport":"native_miio",
                    "haAdapterConfigured":false,"connected":self.available.load(Ordering::SeqCst),
                    "devices":[{"did":"lamp","hubRead":true,"hubPush":true,"model":MODEL,"online":true},
                        {"did":"replaced","model":"foreign.light","online":true,"hubRead":true},
                        {"did":"new-only","model":MODEL,"online":true,"hubRead":true}]}),
                ),
                "read" => {
                    assert_eq!(req["items"], json!([{"did":"lamp","siid":2,"piid":1}]));
                    assert_ne!(req["allowHa"], true);
                    Ok(
                        json!({"items":[{"did":"lamp","siid":2,"piid":1,"value":self.power.load(Ordering::SeqCst),
                        "source":"hub","transport":"native_mips"}]}),
                    )
                }
                "vrf_read" => {
                    self.vrf_reads.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(req["did"], "proxy.42.3");
                    Ok(
                        json!({"parent":"42","route":"vrf_lan","transport":"native_miio",
                        "devices":[{"did":"proxy.42.3","name":"Studio AC","roomName":"Studio",
                        "online":true,"model":"090615.aircondition.ktf",
                        "values":{"2/1":false,"2/2":0,"2/3":0,"2/4":25,"3/2":1,"4/2":27}}]}),
                    )
                }
                "events" => Ok(json!({"cursor":"e.0","items":[]})),
                "signals" => Ok(
                    json!({"cursor":"s.1","gap":false,"subscriptions":1,"items":[
                        {"eventId":"s.1","observedAt":42,"did":"lamp","siid":2,"eiid":7,"source":"hub_signal","transport":"native_mips"}
                    ]}),
                ),
                _ => panic!("unexpected request"),
            }
        })
    }
}

struct Fixture {
    ops: Arc<Operations>,
    reader: Arc<Native>,
    disk: Arc<Disk>,
    watch: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.watch.abort()
    }
}
impl Fixture {
    async fn start(stored: HubIdentity, native: HubIdentity) -> Self {
        let (_, peer) = support::isolated(true);
        let devices = json!({
            "lamp":{"name":"Stored light","model":MODEL,"urn":"urn:test:light","roomName":"Studio","online":false},
            "replaced":{"name":"Old light","model":MODEL,"urn":"urn:test:light"},
            "removed":{"name":"Removed light","model":MODEL,"urn":"urn:test:light"}
        });
        let disk = Arc::new(Disk {
            directory: Mutex::new(json!({"version":1,"hub":stored,"devices":devices})),
            peer,
            loaded: Notify::new(),
            cached: AtomicUsize::default(),
        });
        let reader = Arc::new(Native {
            id: native,
            starts: AtomicUsize::default(),
            sends: AtomicUsize::default(),
            power: AtomicBool::default(),
            vrf_reads: AtomicUsize::default(),
            available: AtomicBool::new(true),
        });
        let ops = Arc::new(
            Operations::new(
                disk.peer.clone(),
                disk.clone(),
                disk.clone(),
                Arc::new(WallClock),
                Arc::new(RandomIds),
                None,
            )
            .with_reader(Some(reader.clone())),
        );
        let watch = tokio::spawn(ops.clone().watch_properties());
        tokio::time::timeout(std::time::Duration::from_secs(3), disk.loaded.notified())
            .await
            .expect("startup must restore the local roster even without a Geek login");
        assert_eq!(reader.starts.load(Ordering::SeqCst), 1);
        assert!(disk.peer.active().is_none());
        Self {
            ops,
            reader,
            disk,
            watch,
        }
    }
    async fn call(&self, name: &str, args: Value) -> Value {
        let result = self.ops.invoke(name, args).await;
        assert_ne!(result.is_error, Some(true), "{name}: {result:?}");
        result
            .structured_content
            .expect("expected structured reply")
    }
    async fn refuse(&self, name: &str, args: Value) {
        let result = self.ops.invoke(name, args).await;
        assert_eq!(result.is_error, Some(true), "{name}: {result:?}");
    }
    async fn reconnect(&self) {
        self.disk
            .peer
            .login(
                "http://hub.invalid".into(),
                LoginCode::parse("0".repeat(6)).unwrap(),
                false,
            )
            .await
            .unwrap();
    }
    async fn ac(&self) {
        let ac = self
            .call("mijia_climate", json!({"device":"Studio AC"}))
            .await;
        assert_eq!(ac["transport"], "native_miio");
        assert_eq!(ac["complete"], true);
        assert_eq!(ac["devices"][0]["roomTemperature"], 27);
    }
}
fn switch() -> Value {
    json!({"execute":true,"items":[{"device":"lamp","property":"light/on","value":true}]})
}

#[tokio::test(start_paused = true)]
async fn cold_directory_uses_only_verified_routes_and_disk_models() {
    let f = Fixture::start(HOME, HOME).await;
    assert_eq!(f.call("mijia_status", json!({})).await["connected"], false);
    let list = f.call("mijia_get_devices", json!({})).await;
    // Do not auto-enroll devices seen only on the wire, resurrect deleted
    // devices from disk, or bind a replaced model to a cached name.
    assert_eq!(list["devices"].as_array().unwrap().len(), 1);
    assert_eq!(list["devices"][0]["name"], "Stored light");
    assert_eq!(list["devices"][0]["online"], true);
    let sources = f.call("mijia_get_data_sources", json!({})).await;
    assert_eq!(sources["cloudReads"], false);
    assert_eq!(sources["haAdapterConfigured"], false);
    assert_eq!(sources["localReadDevices"], 1);
    let state = f
        .call(
            "mijia_get_properties",
            json!({"device":"lamp","properties":["light/on"]}),
        )
        .await;
    assert_eq!(state["devices"][0]["properties"][0]["value"], false);
    let reply = f.call("mijia_control", switch()).await;
    assert_eq!(reply["items"][0]["status"], "verified", "{reply}");
    assert_eq!(reply["items"][0]["actual"], true);
    assert_eq!(reply["items"][0]["readbackTransport"], "native_mips");
    assert_eq!(f.reader.sends.load(Ordering::SeqCst), 1);
    assert!(f.disk.cached.load(Ordering::SeqCst) > 0);
    let signal = f.call("mijia_status", json!({"section":"events"})).await;
    assert_eq!(signal["local"]["items"][0]["eiid"], 7);
    assert_eq!(signal["local"]["items"][0]["name"], "Stored light");
    f.ac().await;
    f.refuse("mijia_get_graphs", json!({})).await;
    f.refuse("mijia_set_variable", json!({"id":"test","value":9}))
        .await;
    assert!(f.disk.peer.writes().is_empty());
}

#[tokio::test(start_paused = true)]
async fn foreign_roster_or_disconnected_mips_cannot_dispatch_but_vrf_remains_available() {
    for stored in [OTHER, HOME] {
        let f = Fixture::start(stored, HOME).await;
        if stored == HOME {
            f.reader.available.store(false, Ordering::SeqCst);
        }
        f.refuse("mijia_control", switch()).await;
        f.refuse("mijia_get_devices", json!({"refresh":true})).await;
        assert_eq!(f.reader.sends.load(Ordering::SeqCst), 0);
        f.ac().await;
        assert_eq!(f.reader.vrf_reads.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn geek_session_takes_priority_then_local_fallback_resumes_after_loss() {
    let f = Fixture::start(HOME, HOME).await;
    assert_eq!(
        f.call("mijia_get_devices", json!({})).await["devices"][0]["name"],
        "Stored light"
    );
    f.reconnect().await;
    assert_eq!(f.call("mijia_status", json!({})).await["connected"], true);
    assert_eq!(
        f.call("mijia_get_devices", json!({})).await["devices"][0]["name"],
        "Light"
    );
    f.call("mijia_get_graphs", json!({})).await;
    f.disk.peer.disconnect().await.unwrap();
    f.refuse("mijia_get_graphs", json!({})).await;
    assert_eq!(
        f.call("mijia_get_devices", json!({})).await["devices"][0]["name"],
        "Stored light"
    );
    assert_eq!(f.reader.starts.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn trusted_geek_refresh_replaces_only_the_sanitized_standby_roster() {
    let f = Fixture::start(OTHER, HOME).await;
    f.refuse("mijia_get_devices", json!({})).await;
    f.disk.peer.replace_devices(json!({"devList":{"lamp":{
        "name":"Renamed","model":MODEL,"urn":"urn:test:light","online":false,"token":"test"
    }}}));
    f.reconnect().await;
    // Wait for the first poll with an authenticated matching hub.
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    let snapshot = f.disk.directory.lock().unwrap().clone();
    assert_eq!(snapshot["hub"], json!(HOME));
    assert_eq!(
        snapshot["devices"]["lamp"],
        json!({"name":"Renamed","model":MODEL,"urn":"urn:test:light"})
    );
    f.disk.peer.disconnect().await.unwrap();
    let list = f.call("mijia_get_devices", json!({})).await;
    assert_eq!(list["devices"][0]["name"], "Renamed");
    assert_eq!(list["devices"][0]["online"], true);
}

#[tokio::test(start_paused = true)]
async fn active_foreign_geek_session_blocks_native_routes() {
    let f = Fixture::start(OTHER, OTHER).await;
    f.ac().await;
    f.reconnect().await;
    f.refuse("mijia_climate", json!({"device":"Studio AC"}))
        .await;
    f.refuse("mijia_status", json!({"section":"events"})).await;
    assert_eq!(f.reader.vrf_reads.load(Ordering::SeqCst), 1);
    assert_eq!(f.reader.sends.load(Ordering::SeqCst), 0);
    assert!(f.disk.peer.writes().is_empty());
}
