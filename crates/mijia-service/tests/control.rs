//! Synthetic inventory, allowlist and pinned adapter. No network or gateway credentials.

use mijia_service::{
    Error,
    control::{Address, Command, capabilities, control},
    inventory::Inventory,
    ports::*,
    telemetry::Reader,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

struct Peer {
    mode: &'static str,
    commands: Mutex<Vec<Value>>,
}

const DEVICES: &[(&str, &str)] = &[
    ("a", "pmfbj.light.xsx340"),
    ("b", "pmfbj.light.xsx341"),
    ("group", "mijia.light.group3"),
    ("hub", "xiaomi.gateway.hub1"),
    ("multi", "linp.switch.s5db"),
    ("socket", "hipc.plug.m1"),
    ("audio", "xiaomi.wifispeaker.oh2p"),
    ("bath", "topwit.bhf_light.rz01"),
    ("water", "xiaomi.pet_waterer.70m2"),
];

impl Peer {
    fn new(mode: &'static str) -> Arc<Self> {
        Arc::new(Self {
            mode,
            commands: Mutex::default(),
        })
    }
    fn inventory(self: &Arc<Self>) -> Inventory {
        Inventory::new(
            Lease {
                generation: 1,
                hub: self.clone(),
            },
            Arc::new(WallClock),
            self.clone(),
        )
    }
    async fn run(self: &Arc<Self>, args: Value) -> Value {
        let prefs = json!({"devices":{"a":{"aliases":["fixture alias"]}}});
        control(&self.inventory(), &prefs, Some(self.as_ref()), &args)
            .await
            .unwrap()
    }
    fn sends(&self) -> usize {
        self.commands.lock().unwrap().len()
    }
}

impl HubReader for Peer {
    fn read(&self, method: ReadMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        assert_eq!(method, ReadMethod::GetDevList);
        Box::pin(async move {
            let mut devices = json!({});
            for (id, model) in DEVICES {
                let name = match *id {
                    "a" | "b" => "lamp",
                    _ => id,
                };
                devices[*id] = json!({"model":model,"name":name,"roomName":format!("room-{id}"),
                    "urn":format!("urn:miot-spec-v2:device:fixture:1:{id}"),"online":self.mode!="offline"});
            }
            Ok(json!({"devList":devices}))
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
        unreachable!()
    }
    fn write(&self, _: WriteMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        panic!("never write legacy gateway")
    }
}

fn prop(iid: u32, name: &str, dtype: &str) -> Value {
    json!({"iid":iid,"type":format!("urn:miot-spec-v2:property:{name}:1"),"format":dtype,"access":["read","write"]})
}
fn service(iid: u32, name: &str, props: &[Value]) -> Value {
    json!({"iid":iid,"type":format!("urn:miot-spec-v2:service:{name}:1"),"properties":props})
}
fn speaker() -> Vec<Value> {
    let mut voice = service(7, "intelligent-speaker", &[prop(1, "text", "string")]);
    voice["actions"] = json!([
        {"iid":3,"type":"urn:miot-spec-v2:action:play-text:1","in":[1]},
        {"iid":4,"type":"urn:miot-spec-v2:action:execute-text-directive:1","in":[1]}
    ]);
    let mut media = service(3, "play-control", &[]);
    media["actions"] = json!([{"iid":3,"type":"urn:miot-spec-v2:action:pause:1","in":[]}]);
    vec![
        service(
            2,
            "speaker",
            &[prop(1, "volume", "uint8"), prop(2, "mute", "bool")],
        ),
        service(4, "microphone", &[prop(1, "mute", "bool")]),
        voice,
        media,
    ]
}
impl Models for Peer {
    fn definition(&self, urn: String) -> Operation<'_, Arc<Value>> {
        Box::pin(async move {
            let on = prop(1, "on", "bool");
            let services = match urn.rsplit(':').next().unwrap() {
                "audio" => speaker(),
                "multi" => vec![
                    service(2, "switch", std::slice::from_ref(&on)),
                    service(3, "switch", &[on]),
                ],
                "socket" => vec![service(2, "switch", &[on])],
                "bath" => vec![
                    service(
                        4,
                        "ptc-bath-heater",
                        &[prop(6, "heating", "bool"), prop(8, "ventilation", "bool")],
                    ),
                    service(
                        7,
                        "ventilation-cnt-down",
                        &[prop(1, "ventilation-cnt-down", "uint16")],
                    ),
                ],
                "water" => {
                    let mut mode = prop(4, "mode", "uint8");
                    mode["value-list"] = json!([{"value":0,"description":"auto"},{"value":1,"description":"interval"}]);
                    let mut interval = prop(7, "out-water-interval", "uint8");
                    interval["value-range"] = json!([15, 120, 15]);
                    vec![service(2, "pet-drinking-fountain", &[mode, interval])]
                }
                _ => {
                    let mut brightness = prop(2, "brightness", "uint8");
                    brightness["value-range"] = json!([5, 100, 5]);
                    if self.mode == "readonly" {
                        brightness["access"] = json!(["read"]);
                    }
                    vec![service(2, "light", &[on, brightness])]
                }
            };
            Ok(Arc::new(json!({"services":services})))
        })
    }
}

impl Reader for Peer {
    fn identity(&self) -> HubIdentity {
        HubIdentity([if self.mode == "wrong_hub" { 2 } else { 1 }; 32])
    }
    fn allows(&self, _: &Address) -> bool {
        self.mode != "no_grant"
    }
    fn fetch(&self, request: Value) -> Operation<'_, Value> {
        assert_ne!(self.mode, "wrong_hub");
        Box::pin(async move {
            match request["op"].as_str().unwrap() {
                "routes" => {
                    let mut devices = DEVICES
                        .iter()
                        .map(|(id, _)| json!({"did":id,"hubRead":self.mode!="no_route"}))
                        .collect::<Vec<_>>();
                    if self.mode == "duplicate" {
                        devices.push(devices[0].clone());
                    }
                    Ok(json!({"devices":devices,"connected":true}))
                }
                "read" => {
                    assert_eq!(request["allowHa"], false);
                    let mut row = request["items"][0].clone();
                    row["source"] = json!(if self.mode == "cache" {
                        "ha_cache"
                    } else {
                        "hub"
                    });
                    let last = self.commands.lock().unwrap().last().unwrap().clone();
                    for key in ["did", "siid", "piid"] {
                        assert_eq!(row[key], last[key]);
                    }
                    if self.mode == "wrong_readback" {
                        row["did"] = json!("other");
                    }
                    row["value"] = if self.mode == "mismatch" {
                        json!(false)
                    } else {
                        last["value"].clone()
                    };
                    Ok(json!({"items":[row]}))
                }
                _ => panic!("control request through read-only channel"),
            }
        })
    }
    fn control(&self, command: Command) -> Operation<'_, Value> {
        let msg = command.wire();
        assert_eq!(msg["op"], "control");
        self.commands.lock().unwrap().push(msg);
        Box::pin(async move {
            match self.mode {
                "rejected" => Ok(json!({"status":"rejected"})),
                "lost" => Err(Error::Timeout("adapter")),
                _ => Ok(json!({"status":"accepted"})),
            }
        })
    }
}
fn set(did: &str, prop: &str, value: Value) -> Value {
    json!({"device":did,"property":prop,"value":value})
}

