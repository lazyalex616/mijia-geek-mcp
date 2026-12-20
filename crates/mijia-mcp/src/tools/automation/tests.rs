use super::*;
use mijia_service::{
    Error,
    control::{
        Command,
        climate::{VrfRoster, VrfUnit},
    },
    ports::{
        Clock, Connections, Document, Hub, HubIdentity, HubReader, Lease, LoginCode, Models,
        Operation, Owner, RandomIds, State, Update, WriteMethod,
    },
    telemetry::Reader,
};
use uuid::Uuid;

fn cfg() -> Value {
    json!({"hub_did":"12345","presets":[{"id":"night","steps":[
        {"device":"Study","property":"temperature","value":26}
    ]}],"rules":[{"id":"rule1","preset":"night","trigger":{"graph":"abc","variable":"pulse"}}]})
}
fn policy(raw: &Value) -> Policy {
    let p: Policy = serde_json::from_value(raw.clone()).unwrap();
    assert!(p.valid("12345"));
    p
}
#[test]
fn policy_is_private_and_bounded() {
    let raw = cfg();
    let p = policy(&raw);
    assert!(p.mode == Mode::Preview);
    assert!(!p.valid("54321"));
    assert!(!p.valid(""));
    for (pointer, invalid) in [
        ("/mode", json!("execute")),
        ("/rules/0/trigger", Value::Null),
        (
            "/rules/0/trigger",
            json!({"graph":"abc","variable":"pulse","feedback":"pulse"}),
        ),
        (
            "/rules/0/trigger",
            json!({"graph":"abc","variable":"pulse","max_age_seconds":0}),
        ),
        (
            "/rules/0",
            json!({"id":"x","preset":"night","conditions":[]}),
        ),
        ("/presets/0/steps/0/value", json!(12)),
        ("/presets/0/steps/0/property", json!("roomTemperature")),
        ("/presets/0/steps", json!([])),
        ("/rules/0/preset", json!("unknown")),
    ] {
        let mut bad = raw.clone();
        bad["mode"] = json!("preview");
        *bad.pointer_mut(pointer).unwrap() = invalid;
        assert!(!serde_json::from_value::<Policy>(bad).is_ok_and(|p| p.valid("12345")));
    }
    let mut bad = cfg();
    bad["rules"][0]["command"] = json!("untrusted");
    assert!(serde_json::from_value::<Policy>(bad).is_err());
}

#[cfg(unix)]
#[test]
fn refuses_shared_and_linked_policies() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let file = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let alias = file.with_extension("alias");
    std::fs::write(&file, cfg().to_string()).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Policy::load(&file, "12345").is_none());
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(Policy::load(&file, "12345").is_some());
    symlink(&file, &alias).unwrap();
    assert!(Policy::load(&alias, "12345").is_none());
    std::fs::remove_file(alias).unwrap();
    std::fs::remove_file(file).unwrap();
}

#[test]
fn pulse_is_consumed_on_hold_delay_gap_and_restart() {
    use Decision::*;
    let p = policy(&cfg());
    let r = &p.rules[0];
    let mut gate = Gate::default();
    let mut check = |now: u64, t, hold| gate.evaluate(r, now, 100000, Some(t), Some(true), hold);
    assert_eq!(check(1, 1, false), Wait("waiting_marker"));
    assert_eq!(check(2, 2, true), Wait("manual_hold"));
    assert_eq!(check(3, 2, false), Wait("waiting_marker"));
    assert_eq!(check(80000, 4, false), Wait("waiting_marker"));
    assert_eq!(check(80001, 80000, false), Fire);
    assert_eq!(check(80002, 80001, false), Wait("cooldown"));
    assert_eq!(check(80003, 80001, false), Wait("waiting_marker"));
    assert_eq!(check(900000, 900000, false), Wait("waiting_marker"));
    assert_eq!(check(900001, 900002, false), Wait("trigger_unavailable"));
    assert_eq!(check(900002, 900002, false), Wait("waiting_marker"));
    assert_eq!(check(1, 1, false), Wait("waiting_marker"));
    assert_eq!(
        timestamp(
            &json!({"scope":"Rabc","id":"pulse","value":"123"}),
            r.trigger.as_ref().unwrap()
        ),
        Some(123)
    );
    for bad in [
        json!({"value":-1}),
        json!({"value":true}),
        json!({"value":"1.5"}),
        json!({"value":1,"id":"wrong"}),
        json!({"value":1,"scope":"global"}),
    ] {
        assert!(timestamp(&bad, r.trigger.as_ref().unwrap()).is_none());
    }
}

