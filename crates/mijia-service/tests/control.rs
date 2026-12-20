//! Synthetic inventory, allowlist and pinned adapter. No network or gateway credentials.

use mijia_service::{
    Error,
    control::{Address, Command, ZoomHome, capabilities, control, control_with_zoom},
    inventory::Inventory,
    ports::*,
    telemetry::Reader,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Peer {
    mode: &'static str,
    commands: Mutex<Vec<Value>>,
    readings: Mutex<VecDeque<u8>>,
    reads_after_writes: Mutex<Vec<usize>>,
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
    ("pro", "chuangmi.camera.061a01"),
    ("zoom", "xiaomi.camera.083ac1"),
    ("max", "xiaomi.camera.pc02"),
    ("bell", "midr.cateye.sd400"),
    ("remote", "yeelink.remote.contrl"),
    ("aux-hub", "xiaomi.gateway.hub1"),
    ("unknown", "test.camera.unapproved"),
];

impl Peer {
    fn new(mode: &'static str) -> Arc<Self> {
        Arc::new(Self {
            mode,
            commands: Mutex::default(),
            readings: Mutex::default(),
            reads_after_writes: Mutex::default(),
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

    async fn guarded(self: &Arc<Self>, args: Value, guard: Option<&dyn ZoomHome>) -> Value {
        control_with_zoom(
            &self.inventory(),
            &json!({}),
            Some(self.as_ref()),
            &args,
            guard,
        )
        .await
        .unwrap()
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

fn choice(id: u32, name: &str, first: u8, labels: [&str; 3]) -> Value {
    let mut p = prop(id, name, "uint8");
    p["value-list"] = json!(
        labels
            .iter()
            .enumerate()
            .map(|(i, label)| json!({"value": first as usize + i, "description": label}))
            .collect::<Vec<_>>()
    );
    p
}

fn bounded(id: u32, name: &str, min: u32, max: u32) -> Value {
    let mut p = prop(id, name, "uint8");
    p["value-range"] = json!([min, max, 1]);
    p
}

fn imaging(model: &str) -> Vec<Value> {
    let flag = |id, name| prop(id, name, "bool");
    let bell = model == "bell";
    let mut fields = vec![
        flag(1, "on"),
        choice(
            3,
            "night-shot",
            0,
            if bell || model == "max" {
                ["Off", "On", "Auto"]
            } else {
                ["On", "Off", "Auto"]
            },
        ),
        flag(4, "time-watermark"),
        prop(30, "recording-mode", "uint8"),
        flag(31, "privacy"),
    ];
    if bell {
        fields.extend([
            flag(5, "image-distortion-correction"),
            choice(7, "ringtone", 1, ["A", "B", "C"]),
        ]);
    } else {
        fields.extend([
            flag(6, "glimmer-full-color"),
            flag(if model == "max" { 9 } else { 11 }, "human-tracking"),
            flag(
                if model == "max" { 13 } else { 14 },
                "image-distortion-correction",
            ),
        ]);
    }
    match model {
        "pro" => fields.extend([
            flag(13, "hdr-mode"),
            choice(15, "hdr-mode", 0, ["Off", "On", "Auto"]),
        ]),
        "max" => fields.extend([
            flag(5, "wdr-mode"),
            flag(11, "hdr-mode"),
            bounded(20, "zoom-ratio", 10, 120),
        ]),
        "zoom" => fields.push(bounded(21, "zoom-ratio", 10, 90)),
        _ => {}
    }
    let mut main = service(
        2,
        if bell {
            "video-doorbell"
        } else {
            "camera-control"
        },
        &fields,
    );
    main["actions"] = json!([{"iid":1,"type":"urn:miot-spec-v2:action:remote-call:1","in":[]}]);
    let mut services = vec![
        main,
        service(
            if model == "max" { 4 } else { 3 },
            "indicator-light",
            &[flag(1, "on")],
        ),
        service(
            6,
            "speaker",
            &[bounded(
                if bell || model == "zoom" { 2 } else { 1 },
                "volume",
                0,
                100,
            )],
        ),
        service(8, "microphone", &[flag(1, "mute")]),
    ];
    if bell {
        services.push(service(
            9,
            "receiver",
            &[choice(1, "ringtone", 1, ["A", "B", "C"])],
        ));
        services.push(service(
            12,
            "ambient-light",
            &[
                flag(1, "on"),
                choice(2, "brightness", 0, ["Low", "Medium", "High"]),
            ],
        ));
    } else if model == "max" {
        services.push(service(
            29,
            "filter-mode",
            &[choice(1, "filter-mode", 0, ["Normal", "Nature", "Vivid"])],
        ));
    }
    services
}

impl Models for Peer {
    fn definition(&self, urn: String) -> Operation<'_, Arc<Value>> {
        Box::pin(async move {
            let on = prop(1, "on", "bool");
            let services = match urn.rsplit(':').next().unwrap() {
                "audio" => speaker(),
                id @ ("pro" | "max" | "zoom" | "bell" | "unknown") => {
                    let mut services = imaging(id);
                    let night = &mut services[0]["properties"][1];
                    match self.mode {
                        "moved" => night["iid"] = json!(99),
                        "changed_enum" => night["value-list"][1]["value"] = json!(7),
                        "changed_type" => night["format"] = json!("uint16"),
                        "changed_range" => {
                            services[2]["properties"][0]["value-range"] = json!([0, 200, 1])
                        }
                        "readonly" => night["access"] = json!(["read"]),
                        _ => {}
                    }
                    services
                }
                "remote" => vec![service(4, "settings", &[prop(1, "quick-mode", "bool")])],
                "aux-hub" => vec![service(3, "indicator-light", &[on])],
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
                    let mut routes = json!({"devices":devices,"connected":true});
                    if self.mode.starts_with("via_") {
                        routes["hubTransport"] = json!("native_mips");
                    }
                    Ok(routes)
                }
                "read" => {
                    assert_eq!(request["allowHa"], false);
                    let mut row = request["items"][0].clone();
                    row["source"] = json!(if self.mode == "cache" {
                        "ha_cache"
                    } else {
                        "hub"
                    });
                    if self.mode.starts_with("via_") {
                        row["transport"] = json!(if self.mode == "via_changed" {
                            "ha_adapter"
                        } else {
                            "native_mips"
                        });
                    }
                    let (writes, last) = {
                        let commands = self.commands.lock().unwrap();
                        (commands.len(), commands.last().cloned())
                    };
                    self.reads_after_writes.lock().unwrap().push(writes);
                    if let Some(last) = &last {
                        for key in ["did", "siid", "piid"] {
                            assert_eq!(row[key], last[key]);
                        }
                    } else {
                        // Only the explicitly scripted, fresh pre-sync read
                        // of this camera can occur before any command.
                        assert_eq!(request["items"], json!([{"did":"zoom","siid":2,"piid":21}]));
                    }
                    if self.mode == "wrong_readback" {
                        row["did"] = json!("other");
                    }
                    row["value"] = match (self.mode, last) {
                        ("via_scripted", _) | (_, None) => {
                            let next = self.readings.lock().unwrap().pop_front();
                            json!(next.expect("unexpected extra readback"))
                        }
                        ("mismatch", _) => json!(false),
                        (_, Some(last)) => last["value"].clone(),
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
                "lost" | "via_lost" => Err(Error::Timeout("adapter")),
                "via_scripted" => {
                    Ok(json!({"status":"accepted","code":0,"transport":"native_mips"}))
                }
                "via_mismatch" => Ok(json!({"status":"accepted","transport":"ha_adapter"})),
                "via_changed" | "via_native" => {
                    Ok(json!({"status":"accepted","transport":"native_mips"}))
                }
                "via_unsupported" => {
                    Ok(json!({"status":"accepted","transport":"unexpected_label"}))
                }
                _ => Ok(json!({"status":"accepted"})),
            }
        })
    }
}
fn set(did: &str, prop: &str, value: Value) -> Value {
    json!({"device":did,"property":prop,"value":value})
}

#[tokio::test]
async fn route_metadata_and_readback_do_not_cross_transports() {
    for mode in [
        "via_native",
        "via_changed",
        "via_mismatch",
        "via_unsupported",
    ] {
        let p = Peer::new(mode);
        let caps = capabilities(
            &p.inventory(),
            &json!({}),
            Some(p.as_ref()),
            &json!({"device":"a"}),
        )
        .await
        .unwrap();
        assert_eq!(caps["transport"], "native_mips");
        assert_eq!(caps["devices"][0]["transport"], "native_mips");
        let mut args = json!({"items":[set("a","2/1",json!(true))]});
        let preview = p.run(args.clone()).await;
        assert_eq!(preview["transport"], "native_mips");
        assert_eq!(preview["items"][0]["transport"], "native_mips");
        args["execute"] = json!(true);
        let result = p.run(args).await;
        let item = &result["items"][0];
        assert_eq!(item["transport"], "native_mips");
        assert!(!result.to_string().contains("unexpected_label"));
        assert_eq!(p.sends(), 1);
        if mode == "via_native" {
            assert_eq!(item["status"], "verified");
            assert_eq!(item["readbackTransport"], "native_mips");
        } else if mode == "via_changed" || mode == "via_mismatch" {
            assert_eq!(item["status"], "uncertain");
            assert_eq!(result["complete"], false);
        }
    }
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

#[tokio::test]
async fn local_imaging_candidates_are_model_specific_and_require_a_grant() {
    let p = Peer::new("normal");
    let inventory = p.inventory();
    for (device, count) in [
        ("pro", 8),
        ("zoom", 7),
        ("max", 10),
        ("bell", 8),
        ("aux-hub", 1),
        ("remote", 1),
        ("unknown", 0),
    ] {
        let result = capabilities(
            &inventory,
            &json!({}),
            Some(p.as_ref()),
            &json!({"device":device}),
        )
        .await
        .unwrap();
        let row = &result["devices"][0];
        let fields = row["properties"].as_array().unwrap();
        assert_eq!(fields.len(), count, "{device}: {fields:?}");
        assert!(fields.iter().all(|f| f["allowed"] == true));
        assert_eq!(row["actions"], json!([]));
        if let Some(night) = fields.iter().find(|f| f["name"] == "night-shot") {
            assert_eq!(
                night["list"][0]["description"],
                if matches!(device, "max" | "bell") {
                    "Off"
                } else {
                    "On"
                }
            );
        }
    }
    for mode in [
        "moved",
        "changed_enum",
        "changed_type",
        "readonly",
        "no_grant",
        "no_route",
        "offline",
        "wrong_hub",
    ] {
        let p = Peer::new(mode);
        let result = p
            .run(json!({"execute":true,"items":[set("bell","night-shot",json!(2))]}))
            .await;
        assert_eq!(result["complete"], false, "{mode}");
        assert_eq!(p.sends(), 0);
    }
    let p = Peer::new("changed_range");
    assert_eq!(
        p.run(json!({"execute":true,"items":[set("max","speaker/volume",json!(20))]}))
            .await["complete"],
        false
    );
    assert_eq!(p.sends(), 0);
}

#[tokio::test]
async fn only_the_zoom_camera_ratio_requires_two_consecutive_matches() {
    async fn check(device: &str, port: &str, readings: &[u8], expected: &str) {
        let peer = Peer::new("via_scripted");
        peer.readings.lock().unwrap().extend(readings);
        let result = peer
            .run(json!({"execute":true,"items":[set(device,port,json!(14))]}))
            .await;
        assert_eq!(peer.sends(), 1, "{device} {port} {readings:?}");
        assert_eq!(result["items"][0]["status"], expected, "{result}");
        assert_eq!(result["complete"], expected == "verified", "{result}");
        let item = &result["items"][0];
        if device == "zoom" && port != "speaker/volume" {
            assert_eq!(item["readbackCount"], readings.len());
            assert_eq!(item["firstReadback"], readings[0]);
            assert_eq!(item["actual"], *readings.last().unwrap());
            match expected {
                "mismatch" if readings.contains(&14) => {
                    assert_eq!(item["reason"], "zoom_changed_back")
                }
                "mismatch" => assert_eq!(item["reason"], "zoom_not_applied"),
                "uncertain" => assert_eq!(item["reason"], "zoom_not_confirmed"),
                _ => assert!(item.get("reason").is_none()),
            }
        } else {
            assert!(item.get("readbackCount").is_none());
        }
        assert!(peer.readings.lock().unwrap().is_empty(), "{readings:?}");
    }
    // Each peer has a separate synthetic hub. The queue asserts both early
    // termination on a stable match and the maximum read-only probe count.
    tokio::join!(
        check("zoom", "2/21", &[10, 10, 14, 14], "verified"),
        check("zoom", "2/21", &[14, 10, 10, 10, 10], "mismatch"),
        check("zoom", "2/21", &[10, 10, 10, 10, 10], "mismatch"),
        check("zoom", "2/21", &[10, 10, 10, 10, 14], "uncertain"),
        check("zoom", "zoom-ratio", &[14, 10, 14, 10, 14], "uncertain"),
        check("zoom", "zoom-ratio", &[14, 14], "verified"),
        check("zoom", "speaker/volume", &[14], "verified"),
        check("max", "2/20", &[14], "verified"),
        check("max", "2/20", &[10, 10], "mismatch"),
    );
}

#[tokio::test]
async fn a_lost_zoom_ack_stays_uncertain_even_if_all_readbacks_match() {
    // The normal peer read path echoes the requested value on every read.
    let peer = Peer::new("via_lost");
    let result = peer
        .run(json!({"execute":true,"items":[set("zoom","2/21",json!(14))]}))
        .await;
    assert_eq!(peer.sends(), 1);
    assert_eq!(result["items"][0]["status"], "uncertain");
    assert_eq!(result["complete"], false);
}

struct Home {
    before: Option<(u64, u64)>,
    after: Option<(u64, u64)>,
}

impl ZoomHome for Home {
    fn home<'a>(&'a self, did: &'a str, after_sync: bool) -> Operation<'a, Option<(u64, u64)>> {
        assert_eq!(did, "zoom");
        Box::pin(async move { Ok(if after_sync { self.after } else { self.before }) })
    }
}

const RETURNED: Home = Home {
    before: Some((10, 500)),
    after: Some((10, 500)),
};

fn zoom_request(execute: bool) -> Value {
    json!({"execute":execute,"items":[set("zoom","2/21",json!(14))]})
}

#[tokio::test]
async fn zoom_sync_previews_both_steps_and_checks_each_value_in_order() {
    let preview = Peer::new("via_scripted");
    preview.readings.lock().unwrap().push_back(10);
    let plan = preview.guarded(zoom_request(false), Some(&RETURNED)).await;
    let first = &plan["items"][0];
    assert_eq!(first["status"], "preview");
    assert_eq!(first["value"], 14);
    assert_eq!(first["zoomSync"]["status"], "preview");
    assert_eq!(first["zoomSync"]["value"], 10);
    assert_eq!(preview.sends(), 0);
    assert!(preview.reads_after_writes.lock().unwrap().is_empty());

    async fn confirm(base: u8) {
        let peer = Peer::new("via_scripted");
        let evidence = Some((u64::from(base), 500));
        let home = Home {
            before: evidence,
            after: evidence,
        };
        peer.readings
            .lock()
            .unwrap()
            .extend([base, base, base, 14, 14]);
        let result = peer.guarded(zoom_request(true), Some(&home)).await;
        let item = &result["items"][0];
        assert_eq!(item["zoomSync"]["status"], "verified", "{result}");
        assert_eq!(item["status"], "verified");
        assert_eq!(result["complete"], true);
        assert_eq!(*peer.reads_after_writes.lock().unwrap(), [0, 1, 1, 2, 2]);
        assert_eq!(
            peer.commands.lock().unwrap().as_slice(),
            &[
                json!({"op":"control","did":"zoom","siid":2,"piid":21,"value":base}),
                json!({"op":"control","did":"zoom","siid":2,"piid":21,"value":14}),
            ]
        );
    }
    tokio::join!(confirm(10), confirm(16));
}

#[tokio::test]
async fn zoom_sync_refuses_a_changed_home_and_never_replays_a_missing_ack() {
    for (mode, ratio) in [("via_scripted", 12), ("via_changed", 10)] {
        let peer = Peer::new(mode);
        peer.readings.lock().unwrap().push_back(ratio);
        let result = peer.guarded(zoom_request(true), Some(&RETURNED)).await;
        assert_eq!(result["items"][0]["status"], "skipped", "{result}");
        assert_eq!(result["complete"], false);
        assert_eq!(peer.sends(), 0);
        assert_eq!(*peer.reads_after_writes.lock().unwrap(), [0]);
    }
    async fn changed(after: Option<(u64, u64)>) {
        let home = Home { after, ..RETURNED };
        let peer = Peer::new("via_scripted");
        peer.readings.lock().unwrap().extend([10, 10, 10]);
        let result = peer.guarded(zoom_request(true), Some(&home)).await;
        assert_eq!(result["items"][0]["status"], "skipped", "{result}");
        assert_eq!(result["complete"], false);
        assert_eq!(*peer.reads_after_writes.lock().unwrap(), [0, 1, 1]);
        assert_eq!(peer.sends(), 1);
        assert_eq!(peer.commands.lock().unwrap()[0]["value"], 10);
    }
    tokio::join!(
        changed(None),
        changed(Some((11, 500))),
        changed(Some((10, 501)))
    );
    let lost = Peer::new("via_lost");
    lost.readings.lock().unwrap().push_back(10);
    let result = lost.guarded(zoom_request(true), Some(&RETURNED)).await;
    assert_eq!(
        result["items"][0]["zoomSync"]["status"], "uncertain",
        "{result}"
    );
    assert_eq!(result["complete"], false);
    assert_eq!(lost.sends(), 1);
    assert_eq!(lost.commands.lock().unwrap()[0]["value"], 10);
}

#[tokio::test]
async fn zoom_sync_is_exclusive_to_a_guarded_single_native_zoom_change() {
    async fn normal(mode: &'static str, args: Value, guard: Option<&dyn ZoomHome>) {
        let peer = Peer::new(mode);
        let result = peer.guarded(args.clone(), guard).await;
        assert_eq!(result["complete"], true, "{result}");
        let requested = args["items"].as_array().unwrap();
        let sent = peer.commands.lock().unwrap();
        assert_eq!(sent.len(), requested.len());
        for (msg, item) in sent.iter().zip(requested) {
            assert_eq!(msg["did"], item["device"]);
            assert_eq!(msg["value"], item["value"]);
        }
    }
    let absent = Home {
        before: None,
        after: None,
    };
    let unstamped = Home {
        before: Some((10, 0)),
        after: None,
    };
    let mut scene = zoom_request(true);
    scene["scene"] = json!("example");
    let mut batch = zoom_request(true);
    batch["items"]
        .as_array_mut()
        .unwrap()
        .push(set("a", "on", json!(true)));
    let single = |device, property, value| json!({"execute":true,"items":[set(device,property,json!(value))]});
    tokio::join!(
        normal("via_native", zoom_request(true), None),
        normal("via_native", zoom_request(true), Some(&absent)),
        normal("via_native", zoom_request(true), Some(&unstamped)),
        normal("normal", zoom_request(true), Some(&RETURNED)),
        normal("via_native", scene, Some(&RETURNED)),
        normal("via_native", batch, Some(&RETURNED)),
        normal("via_native", single("zoom", "2/21", 10), Some(&RETURNED)),
        normal(
            "via_native",
            single("zoom", "speaker/volume", 14),
            Some(&RETURNED)
        ),
        normal("via_native", single("max", "2/20", 14), Some(&RETURNED)),
    );
}

#[tokio::test]
async fn imaging_can_target_duplicate_hdr_and_chime_settings_by_address() {
    let p = Peer::new("normal");
    let result = p
        .run(json!({"execute":true,"items":[
            set("pro","2/13",json!(true)),
            set("pro","2/15",json!(2)),
            set("max","zoom-ratio",json!(120)),
            set("zoom","2/21",json!(90)),
            set("bell","receiver/ringtone",json!(1)),
            set("bell","video-doorbell/ringtone",json!(3)),
            set("remote","settings/quick-mode",json!(true)),
            set("aux-hub","indicator-light/on",json!(false))
        ]}))
        .await;
    assert_eq!(result["summary"], json!({"verified":8}), "{result}");
    assert_eq!(result["items"][4]["siid"], 9);
    assert_eq!(result["items"][5]["siid"], 2);
    let track = set("max", "human-tracking", json!(true));
    let scene = p
        .run(json!({"scene":"test","items":[track],"execute":true}))
        .await;
    assert_eq!(scene["complete"], false);
    assert_eq!(p.sends(), 8);
    let single = p.run(json!({"items":[track]})).await;
    assert_eq!(single["items"][0]["status"], "preview");
    assert_eq!(p.sends(), 8);
}

#[tokio::test]
async fn imaging_refuses_ambiguous_private_and_unsafe_commands() {
    let p = Peer::new("normal");
    for bad in [
        set("pro", "hdr-mode", json!(true)),
        set("pro", "2/13", json!(1)),
        set("pro", "2/15", json!(true)),
        set("max", "night-shot", json!(3)),
        set("zoom", "zoom-ratio", json!(91)),
        set("bell", "ringtone", json!(1)),
        set("bell", "2/7", json!(0)),
        set("bell", "speaker/volume", json!(0)),
        set("max", "speaker/volume", json!(101)),
        set("bell", "video-doorbell/on", json!(false)),
        set("pro", "camera-control/on", json!(false)),
        set("pro", "recording-mode", json!(2)),
        set("max", "privacy", json!(false)),
        set("max", "indicator-light/on", json!(false)),
        set("bell", "microphone/mute", json!(true)),
        set("zoom", "human-tracking", json!(false)),
        set("unknown", "2/3", json!(2)),
        json!({"device":"bell","action":"remote-call"}),
    ] {
        let result = p
            .run(json!({"execute":true,"items":[set("a","on",json!(true)),bad]}))
            .await;
        assert_eq!(result["items"][1]["status"], "denied", "{bad}");
        assert_eq!(result["items"][0]["status"], "skipped");
    }
    assert_eq!(p.sends(), 0);
}
