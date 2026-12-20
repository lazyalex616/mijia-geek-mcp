use super::*;
use mijia_rules::{revision::Revisions, text::Context};
use mijia_service::ports::{
    Clock, Connections, Document, Hub, HubIdentity, HubReader, Lease, LoginCode, Models, Operation,
    Owner, RandomIds, State, Update, WriteMethod,
};
use std::{
    fs,
    io::Write,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};
use uuid::Uuid;

const URN: &str = "urn:miot-spec-v2:device:light:0000A001:example-light:2";

fn definition() -> Value {
    json!({"type":URN,"services":[
        {"iid":2,"type":"urn:miot-spec-v2:service:light:100","properties":[
            {"iid":1,"type":"urn:miot-spec-v2:property:on:123","format":"bool","access":["read","write"]}]},
        {"iid":3,"type":"urn:miot-spec-v2:service:temperature-humidity-sensor:101","properties":[
            {"iid":1001,"type":"urn:miot-spec-v2:property:temperature:124","format":"float","access":["read"]}],
            "events":[{"iid":1012,"type":"urn:miot-spec-v2:event:click:111","arguments":[]}]}
    ]})
}

fn policy(kind: Kind) -> Value {
    let mut row = json!({"name":"test","graph":"demo","hash":"0123456789abcdef","kind":kind,"did":"fixture1","siid":3});
    match kind {
        Kind::Light => {
            row["writable"] = json!(true);
            row["siid"] = json!(2);
            row["piid"] = json!(1)
        }
        Kind::Temperature => row["piid"] = json!(1001),
        Kind::Event => row["eiid"] = json!(1012),
        _ => unreachable!(),
    }
    json!({"hub_did":"42","bindings":[row]})
}

fn parse(raw: &Value) -> Policy {
    Policy::parse(raw.to_string().as_bytes(), "42").unwrap()
}

#[test]
fn rejects_foreign_duplicate_and_inconsistent_permissions() {
    let raw = policy(Kind::Temperature);
    assert!(Policy::parse(raw.to_string().as_bytes(), "43").is_err());
    for (field, value) in [
        ("did", json!("proxy.52.1")),
        ("siid", json!(0)),
        ("writable", json!(true)),
        ("eiid", json!(1)),
        ("url", json!("fake")),
        ("hash", json!("bad")),
        ("name", json!("../x")),
    ] {
        let mut bad = raw.clone();
        bad["bindings"][0][field] = value;
        assert!(
            Policy::parse(bad.to_string().as_bytes(), "42").is_err(),
            "{field}"
        );
    }
    let mut bad = raw.clone();
    bad["bindings"]
        .as_array_mut()
        .unwrap()
        .push(raw["bindings"][0].clone());
    assert!(Policy::parse(bad.to_string().as_bytes(), "42").is_err());
    assert!(scalar(Kind::Light, json!(2)).is_err());
    assert!(scalar(Kind::Temperature, json!("secret")).is_err());
    assert!(number(&json!("-1")).is_err());
}

struct Peer {
    graph: Mutex<Value>,
    values: Mutex<Value>,
    pending: Mutex<Value>,
    writes: Mutex<Vec<String>>,
    now: AtomicU64,
    current: AtomicBool,
    enabled: AtomicBool,
    generation: AtomicU64,
    scenario: &'static str,
    graph_reads: AtomicU64,
}