#[test]
fn conditions_require_fresh_local_evidence_and_an_edge() {
    use Decision::*;
    let mut raw = cfg();
    raw["rules"][0] = json!({"id":"rule1","preset":"night","duration_seconds":20,"conditions":[
        {"sensor":{"did":"sensor","siid":2,"piid":1},"subtract_room":"Study","op":"gt","value":2.0},
        {"device":"Study","property":"power","op":"eq","value":true}]});
    let p = policy(&raw);
    let r = &p.rules[0];
    let ac = json!({"localOnly":true,"transport":"native_miio","devices":[
        {"name":"Study","power":true,"online":true,"roomTemperature":22,"transport":"native_miio"}
    ]});
    let mut sample = json!({"transport":"native_mips","items":[
        {"did":"sensor","siid":2,"piid":1,"source":"hub","transport":"native_mips","value":25}
    ]});
    let wanted = [r.conditions[0].sensor.clone().unwrap()];
    let evaluate = |v: &Value| conditions(r, &ac, &sensor_values(v, &wanted));
    assert_eq!(evaluate(&sample), Some(true));
    for (field, value) in [
        ("transport", json!("ha_adapter")),
        ("source", json!("ha_cache")),
        ("cached", json!(true)),
        ("stale", json!(true)),
        ("did", json!("wrong")),
        ("error", json!("offline")),
    ] {
        let mut bad = sample.clone();
        bad["items"][0][field] = value;
        assert_eq!(evaluate(&bad), None);
    }
    sample["items"][0]["value"] = json!(24);
    assert_eq!(evaluate(&sample), Some(false));
    let mut gate = Gate::default();
    let mut check = |now, c| gate.evaluate(r, now, 12000, None, c, false);
    assert_eq!(check(0, Some(false)), Wait("condition_false"));
    assert_eq!(check(1000, Some(true)), Wait("observing"));
    assert_eq!(check(10000, None), Wait("no_fresh_data"));
    assert_eq!(check(20000, Some(true)), Wait("observing"));
    assert_eq!(check(30000, Some(true)), Wait("observing"));
    assert_eq!(check(40000, Some(true)), Wait("waiting_edge"));
    assert_eq!(check(50000, Some(false)), Wait("condition_false"));
    assert_eq!(check(60000, Some(true)), Wait("observing"));
    assert_eq!(check(70000, Some(true)), Wait("observing"));
    assert_eq!(check(80000, Some(true)), Fire);
    assert_eq!(check(90000, Some(true)), Wait("waiting_edge"));
}

#[test]
fn native_event_requires_exact_topic_continuous_ids_and_fresh_observation() {
    let mut raw = cfg();
    raw["rules"][0] =
        json!({"id":"event","preset":"night","signal":{"did":"button","siid":3,"eiid":1}});
    let p = policy(&raw);
    let r = &p.rules[0];
    let signal = r.signal.as_ref().unwrap();
    let page = json!({"gap":false,"cursor":"smain.3","transport":"native_mips","items":[
        {"source":"hub_signal","transport":"native_mips","eventId":"smain.3","did":"button","siid":3,"eiid":1,"observedAt":90000}
    ]});
    assert!(!continuous(&page, ""));
    assert!(!continuous(&page, "smain.3"));
    assert!(!continuous(&page, "snew.2"));
    assert!(continuous(&page, "smain.2"));
    let mut invalid = page.clone();
    invalid["gap"] = json!(true);
    assert!(!continuous(&invalid, "smain.2"));
    let mut wrong = page.clone();
    wrong["items"][0]["eiid"] = json!(2);
    assert_eq!(signal_marker(&wrong, signal), Some(0));
    let t = signal_marker(&page, signal);
    assert_eq!(t, Some(90000));
    let mut gate = Gate::default();
    assert_ne!(
        gate.evaluate(r, 89999, 1000, Some(0), Some(true), false),
        Decision::Fire
    );
    assert_eq!(
        gate.evaluate(r, 90000, 1000, t, Some(true), false),
        Decision::Fire
    );
    assert_eq!(
        gate.evaluate(r, 90001, 1000, t, Some(true), false),
        Decision::Wait("waiting_marker")
    );
}

