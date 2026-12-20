//! Run a parsed CLI command through the real MCP schema, controls and receipt
//! validation. The two emulated rooms share one bus; no gateway session exists.
use super::{Operation, Tools, Value, json, parse};
use mijia_gateway::session::Sessions;
use mijia_mcp::tools::Operations;
use mijia_service::{
    Result,
    control::{
        Address, Command,
        climate::{VrfRoster, VrfUnit},
    },
    ports::{Connector, Hub, HubIdentity, LoginCode, Models, RandomIds, WallClock},
    telemetry::Reader,
};
use std::sync::{Arc, Mutex};

struct Bus(Mutex<[Value; 2]>);
impl Connector for Bus {
    fn connect(&self, _: String, _: LoginCode) -> Operation<'_, Arc<dyn Hub>> {
        panic!("no Geek session")
    }
}
impl Models for Bus {
    fn definition(&self, _: String) -> Operation<'_, Arc<Value>> {
        panic!("no remote model")
    }
}
impl Reader for Bus {
    fn identity(&self) -> HubIdentity {
        HubIdentity([7; 32])
    }
    fn native_vrf(&self) -> Option<VrfRoster> {
        Some(VrfRoster {
            parent: "31".into(),
            units: vec![
                VrfUnit {
                    did: "proxy.31.2".into(),
                    name: "North空调".into(),
                    room: "North".into(),
                },
                VrfUnit {
                    did: "proxy.31.5".into(),
                    name: "South空调".into(),
                    room: "South".into(),
                },
            ],
        })
    }
    fn fetch(&self, req: Value) -> Operation<'_, Value> {
        assert_eq!(req["op"], "vrf_read");
        let mut rows = Vec::new();
        for (u, v) in self
            .native_vrf()
            .unwrap()
            .units
            .iter()
            .zip(self.0.lock().unwrap().iter())
        {
            if req.get("did").is_some_and(|d| d != &u.did) {
                continue;
            }
            rows.push(json!({"did":u.did,"name":u.name,"roomName":u.room,"model":"090615.aircondition.ktf",
                "online":true,"values":v}));
        }
        Box::pin(async move {
            Ok(json!({"route":"vrf_lan","parent":"31","transport":"native_miio","devices":rows}))
        })
    }
    fn allows(&self, address: &Address) -> bool {
        matches!(
            address,
            Address::Property {
                piid: 4,
                siid: 2,
                ..
            }
        )
    }
    fn control_vrf(&self, cmd: Command, before: Value) -> Operation<'_, Value> {
        assert!(self.allows(cmd.address()));
        let msg = cmd.wire();
        let idx = self
            .native_vrf()
            .unwrap()
            .units
            .iter()
            .position(|u| msg["did"] == u.did)
            .unwrap();
        let mut rooms = self.0.lock().unwrap();
        assert_eq!(rooms[idx]["2/4"], before);
        assert_ne!(msg["value"], before);
        rooms[idx]["2/4"] = msg["value"].clone();
        Box::pin(async { Ok(json!({"transport":"native_miio","status":"accepted"})) })
    }
}
struct Service(Operations);
impl Tools for Service {
    fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
        Box::pin(async move {
            let result = self.0.invoke(name, args).await;
            assert_ne!(result.is_error, Some(true), "{result:?}");
            Ok(result.structured_content.unwrap())
        })
    }
}

#[tokio::test]
async fn cli_ac_offline_native_round_trip() -> Result<()> {
    let temp = tempfile::tempdir().unwrap();
    let room = json!({"2/1":false,"2/2":0,"2/3":0,"2/4":25,"3/2":0,"4/2":27});
    let bus = Arc::new(Bus(Mutex::new([room.clone(), room])));
    let service = Service(
        Operations::new(
            Arc::new(Sessions::new(bus.clone())),
            bus.clone(),
            Arc::new(mijia_state::FileState::new(temp.path().join("private"))),
            Arc::new(WallClock),
            Arc::new(RandomIds),
            None,
        )
        .with_reader(Some(bus.clone())),
    );
    let run = |args: &[&str]| parse(args).unwrap();
    let before = run(&["ac", "all", "温度", "24", "--dry-run"])
        .call(&service)
        .await?;
    assert_eq!(before["changes"][0]["status"], "preview");
    assert_eq!(bus.0.lock().unwrap()[0]["2/4"], 25);
    let result = run(&["ac", "North", "温度", "24", "--execute"])
        .call(&service)
        .await?;
    assert_eq!(result["change"]["actual"], 24);
    assert_eq!(bus.0.lock().unwrap()[1]["2/4"], 25);
    let report = run(&["ac", "North,South", "温度", "24", "--execute"])
        .call(&service)
        .await?;
    assert_eq!(report["changes"][0]["status"], "unchanged");
    assert_eq!(report["changes"][1]["status"], "verified");
    assert_eq!(report["complete"], true);
    let rejected = run(&["ac", "South", "开机", "--execute"])
        .call(&service)
        .await?;
    assert_eq!(rejected["change"]["status"], "denied");
    assert_eq!(rejected["complete"], false);
    Ok(())
}