impl HubReader for Peer {
    fn read(&self, method: ReadMethod, args: Value, _: Duration) -> Operation<'_, Value> {
        Box::pin(async move {
            match method {
                ReadMethod::GetGraphList => {
                    Ok(json!([{"id":"demo","enable":self.enabled.load(Relaxed)}]))
                }
                ReadMethod::GetGraph => {
                    assert_eq!(args, json!({"id":"demo"}));
                    let n = self.graph_reads.fetch_add(1, Relaxed);
                    let mut graph = self.graph.lock().unwrap().clone();
                    if self.scenario == "replaced" {
                        self.generation.fetch_add(1, Relaxed);
                    }
                    if self.scenario == "edited" && n == 1 {
                        graph["nodes"][0]["props"]["v1"] = json!(1)
                    }
                    Ok(graph)
                }
                ReadMethod::GetDevList => Ok(json!({"devList":{
                    "42":{"model":"xiaomi.gateway.hub1","online":true},
                    "fixture1":{"model":"example.light","urn":URN,"online":self.scenario!="offline"}
                }})),
                ReadMethod::GetVarScopeList => Ok(json!(["Rdemo"])),
                ReadMethod::GetVarList => {
                    assert_eq!(args, json!({"scope":"Rdemo"}));
                    let values = self.values.lock().unwrap();
                    let vars=values.as_object().unwrap().iter().map(|(id,value)|json!({
                        "scope":"Rdemo","id":id,"type":if self.scenario=="wrongtype"{"string"}else{"number"},"value":value
                    })).collect::<Vec<_>>();
                    Ok(json!(vars))
                }
                ReadMethod::GetVarValue => {
                    assert_eq!(args["scope"], "Rdemo");
                    let id = args["id"].as_str().unwrap();
                    let v = self.values.lock().unwrap();
                    let mut row = json!({"scope":"Rdemo","id":id,"value":v.get(id).unwrap()});
                    if self.scenario == "wrong_scope" {
                        row["scope"] = json!("global")
                    }
                    Ok(row)
                }
                _ => panic!("unexpected read"),
            }
        })
    }
}

impl Hub for Peer {
    fn identity(&self) -> Option<HubIdentity> {
        Some(HubIdentity([4; 32]))
    }
    fn is_connected(&self) -> bool {
        true
    }
    fn close(&self) -> Operation<'_, ()> {
        panic!()
    }
    fn write(&self, method: WriteMethod, args: Value, _: Duration) -> Operation<'_, Value> {
        Box::pin(async move {
            assert_eq!(method, WriteMethod::SetVariable);
            assert_eq!(args["scope"], "Rdemo");
            let id = args["id"].as_str().unwrap();
            let mut values = self.values.lock().unwrap();
            let stamp = &args["value"];
            let was_low = values[id] == 0;
            assert_ne!(stamp, &values[id]);
            values[id] = stamp.clone();
            if stamp == 0 {
                self.writes.lock().unwrap().push(format!("{id}=0"));
                if self.scenario == "reset_race" {
                    values["readAck"] = json!(14);
                }
                return Ok(json!({}));
            }
            self.writes.lock().unwrap().push(id.into());
            // This gateway emits only false -> true transitions.
            if !was_low {
                return Ok(json!({}));
            }
            match id {
                "readReq" => {
                    values["readVal"] = if self.scenario == "temperature" {
                        json!(21.5)
                    } else {
                        json!(u8::from(self.current.load(Relaxed)))
                    };
                    if self.scenario != "lost_read" {
                        values["readAck"] = stamp.clone()
                    }
                }
                "onReq" | "offReq" => {
                    if self.scenario != "mismatch" {
                        self.current.store(id == "onReq", Relaxed)
                    }
                    if self.scenario != "lost_control" {
                        values[if id == "onReq" { "onAck" } else { "offAck" }] = stamp.clone()
                    }
                }
                _ => panic!("arbitrary variable write"),
            }
            Ok(json!({}))
        })
    }
}
impl Clock for Peer {
    fn millis(&self) -> u64 {
        self.now.fetch_add(1, Relaxed)
    }
}
impl Models for Peer {
    fn definition(&self, _: String) -> Operation<'_, Arc<Value>> {
        panic!("bridge must never try cloud model resolution")
    }
    fn cached(&self, urn: String) -> Operation<'_, Arc<Value>> {
        assert_eq!(urn, URN);
        Box::pin(async move {
            if self.scenario == "missing_model" {
                return Err(Error::Unavailable("absent"));
            }
            Ok(Arc::new(definition()))
        })
    }
}
struct Lock;
impl Owner for Lock {}
impl State for Peer {
    fn claim_writer(&self) -> Operation<'_, Box<dyn Owner>> {
        Box::pin(async { Ok(Box::new(Lock) as Box<dyn Owner>) })
    }
    fn read(&self, doc: Document) -> Operation<'_, Value> {
        assert_eq!(doc, Document::Pending);
        Box::pin(async { Ok(self.pending.lock().unwrap().clone()) })
    }
    fn update(&self, doc: Document, edit: Update) -> Operation<'_, Value> {
        assert_eq!(doc, Document::Pending);
        Box::pin(async move { edit(&mut self.pending.lock().unwrap()) })
    }
    fn claim(&self, _: Uuid) -> Operation<'_, Box<dyn Owner>> {
        panic!()
    }
}
struct Session(Arc<Peer>, tokio::sync::Mutex<()>);
impl Connections for Session {
    fn active(&self) -> Option<Lease> {
        Some(Lease {
            generation: self.0.generation.load(Relaxed),
            hub: self.0.clone(),
        })
    }
    fn writer(&self) -> &tokio::sync::Mutex<()> {
        &self.1
    }
    fn login(&self, _: String, _: LoginCode, _: bool) -> Operation<'_, ()> {
        panic!()
    }
    fn disconnect(&self) -> Operation<'_, ()> {
        panic!()
    }
}
struct Fixture {
    ops: Operations,
    peer: Arc<Peer>,
    path: PathBuf,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_file(&self.path).unwrap()
    }
}
fn fixture(kind: Kind, scenario: &'static str) -> Fixture {
    let mut raw = policy(kind);
    let p = parse(&raw);
    let b = &p.bindings[0];
    let mut ctx = Context::empty(b.graph.scope());
    let mut d = Value::Object(mijia_service::inventory::normalize(&definition()).unwrap());
    d["urn"] = json!(URN);
    ctx.devices.insert(b.did.clone(), d);
    let mut nodes = b.template(&ctx).unwrap();
    if kind == Kind::Light {
        assert_eq!(
            nodes[2]["props"]["elements"],
            json!([{"type":"var","id":"readReq","scope":"Rdemo"}])
        );
        assert_eq!(nodes[1]["props"]["dtype"], "boolean");
    }
    if scenario == "extra_wire" {
        nodes[0]["outputs"]["output"] = json!(["readValue.input", "onSet.trigger"]);
    }
    if scenario == "wrong_port" {
        nodes[4]["props"]["piid"] = json!(2)
    }
    raw["bindings"][0]["hash"] = json!(Revisions::of(&nodes).unwrap().hash);
    let mut values = json!({});
    for id in b.variables() {
        values[id] = json!(0);
    }
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut builder = fs::OpenOptions::new();
    builder.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        builder.mode(0o600);
    }
    let mut file = builder.open(&path).unwrap();
    file.write_all(raw.to_string().as_bytes()).unwrap();
    drop(file);
    let peer = Arc::new(Peer {
        graph: Mutex::new(json!({"id":"demo","nodes":nodes})),
        values: Mutex::new(values),
        pending: Mutex::new(json!({})),
        writes: Mutex::default(),
        now: AtomicU64::new(1700000000000),
        current: AtomicBool::new(false),
        enabled: AtomicBool::new(scenario != "disabled"),
        generation: AtomicU64::new(1),
        scenario,
        graph_reads: AtomicU64::new(0),
    });
    let ops = Operations::new(
        Arc::new(Session(peer.clone(), Default::default())),
        peer.clone(),
        peer.clone(),
        peer.clone(),
        Arc::new(RandomIds),
        None,
    )
    .with_bridge(Some(path.to_str().unwrap().into()), Some("42".into()));
    Fixture { ops, peer, path }
}
fn set(on: bool) -> Value {
    json!({"bridge":{"name":"test","op":"set","value":on},"execute":true})
}