#[derive(Default)]
struct Peer {
    now: AtomicU64,
    stamp: AtomicU64,
    generation: AtomicU64,
    sent: AtomicU64,
    disabled: AtomicBool,
    temp: AtomicU64,
    all_rooms: AtomicBool,
    updated: AtomicU64,
    lost: AtomicBool,
}
impl Clock for Peer {
    fn millis(&self) -> u64 {
        self.now.load(Ordering::Relaxed)
    }
}
impl HubReader for Peer {
    fn read(&self, method: ReadMethod, params: Value, _: Duration) -> Operation<'_, Value> {
        Box::pin(async move {
            match method {
                ReadMethod::GetGraphList => {
                    Ok(json!([{"id":"abc","enable":!self.disabled.load(Ordering::Relaxed)}]))
                }
                ReadMethod::GetVarValue => {
                    assert_eq!(params, json!({"scope":"Rabc","id":"pulse"}));
                    Ok(json!({"value":self.stamp.load(Ordering::Relaxed)}))
                }
                _ => panic!("Unexpected graph or inventory read"),
            }
        })
    }
}
impl Hub for Peer {
    fn identity(&self) -> Option<HubIdentity> {
        Some(HubIdentity([1; 32]))
    }
    fn is_connected(&self) -> bool {
        true
    }
    fn close(&self) -> Operation<'_, ()> {
        panic!()
    }
    fn write(&self, _: WriteMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        panic!()
    }
}
impl Models for Peer {
    fn definition(&self, _: String) -> Operation<'_, Arc<Value>> {
        panic!()
    }
}
impl State for Peer {
    fn claim_writer(&self) -> Operation<'_, Box<dyn Owner>> {
        panic!()
    }
    fn read(&self, _: Document) -> Operation<'_, Value> {
        panic!()
    }
    fn update(&self, _: Document, _: Update) -> Operation<'_, Value> {
        panic!()
    }
    fn claim(&self, _: Uuid) -> Operation<'_, Box<dyn Owner>> {
        panic!()
    }
}
struct Sessions(Arc<Peer>, tokio::sync::Mutex<()>);
impl Connections for Sessions {
    fn writer(&self) -> &tokio::sync::Mutex<()> {
        &self.1
    }
    fn active(&self) -> Option<Lease> {
        Some(Lease {
            generation: self.0.generation.load(Ordering::Relaxed),
            hub: self.0.clone(),
        })
    }
    fn login(&self, _: String, _: LoginCode, _: bool) -> Operation<'_, ()> {
        panic!()
    }
    fn disconnect(&self) -> Operation<'_, ()> {
        panic!()
    }
}
impl Reader for Peer {
    fn identity(&self) -> HubIdentity {
        HubIdentity([1; 32])
    }
    fn native_vrf(&self) -> Option<VrfRoster> {
        Some(VrfRoster {
            parent: "123".into(),
            units: (1..=if self.all_rooms.load(Ordering::Relaxed) {
                5
            } else {
                1
            })
                .map(|n| VrfUnit {
                    did: format!("proxy.123.{n}"),
                    name: if n == 1 {
                        "Study".into()
                    } else {
                        format!("Room{n}")
                    },
                    room: "Room".into(),
                })
                .collect(),
        })
    }
    fn allows(&self, _: &Address) -> bool {
        true
    }
    fn fetch(&self, request: Value) -> Operation<'_, Value> {
        Box::pin(async move {
            assert_eq!(request["op"], "vrf_read");
            let devices=self.native_vrf().unwrap().units.into_iter().enumerate()
                .filter(|(_,u)|request.get("did").is_none_or(|id|id==&u.did))
                .map(|(i,u)|{
                    let temp=if self.updated.load(Ordering::Relaxed)&(1<<i)!=0{26}else{self.temp.load(Ordering::Relaxed)};
                    json!({"did":u.did,"name":u.name,"roomName":"Room","online":true,"model":"090615.aircondition.ktf",
                    "values":{"2/1":true,"2/2":0,"2/3":0,"2/4":temp,"3/2":0,"4/2":24}})
                }).collect::<Vec<_>>();
            Ok(
                json!({"route":"vrf_lan","parent":"123","transport":"native_miio","devices":devices}),
            )
        })
    }
    fn control_vrf(&self, command: Command, before: Value) -> Operation<'_, Value> {
        Box::pin(async move {
            assert_eq!(before, 25);
            let wire = command.wire();
            assert_eq!(wire["value"], 26);
            let i = self
                .native_vrf()
                .unwrap()
                .units
                .iter()
                .position(|u| wire["did"] == u.did)
                .unwrap();
            assert_eq!(
                self.updated.fetch_or(1 << i, Ordering::Relaxed) & (1 << i),
                0
            );
            self.sent.fetch_add(1, Ordering::Relaxed);

            if self.lost.load(Ordering::Relaxed) {
                return Err(Error::Timeout("lost"));
            }
            Ok(json!({"status":"accepted","transport":"native_miio"}))
        })
    }
}

fn mock(execute: bool) -> (Operations, Arc<Peer>, Policy, Runtime) {
    let peer = Arc::new(Peer::default());
    peer.temp.store(25, Ordering::Relaxed);
    let ops = Operations::new(
        Arc::new(Sessions(peer.clone(), Default::default())),
        peer.clone(),
        peer.clone(),
        peer.clone(),
        Arc::new(RandomIds),
        None,
    )
    .with_reader(Some(peer.clone()));
    let mut raw = cfg();
    if execute {
        raw["mode"] = json!("execute");
        raw["presets"][0]["steps"][0]["deviceKey"] =
            json!(peer.native_vrf().unwrap().units[0].device_key(Reader::identity(&*peer)));
    }
    let p = policy(&raw);
    let state = Runtime::new(&p);
    (ops, peer, p, state)
}