#[tokio::test]
async fn saved_targets_never_fall_back_to_an_alias_or_a_name() {
    let peer = Peer::new("normal");
    let prefs = json!({"devices":{"a":{"aliases":["removed"]}}});
    for target in ["did:removed", "did:lamp", "did:room-a/lamp", "did:"] {
        let args = json!({"execute":true,"items":[set(target,"2/1",json!(true))]});
        assert!(
            control(&peer.inventory(), &prefs, Some(peer.as_ref()), &args)
                .await
                .is_err()
        );
    }
    let preview = peer
        .run(json!({"items":[set("did:a","2/1",json!(true))]}))
        .await;
    assert_eq!(preview["items"][0]["did"], "a");
    assert_eq!(preview["complete"], true);
    assert_eq!(peer.sends(), 0);
}

#[tokio::test]
async fn preview_binds_existing_aliases_channels_and_never_mutates() {
    let p = Peer::new("normal");
    let preview = p
        .run(json!({"scene":"demo","items":[
            set("fixture alias","light/on",json!(true)),
            set("room-a/lamp","2/1",json!(true)),
            set("multi","3/1",json!(false))
        ]}))
        .await;
    assert_eq!(preview["complete"], true);
    assert_eq!(preview["items"][0]["did"], "a");
    assert_eq!(preview["items"][1]["status"], "duplicate");
    assert_eq!(preview["items"][2]["siid"], 3);
    assert_eq!(p.sends(), 0);
    let caps = capabilities(
        &p.inventory(),
        &json!({}),
        Some(p.as_ref()),
        &json!({"device":"multi"}),
    )
    .await
    .unwrap();
    assert_eq!(
        caps["devices"][0]["properties"].as_array().unwrap().len(),
        2
    );
    let refused = capabilities(&p.inventory(), &json!({}), None, &json!({"device":"a"}))
        .await
        .unwrap();
    assert_eq!(refused["devices"][0]["allowed"], false);
    let bad = json!({"items":[set("lamp","on",json!(true))],"execute":true});
    assert!(
        control(&p.inventory(), &json!({}), Some(p.as_ref()), &bad)
            .await
            .is_err()
    );
    assert_eq!(p.sends(), 0);
}