#[tokio::test(start_paused = true)]
async fn direct_legacy_bridge_reads_and_controls_without_an_mips_reader() {
    let f = fixture(Kind::Light, "good");
    let mut a = set(true);
    a["execute"] = json!(false);
    let preview = f.ops.bridge_command(&a).await.unwrap();
    assert_eq!(preview["items"][0]["status"], "preview");
    assert!(f.peer.writes.lock().unwrap().is_empty());
    let skip = f.ops.bridge_command(&set(false)).await.unwrap();
    assert_eq!(skip["items"][0]["status"], "unchanged");
    assert_eq!(*f.peer.writes.lock().unwrap(), ["readReq"]);
    let reply = f.ops.bridge_command(&set(true)).await.unwrap();
    assert_eq!(reply["items"][0]["status"], "verified");
    assert_eq!(reply["items"][0]["actual"], true);
    assert_eq!(
        *f.peer.writes.lock().unwrap(),
        [
            "readReq",
            "readReq=0",
            "readReq",
            "onReq",
            "readReq=0",
            "readReq"
        ]
    );
    assert_eq!(f.peer.pending.lock().unwrap().as_object().unwrap().len(), 0);
    let row = f.ops.bridge_status(&json!({})).await.unwrap();
    assert_eq!(row["bindings"][0]["value"], true);
    assert_eq!(row["bindings"][0]["fresh"], true);
    f.peer.now.fetch_add(60000, Relaxed);
    let row = f.ops.bridge_status(&json!({})).await.unwrap();
    assert_eq!(row["bindings"][0]["fresh"], false);
}

