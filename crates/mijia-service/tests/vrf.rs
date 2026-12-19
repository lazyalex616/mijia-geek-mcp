//! Paired control contract with a synthetic Geek Edition parent and LAN adapter.
use mijia_service::{
    Error,
    control::{Address, Command, climate::run},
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
    trap: &'static str,
    sent: Mutex<Vec<Value>>,
}
impl Peer {
    fn new(trap: &'static str) -> Arc<Self> {
        Arc::new(Self {
            trap,
            sent: Mutex::new(vec![]),
        })
    }
    async fn call(self: &Arc<Self>, args: Value) -> mijia_service::Result<Value> {
        let inv = Inventory::new(
            Lease {
                generation: 1,
                hub: self.clone(),
            },
            Arc::new(WallClock),
            self.clone(),
        );
        run(&inv, Some(self.as_ref()), &args).await
    }
}
impl HubReader for Peer {
    fn read(&self, method: ReadMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        assert_eq!(method, ReadMethod::GetDevList);
        Box::pin(async move {
            let mut list = json!({"777":{"model":"090615.gateway.ktvrf","online":true}});
            if self.trap == "duplicate_parent" {
                list["888"] = list["777"].clone();
            }
            Ok(json!({"devList":list}))
        })
    }
}
impl Hub for Peer {
    fn identity(&self) -> Option<HubIdentity> {
        Some(HubIdentity([8; 32]))
    }
    fn is_connected(&self) -> bool {
        true
    }
    fn close(&self) -> Operation<'_, ()> {
        unreachable!()
    }
    fn write(&self, _: WriteMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        panic!("must not send a parent command")
    }
}
impl Models for Peer {
    fn definition(&self, _: String) -> Operation<'_, Arc<Value>> {
        panic!("no cloud specification lookup")
    }
}
impl Reader for Peer {
    fn identity(&self) -> HubIdentity {
        HubIdentity([if self.trap == "foreign_hub" { 9 } else { 8 }; 32])
    }
    fn allows(&self, address: &Address) -> bool {
        self.trap != "no_grant" && matches!(address,Address::Property{did,..} if did=="proxy.777.1")
    }
    fn fetch(&self, query: Value) -> Operation<'_, Value> {
        Box::pin(async move {
            assert_eq!(query["op"], "vrf_read");
            let mut values = json!({"2/1":false,"2/2":0,"2/3":0,"2/4":25.0,"3/2":3,"4/2":23});
            if self.trap == "bad_value" {
                values["2/4"] = json!(true);
            }
            if query.get("did").is_some() {
                assert_eq!(query["did"], "proxy.777.1");
                if self.trap != "mismatch" {
                    values["2/4"] = json!(26.0);
                }
            }
            let mut row = json!({"did":"proxy.777.1","name":"Study空调","roomName":"Study",
                "model":"090615.aircondition.ktf","online":true,"values":values});
            if self.trap == "foreign_proxy" {
                row["did"] = json!("proxy.778.1");
            }
            let mut devices = vec![row.clone()];
            if self.trap == "duplicate" {
                devices.push(row);
            }
            Ok(
                json!({"parent":"777","route":if self.trap=="mixed"{"ha_cache"}else{"vrf_lan"},"devices":devices}),
            )
        })
    }
    fn control(&self, cmd: Command) -> Operation<'_, Value> {
        Box::pin(async move {
            self.sent.lock().unwrap().push(cmd.wire());
            if self.trap == "timeout" {
                return Err(Error::Timeout("LAN"));
            }
            Ok(json!({"status":"accepted"}))
        })
    }
}
fn change() -> Value {
    json!({"device":"Study","property":"temperature","value":26,"execute":true})
}

#[tokio::test]
async fn reads_and_previews_are_side_effect_free() {
    let p = Peer::new("");
    let all = p.call(json!({})).await.unwrap();
    assert_eq!(all["route"], "vrf_lan");
    assert_eq!(all["devices"][0]["modeName"], "制冷");
    assert_eq!(all["devices"][0]["fanName"], "高风");
    assert_eq!(all["devices"][0]["roomTemperature"], 23);
    assert_eq!(all["devices"][0]["power"], false);
    assert_eq!(all["devices"][0]["allowed"].as_array().unwrap().len(), 4);
    for (prop, v) in [
        ("power", json!(true)),
        ("mode", json!(2)),
        ("temperature", json!(25.0)),
        ("fan", json!(0)),
    ] {
        let result = p
            .call(json!({"device":"Study空调","property":prop,"value":v}))
            .await
            .unwrap();
        assert_eq!(result["change"]["status"], "preview");
        assert_eq!(result["execute"], false);
    }
    assert!(p.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn refuses_unbound_targets_bad_values_and_false_routes() {
    for trap in [
        "duplicate_parent",
        "foreign_hub",
        "foreign_proxy",
        "duplicate",
        "mixed",
    ] {
        let p = Peer::new(trap);
        assert!(p.call(change()).await.is_err());
        assert!(p.sent.lock().unwrap().is_empty());
    }
    for trap in ["no_grant", "bad_value"] {
        let p = Peer::new(trap);
        assert_eq!(
            p.call(change()).await.unwrap()["change"]["status"],
            "denied"
        );
        assert!(p.sent.lock().unwrap().is_empty());
    }
    let p = Peer::new("");
    for (field, v) in [
        ("temperature", json!(25.5)),
        ("temperature", json!(33)),
        ("mode", json!(4)),
        ("power", json!(1)),
        ("fan", json!(-1)),
        ("fault", json!(0)),
        ("roomTemperature", json!(27)),
    ] {
        assert!(
            p.call(json!({"device":"Study","property":field,"value":v,"execute":true}))
                .await
                .is_err()
        );
    }
    assert!(p.call(json!({"execute":true})).await.is_err());
    assert!(p.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn one_child_one_send_and_exact_readback() {
    for (trap, status) in [
        ("", "verified"),
        ("mismatch", "mismatch"),
        ("timeout", "uncertain"),
    ] {
        let p = Peer::new(trap);
        let result = p.call(change()).await.unwrap();
        assert_eq!(result["change"]["status"], status);
        assert_eq!(result["complete"], status == "verified");
        assert_eq!(
            p.sent.lock().unwrap().as_slice(),
            &[json!({"op":"control","did":"proxy.777.1","siid":2,"piid":4,"value":26})]
        );
    }
}