#[tokio::test]
async fn rejects_invalid_batch_before_first_dispatch() {
    let p = Peer::new("normal");
    for bad in [
        set("multi", "switch/on", json!(false)),
        set("group", "on", json!(true)),
        set("a", "2/1", json!(false)),
        set("a", "brightness", json!(32)),
        set("a", "brightness", json!("50")),
        set("hub", "on", json!(true)),
        set("socket", "on", json!(false)),
        set("audio", "mute", json!(true)),
        set("audio", "microphone/mute", json!(true)),
        set("audio", "volume", json!(61)),
        set("bath", "heating", json!(true)),
        set("bath", "7/1", json!(3601)),
        set("water", "mode", json!(5)),
        set("water", "out-water-interval", json!(35)),
        json!({"device":"audio","action":"play-text","in":[2]}),
        json!({"device":"audio","action":"pause","in":["extra"]}),
        json!({"device":"audio","action":"execute-text-directive","in":["test"]}),
    ] {
        let result = p
            .run(json!({"execute":true,"items":[set("a","on",json!(true)),bad]}))
            .await;
        assert_eq!(result["items"][1]["status"], "denied", "{bad}");
        assert_eq!(result["items"][0]["status"], "skipped");
    }
    let entry = set("a", "on", json!(true));
    for bad in [
        json!({"items":[entry],"execute":"true"}),
        json!({"items":vec![entry;33]}),
        json!({"items":[{"device":"a","property":"on","value":true,"action":"pause"}]}),
        json!({"items":[]}),
    ] {
        assert!(
            control(&p.inventory(), &json!({}), Some(p.as_ref()), &bad)
                .await
                .is_err()
        );
    }
    assert_eq!(p.sends(), 0);
}

#[tokio::test]
async fn identity_address_and_permissions_fail_closed() {
    for mode in [
        "wrong_hub",
        "no_grant",
        "no_route",
        "offline",
        "readonly",
        "duplicate",
    ] {
        let p = Peer::new(mode);
        let result = p
            .run(json!({"execute":true,"items":[set("a","brightness",json!(50))]}))
            .await;
        assert_eq!(result["complete"], false, "{mode}");
        assert_eq!(p.sends(), 0);
    }
}

#[tokio::test]
async fn readbacks_require_fresh_direct_hub_and_action_input_is_not_echoed() {
    let p = Peer::new("normal");
    let result=p.run(json!({"execute":true,"scene":"demo","items":[
        set("a","on",json!(true)), set("a","light/on",json!(true)),
        set("multi","3/1",json!(true)),set("water","mode",json!(1)),
        set("bath","7/1",json!(600)), set("audio","speaker/mute",json!(false)),
        {"device":"audio","action":"3/3"},{"device":"audio","action":"play-text","in":["private sentence"]}
    ]})).await;
    assert_eq!(result["complete"], true, "{result}");
    assert_eq!(p.sends(), 7);
    assert_eq!(
        result["summary"],
        json!({"verified":5,"duplicate":1,"accepted":2})
    );
    assert!(!result.to_string().contains("private sentence"));
    assert_eq!(
        p.commands.lock().unwrap().last().unwrap(),
        &json!({"op":"control","did":"audio","siid":7,"aiid":3,"in":["private sentence"]})
    );
}

#[tokio::test]
async fn failures_do_not_retry_or_dispatch_remaining_scene() {
    for (mode, status) in [
        ("cache", "uncertain"),
        ("lost", "uncertain"),
        ("wrong_readback", "uncertain"),
        ("mismatch", "mismatch"),
        ("rejected", "rejected"),
    ] {
        let p = Peer::new(mode);
        let result=p.run(json!({"execute":true,"items":[set("a","on",json!(true)),set("b","on",json!(true))]})).await;
        assert_eq!(result["items"][0]["status"], status, "{mode}");
        assert_eq!(result["items"][1]["status"], "skipped");
        assert_eq!(result["complete"], false);
        assert_eq!(p.sends(), 1);
    }
}