#[tokio::test(start_paused = true)]
async fn failed_verification_never_actuates_or_replays() {
    for scenario in [
        "missing_model",
        "offline",
        "disabled",
        "replaced",
        "wrong_scope",
        "wrongtype",
        "extra_wire",
        "wrong_port",
    ] {
        let f = fixture(Kind::Light, scenario);
        assert!(
            f.ops.bridge_command(&set(true)).await.is_err(),
            "{scenario}"
        );
        assert!(f.peer.writes.lock().unwrap().is_empty());
    }
    for scenario in ["edited", "lost_read", "lost_control", "mismatch"] {
        let f = fixture(Kind::Light, scenario);
        let receipt = f.ops.bridge_command(&set(true)).await.unwrap();
        assert_eq!(receipt["complete"], false);
        let expected = if scenario == "mismatch" {
            "mismatch"
        } else {
            "uncertain"
        };
        assert_eq!(receipt["items"][0]["status"], expected);
        let sent = f.peer.writes.lock().unwrap().clone();
        match scenario {
            "edited" => assert!(sent.is_empty()),
            "lost_read" => assert_eq!(sent, ["readReq"]),
            "lost_control" => assert_eq!(sent, ["readReq", "onReq"]),
            "mismatch" => assert_eq!(sent, ["readReq", "onReq", "readReq=0", "readReq"]),
            _ => unreachable!(),
        }
    }
}