async fn tick(ops: &Operations, peer: &Peer, p: &Policy, s: &mut Runtime, t: u64) {
    peer.now.store(t, Ordering::Relaxed);
    ops.evaluate_frame(p, s, ops.observe(p).await).await;
}
#[tokio::test(start_paused = true)]
async fn graph_preview_confirm_lost_and_no_replays() {
    let mut refusal = json!({"transport":"native_miio","complete":false,"changes":[{"status":"skipped"},{"status":"denied"}]});
    assert!(refused_before_dispatch(&refusal));
    for s in ["verified", "uncertain", "mismatch", "rejected"] {
        refusal["changes"][0]["status"] = json!(s);
        assert!(!refused_before_dispatch(&refusal));
    }
    for (execute, lost, status) in [
        (false, false, "preview"),
        (true, false, "confirmed"),
        (true, true, "unknown"),
    ] {
        let (ops, peer, p, mut s) = mock(execute);
        peer.lost.store(lost, Ordering::Relaxed);
        peer.stamp.store(100, Ordering::Relaxed);
        tick(&ops, &peer, &p, &mut s, 120).await;
        assert_eq!(s.rules[0].status, "waiting_marker");
        peer.stamp.store(200, Ordering::Relaxed);
        tick(&ops, &peer, &p, &mut s, 220).await;
        assert_eq!(s.rules[0].status, status);
        assert_eq!(s.blocked, lost);
        tick(&ops, &peer, &p, &mut s, 320).await;
        let mut restarted = Runtime::new(&p);
        tick(&ops, &peer, &p, &mut restarted, 420).await;
        assert_eq!(peer.sent.load(Ordering::Relaxed), u64::from(execute));
        assert!(!s.snapshot(&p, 420).to_string().contains("proxy."));
    }
}

#[tokio::test(start_paused = true)]
async fn one_graph_can_address_five_bound_children_and_pause_drops_history() {
    let (ops, peer, _, _) = mock(true);
    peer.all_rooms.store(true, Ordering::Relaxed);
    let mut raw = cfg();
    raw["mode"] = json!("execute");
    raw["presets"][0]["steps"]=json!(peer.native_vrf().unwrap().units.iter().map(|u|json!({
        "device":u.name,"deviceKey":u.device_key(Reader::identity(&*peer)),"property":"temperature","value":26
    })).collect::<Vec<_>>());
    let p = policy(&raw);
    let mut state = Runtime::new(&p);
    tick(&ops, &peer, &p, &mut state, 100).await;
    state.pause(&p, 120);
    peer.stamp.store(130, Ordering::Relaxed);
    tick(&ops, &peer, &p, &mut state, 150).await;
    assert_eq!(peer.sent.load(Ordering::Relaxed), 0);
    peer.stamp.store(170, Ordering::Relaxed);
    tick(&ops, &peer, &p, &mut state, 200).await;
    assert_eq!(state.rules[0].status, "confirmed");
    assert_eq!(peer.sent.load(Ordering::Relaxed), 5);
    assert_eq!(peer.updated.load(Ordering::Relaxed), 0b11111);
}

#[tokio::test]
async fn disabled_replaced_or_manually_overridden_never_dispatch() {
    for case in [
        "disabled",
        "replaced",
        "manual",
        "external",
        "expired",
        "changed",
        "changed_during_verify",
    ] {
        let (ops, peer, p, mut s) = mock(true);
        tick(&ops, &peer, &p, &mut s, 100).await;
        peer.stamp.store(200, Ordering::Relaxed);
        peer.now.store(210, Ordering::Relaxed);
        match case {
            "disabled" => peer.disabled.store(true, Ordering::Relaxed),
            "replaced" => peer.generation.store(1, Ordering::Relaxed),
            "manual" => ops.manual_climate(&json!({"execute":true})),
            "external" => peer.temp.store(24, Ordering::Relaxed),
            _ => {}
        }
        let frame = ops.observe(&p).await;
        match case {
            "expired" => peer.now.store(25000, Ordering::Relaxed),
            "changed" => peer.generation.store(2, Ordering::Relaxed),
            "changed_during_verify" => peer.stamp.store(201, Ordering::Relaxed),
            _ => {}
        }
        ops.evaluate_frame(&p, &mut s, frame).await;
        assert_eq!(peer.sent.load(Ordering::Relaxed), 0, "{case}");
    }
}