#[tokio::test]
async fn thermometer_and_button_only_expose_pinned_observations() {
    let f = fixture(Kind::Temperature, "temperature");
    let r = f
        .ops
        .bridge_command(&json!({"bridge":{"op":"refresh","name":"test"},"execute":true}))
        .await
        .unwrap();
    assert_eq!(r["items"][0]["actual"], 21.5);
    assert!(f.ops.bridge_command(&set(true)).await.is_err());
    let f = fixture(Kind::Event, "button");
    assert!(f.ops.bridge_command(&set(false)).await.is_err());
    f.peer.values.lock().unwrap()["eventAt"] = json!(1700000000000u64);
    let row = f.ops.bridge_status(&json!({})).await.unwrap();
    assert_eq!(row["bindings"][0]["fresh"], true);
    assert!(
        f.ops
            .bridge_reserved(&json!({"scope":"Rdemo","id":"eventAt"}))
            .await
    );
    assert!(
        !f.ops
            .bridge_reserved(&json!({"scope":"global","id":"eventAt"}))
            .await
    );
    assert!(f.peer.writes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn status_and_tool_previews_cannot_trigger_or_route_generic_pulses() {
    let f = fixture(Kind::Light, "good");
    let status = f
        .ops
        .invoke("mijia_status", json!({"section":"bridge","device":"test"}))
        .await;
    assert_ne!(status.is_error, Some(true), "{status:?}");
    assert_eq!(
        status.structured_content.unwrap()["local"]["bindings"][0]["status"],
        "never_sampled"
    );
    let read = f
        .ops
        .invoke(
            "mijia_control",
            json!({"bridge":{"name":"test","op":"refresh"}}),
        )
        .await;
    assert_ne!(read.is_error, Some(true), "{read:?}");
    assert_eq!(
        read.structured_content.unwrap()["items"][0]["status"],
        "preview"
    );
    let raw = f
        .ops
        .invoke(
            "mijia_set_variable",
            json!({"scope":"Rdemo","id":"onReq","value":1}),
        )
        .await;
    assert_eq!(raw.is_error, Some(true));
    let mix=f.ops.invoke("mijia_control",json!({"execute":true,"bridge":{"name":"test","op":"set","value":true},"items":[{"device":"test","property":"2/1","value":true}]})).await;
    assert_eq!(mix.is_error, Some(true));
    assert!(f.peer.writes.lock().unwrap().is_empty());
    let sample = f
        .ops
        .invoke(
            "mijia_control",
            json!({"execute":true,"bridge":{"name":"test","op":"refresh"}}),
        )
        .await;
    assert_ne!(sample.is_error, Some(true), "{sample:?}");
    assert_eq!(
        sample.structured_content.unwrap()["items"][0]["actual"],
        false
    );
    assert_eq!(*f.peer.writes.lock().unwrap(), ["readReq"]);
}

fn read_command(op: &str) -> Value {
    json!({"bridge":{"name":"test","op":op},"execute":true})
}

#[tokio::test(start_paused = true)]
async fn repeated_positive_commands_require_falling_edge_but_never_replay() {
    let f = fixture(Kind::Light, "good");
    for desired in [true, false, true, false] {
        let reply = f.ops.bridge_command(&set(desired)).await.unwrap();
        assert_eq!(reply["items"][0]["status"], "verified", "{reply}");
        assert_eq!(reply["items"][0]["actual"], desired);
    }
    let log = f.peer.writes.lock().unwrap();
    for key in ["onReq", "offReq"] {
        assert_eq!(log.iter().filter(|s| *s == key).count(), 2);
        assert_eq!(log.iter().filter(|s| **s == format!("{key}=0")).count(), 1);
    }
    assert_eq!(log.iter().filter(|s| *s == "readReq").count(), 8);
    assert_eq!(log.iter().filter(|s| *s == "readReq=0").count(), 7);
}
#[tokio::test(start_paused = true)]
async fn explicit_reset_repairs_read_request_preserves_old_ack_never_uses_old_value() {
    let f = fixture(Kind::Temperature, "temperature");
    {
        let mut v = f.peer.values.lock().unwrap();
        v["readVal"] = json!(80);
        v["readReq"] = json!(19);
        v["readAck"] = json!(15);
    }
    assert!(
        f.ops
            .bridge_command(&read_command("refresh"))
            .await
            .is_err()
    );
    let view = f.ops.bridge_status(&json!({})).await.unwrap();
    assert_eq!(view["bindings"][0]["status"], "read_pending");
    let mut preview = read_command("reset");
    preview["execute"] = json!(false);
    assert_eq!(
        f.ops.bridge_command(&preview).await.unwrap()["items"][0]["status"],
        "preview"
    );
    assert!(f.peer.writes.lock().unwrap().is_empty());
    let result = f.ops.bridge_command(&read_command("reset")).await.unwrap();
    assert_eq!(result["items"][0]["status"], "reset");
    assert_eq!(result["items"][0]["actual"], 0);
    assert_eq!(f.peer.values.lock().unwrap()["readAck"], 15);
    let view = f.ops.bridge_status(&json!({})).await.unwrap();
    assert_eq!(view["bindings"][0]["status"], "reset");
    assert!(view["bindings"][0].get("value").is_none());
    assert_eq!(view["bindings"][0]["fresh"], false);
    assert_eq!(
        f.ops.bridge_command(&read_command("reset")).await.unwrap()["items"][0]["status"],
        "unchanged"
    );
    let refreshed = f
        .ops
        .bridge_command(&read_command("refresh"))
        .await
        .unwrap();
    assert_eq!(refreshed["items"][0]["actual"], 21.5);
    assert_eq!(*f.peer.writes.lock().unwrap(), ["readReq=0", "readReq"]);
}
#[tokio::test(start_paused = true)]
async fn interrupted_reset_cannot_become_a_receipt_or_clear_a_control() {
    let f = fixture(Kind::Light, "reset_race");
    {
        let mut v = f.peer.values.lock().unwrap();
        v["readReq"] = json!(15);
        v["readAck"] = json!(15);
    }
    let result = f.ops.bridge_command(&set(true)).await.unwrap();
    assert_eq!(result["complete"], false);
    assert_eq!(result["items"][0]["status"], "uncertain");
    assert_eq!(*f.peer.writes.lock().unwrap(), ["readReq=0"]);

    let f = fixture(Kind::Light, "good");
    f.peer.values.lock().unwrap()["onReq"] = json!(999);
    assert!(f.ops.bridge_command(&set(true)).await.is_err());
    let mut extra = read_command("reset");
    extra["bridge"]["id"] = json!("onReq");
    assert!(f.ops.bridge_command(&extra).await.is_err());
    let response = f.ops.bridge_command(&read_command("reset")).await.unwrap();
    assert_eq!(response["items"][0]["status"], "unchanged");
    assert!(f.peer.writes.lock().unwrap().is_empty());
    assert_eq!(f.peer.values.lock().unwrap()["onReq"], 999);
    assert_eq!(f.peer.values.lock().unwrap()["onAck"], 0);
    let grant = &parse(&policy(Kind::Light)).bindings[0];
    assert!(
        f.ops
            .connected()
            .unwrap()
            .writer
            .request_bridge(&grant.graph, &grant.hash, "onReq", (999, 0), 0)
            .await
            .is_err()
    );
}
#[tokio::test(start_paused = true)]
async fn zero_after_interruption_must_not_accept_a_stale_ack() {
    let f = fixture(Kind::Light, "lost_read");
    f.peer.values.lock().unwrap()["readAck"] = json!(10);
    f.peer.values.lock().unwrap()["readVal"] = json!(1);
    let res = f.ops.bridge_command(&set(true)).await.unwrap();
    assert_eq!(res["complete"], false);
    assert_eq!(res["items"][0]["status"], "uncertain");
    assert!(!f.peer.current.load(Relaxed));
    assert_eq!(*f.peer.writes.lock().unwrap(), ["readReq"]);
}
#[test]
fn fixed_numeric_presets_cannot_be_extended_by_clients() {
    let mut raw = definition();
    raw["services"][0]["properties"][0] = json!({"iid":1,"type":"urn:miot-spec-v2:property:brightness:123","format":"uint8","access":["read","write"],"value-range":[1,100,1]});
    let mut d = Value::Object(mijia_service::inventory::normalize(&raw).unwrap());
    d["did"] = json!("fixture1");
    d["urn"] = json!(URN);
    let mut out = bridge_template(&d, "brightness", 2, 1, true, Some([60, 15])).unwrap();
    assert!(out["template"].as_str().unwrap().contains("= 60 ->"));
    assert!(bridge_template(&d, "brightness", 2, 1, true, Some([101, 15])).is_err());
    assert!(bridge_template(&d, "volume", 2, 1, true, Some([30, 15])).is_err());
    out["binding"]["hash"] = json!("0123456789abcdef");
    out["binding"]["graph"] = json!("demo");
    let cfg = parse(&json!({"hub_did":"42","bindings":[out["binding"]]}));
    let b = &cfg.bindings[0];
    assert_eq!(b.command(&json!(60)).unwrap(), "on");
    assert_eq!(b.command(&json!(15)).unwrap(), "off");
    for attempt in [json!(true), json!(35), json!("60")] {
        assert!(b.command(&attempt).is_err());
    }
}
#[test]
fn wall_channel_grant_never_matches_a_plug_with_switch_service() {
    let mut spec = definition();
    spec["services"][0]["type"] = json!("urn:miot-spec-v2:service:switch:100");
    let mut device = Value::Object(mijia_service::inventory::normalize(&spec).unwrap());
    device["did"] = json!("fixture1");
    for (kind, allowed) in [
        ("switch", true),
        ("wall-switch", true),
        ("outlet", false),
        ("plug", false),
        ("gateway", false),
    ] {
        device["urn"] = json!(format!("urn:miot-spec-v2:device:{kind}:0000A001:example:2"));
        assert_eq!(
            bridge_template(&device, "switch", 2, 1, true, None).is_ok(),
            allowed
        );
    }
}
#[test]
fn multiple_reads_use_one_ack_and_no_output_cards() {
    let mut d = Value::Object(mijia_service::inventory::normalize(&definition()).unwrap());
    d["did"] = json!("fixture1");
    d["urn"] = json!(URN);
    let first = bridge_template(&d, "light", 2, 1, true, None).unwrap();
    let second = bridge_template(&d, "temperature", 3, 1001, false, None).unwrap();
    let group = bridge_collection(&d, &[first.clone(), second]).unwrap();
    assert_eq!(group["binding"]["writable"], false);
    assert_eq!(group["variables"].as_array().unwrap().len(), 4);
    let text = group["template"].as_str().unwrap();
    assert_eq!(text.matches(" getvar ").count(), 2);
    assert_eq!(text.matches(" set ").count(), 0);
    assert_eq!(text.matches("readAck").count(), 1);
    assert!(bridge_collection(&d, &[first.clone(), first]).is_err());
}
