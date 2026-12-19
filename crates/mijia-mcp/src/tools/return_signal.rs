//! Background worker only. The gateway owns the door decision and camera actions.
use super::{Connected, GraphId, Operations};
use mijia_rules::{Scope, text::Context};
use mijia_service::{
    commit::camera::MODEL,
    plan::{Intent, VariableEdit},
    ports::{HubIdentity, ReadMethod},
    query,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;

const HOME: &str = "cameraHomeAt";
const PRO: &str = "camProReturn";
const LIMIT: Duration = Duration::from_secs(3);

const ZOOM_AT: &str = "camZoomAt";
const MAX_AT: &str = "camMaxAt";
#[cfg(test)]
fn marker(data: &Value) -> Option<u64> {
    value(data, HOME)
}
fn value(data: &Value, expected: &str) -> Option<u64> {
    if data.get("scope").is_some_and(|v| v != "global")
        || data.get("id").is_some_and(|v| v != expected)
    {
        return None;
    }
    data["value"].as_u64().or_else(|| {
        let raw = data["value"].as_str()?;
        if !raw.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        raw.parse().ok()
    })
}

async fn read_marker(active: &Connected, id: &str) -> Option<u64> {
    let hub = &active.inventory.lease().hub;
    let get = hub.read(
        ReadMethod::GetVarValue,
        json!({"scope":"global","id":id}),
        LIMIT,
    );
    value(&timeout(LIMIT, get).await.ok()?.ok()?, id)
}

impl Operations {
    fn return_lease(&self, active: &Connected, generation: u64, identity: HubIdentity) -> bool {
        let pinned = active.inventory.lease();
        self.connections.active().is_some_and(|lease| {
            lease.generation == generation
                && pinned.generation == generation
                && Arc::ptr_eq(&lease.hub, &pinned.hub)
                && lease.hub.is_connected()
                && lease.hub.identity() == Some(identity)
        })
    }

    /// Local hints only. A changed timestamp requests a fresh device sample.
    /// Never interpret a reported magnification itself as permission to move.
    pub async fn return_state(&self) -> Option<(u64, u64, [Option<u64>; 2])> {
        let active = self.connected().ok()?;
        let lease = active.inventory.lease();
        let trusted = lease.hub.identity()?;
        let current = || self.return_lease(&active, lease.generation, trusted);
        if !current() {
            return None;
        }
        let (stamp, zoom, max) = tokio::join!(
            read_marker(&active, HOME),
            read_marker(&active, ZOOM_AT),
            read_marker(&active, MAX_AT)
        );
        current().then_some((lease.generation, stamp?, [zoom, max]))
    }

    /// None means no dispatch was attempted. Some(false) is indeterminate.
    /// A confirmed receipt only proves that the signal was stored.
    pub async fn return_signal(
        &self,
        graph: &GraphId,
        generation: u64,
        did: &str,
        marker: u64,
    ) -> Option<bool> {
        let camera = self.camera.as_ref()?;
        let (id, check) = match camera.model(did) {
            Some(MODEL) if did == camera.did() => (PRO, HOME),
            Some("xiaomi.camera.083ac1") => ("camZoomReturn", ZOOM_AT),
            Some("xiaomi.camera.pc02") => ("camMaxReturn", MAX_AT),
            _ => return None,
        };
        let Ok(active) = self.connected() else {
            return None;
        };
        let hub = &active.inventory.lease().hub;
        let trusted = hub.identity()?;
        let current = || self.return_lease(&active, generation, trusted);
        // Skip busy windows. Coordinator acquires this same lock for dispatch
        // and revalidates the pinned lease, so release it before execute.
        let Ok(guard) = self.connections.writer().try_lock() else {
            return None;
        };
        if !current() {
            return None;
        }
        let Ok(Ok(rule)) = timeout(LIMIT, query::graph(hub.as_ref(), graph)).await else {
            return None;
        };
        if !rule.enabled() || !wired(rule.nodes(), id, did) || !current() {
            return None;
        }
        if read_marker(&active, check).await != Some(marker) {
            return None;
        }
        let started = tokio::time::Instant::now();
        let previous = read_marker(&active, id).await?;
        drop(guard);
        // A native >0 card can remain true across different positive values.
        // Explicitly re-arm it. Never treat the neutral write as a movement.
        if previous != 0 {
            if !current() || !store_signal(&active, id, 0).await {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            let latest = timeout(LIMIT, query::graph(hub.as_ref(), graph))
                .await
                .ok()?
                .ok()?;
            if !latest.enabled() || latest.revisions().ok()?.hash != rule.revisions().ok()?.hash {
                return None;
            }
        }
        if read_marker(&active, id).await != Some(0)
            || read_marker(&active, check).await != Some(marker)
            || started.elapsed() > Duration::from_secs(1)
            || !current()
        {
            return None;
        }
        let now = self.clock.millis();
        if now == 0 {
            return None;
        }
        Some(store_signal(&active, id, now).await && current())
    }
}

async fn store_signal(active: &Connected, id: &str, stamp: u64) -> bool {
    let (Ok(scope), Ok(variable)) = ("global".parse::<Scope>(), id.parse()) else {
        return false;
    };
    let intent = Intent::Variable(VariableEdit::Set {
        scope: scope.clone(),
        id: variable,
        value: json!(stamp),
    });
    active
        .writer
        .execute(&intent, &Context::empty(scope), false)
        .await
        .is_ok_and(|r| {
            r["success"] == true && r["id"] == id && r["scope"] == "global" && r["value"] == stamp
        })
}

fn wired(nodes: &[Value], id: &str, did: &str) -> bool {
    let mut sources = nodes.iter().filter(|n| {
        n["type"] == "varChange" && n["props"]["scope"] == "global" && n["props"]["id"] == id
    });
    let Some(source) = sources.next() else {
        return false;
    };
    let p = &source["props"];
    if sources.next().is_some()
        || p["varType"] != "number"
        || p["preload"] != false
        || p["operator"] != ">"
        || p["v1"] != 0
    {
        return false;
    }
    let target = |wire: &Value, suffix: &str| {
        let key = wire.as_str()?.strip_suffix(suffix)?;
        nodes.iter().find(|n| n["id"] == key)
    };
    let one = |node: &Value, port: &str, suffix: &str| {
        let [wire] = node["outputs"][port].as_array()?.as_slice() else {
            return None;
        };
        target(wire, suffix)
    };
    let preset = |n: &Value, index: u8| {
        let p = &n["props"];
        n["type"] == "deviceOutput"
            && p["did"] == did
            && p["siid"] == 10
            && p["piid"] == 2
            && p["value"] == index
            && p.get("aiid").is_none()
            && p.get("scope").is_none()
            && n["outputs"]["output"].as_array().is_some_and(Vec::is_empty)
    };
    if id != PRO {
        return one(source, "output", ".trigger").is_some_and(|n| preset(n, 1));
    }
    let Some(door) = one(source, "output", ".input") else {
        return false;
    };
    let p = &door["props"];
    if door["type"] != "deviceGet"
        || p["siid"] != 2
        || p["piid"] != 2
        || p["operator"] != "="
        || p["dtype"] != "boolean"
        || p["v1"] != false
        || !p["did"].is_string()
    {
        return false;
    }
    // Only the existing cameraHomeAt side effects may share the camera path.
    let mark = |n: &Value, expression: &str| {
        let var = &n["props"];
        n["type"] == "varSetNumber"
            && var["scope"] == "global"
            && var["id"] == HOME
            && var["elements"] == json!([{"type":"const","value":expression}])
            && n["outputs"]["output"].as_array().is_some_and(Vec::is_empty)
    };
    [("output", 2), ("output2", 1)]
        .into_iter()
        .all(|(port, index)| {
            let Some(join) = one(door, port, ".input1") else {
                return false;
            };
            let Some(links) = join["outputs"]["output"].as_array() else {
                return false;
            };
            let mut output = false;
            join["type"] == "signalOr"
                && links.len() == 2
                && links.iter().all(|wire| {
                    if let Some(device) = target(wire, ".trigger") {
                        if output || !preset(device, index) {
                            return false;
                        }
                        output = true;
                        return true;
                    }
                    let Some(side) = target(wire, ".input") else {
                        return false;
                    };
                    if index == 2 {
                        return mark(side, "0");
                    }
                    let props = &side["props"];
                    side["type"] == "deviceGet"
                        && props["did"] == p["did"]
                        && props["siid"] == 2
                        && props["piid"] == 2
                        && props["operator"] == "="
                        && props["v1"] == true
                        && side["outputs"]["output2"]
                            .as_array()
                            .is_some_and(Vec::is_empty)
                        && one(side, "output", ".input").is_some_and(|n| mark(n, "now()"))
                })
                && output
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_open_or_numeric_home_markers_only() {
        assert_eq!(
            marker(&json!({"scope":"global","id":HOME,"value":0})),
            Some(0)
        );
        assert_eq!(marker(&json!({"value":"1024"})), Some(1024));
        for bad in [
            json!({"scope":"local","value":5}),
            json!({"id":"other","value":5}),
            json!({"value":"-1"}),
            json!({"value":false}),
            json!({"value":1.5}),
            json!({}),
        ] {
            assert_eq!(marker(&bad), None);
        }
    }

    fn source(id: &str, wire: &str) -> Value {
        json!({"id":"source","type":"varChange","props":{"scope":"global","id":id,
            "varType":"number","operator":">","v1":0,"preload":false},"outputs":{"output":[wire]}})
    }

    fn output(id: &str, pos: u8) -> Value {
        json!({"id":id,"type":"deviceOutput","props":{"did":"42","siid":10,"piid":2,"value":pos},
            "outputs":{"output":[]}})
    }

    #[test]
    fn no_unwired_replaced_ambiguous_or_preloaded_trigger() {
        for id in ["camZoomReturn", "camMaxReturn"] {
            let mut nodes = vec![source(id, "home.trigger"), output("home", 1)];
            assert!(wired(&nodes, id, "42"));
            assert!(!wired(&nodes, id, "43"));
            assert!(!wired(&nodes, PRO, "42"));
            nodes.push(nodes[0].clone());
            assert!(!wired(&nodes, id, "42"));
            nodes.pop();
            nodes[0]["props"]["preload"] = json!(true);
            assert!(!wired(&nodes, id, "42"));
            nodes[0] = source(id, "missing.trigger");
            assert!(!wired(&nodes, id, "42"));
        }
    }

    #[test]
    fn primary_requires_both_native_door_branches_and_expected_signals() {
        let mut nodes = vec![
            source(PRO, "door.input"),
            output("home", 1),
            output("away", 2),
            json!({"id":"door","type":"deviceGet","props":{"did":"43","siid":2,"piid":2,"dtype":"boolean","operator":"=","v1":false},"outputs":{"output":["opened.input1"],"output2":["closed.input1"]}}),
            json!({"id":"opened","type":"signalOr","outputs":{"output":["away.trigger","zero.input"]}}),
            json!({"id":"closed","type":"signalOr","outputs":{"output":["home.trigger","check.input"]}}),
            json!({"id":"check","type":"deviceGet","props":{"did":"43","siid":2,"piid":2,"operator":"=","v1":true},"outputs":{"output":["mark.input"],"output2":[]}}),
        ];
        for (id, value) in [("zero", "0"), ("mark", "now()")] {
            nodes.push(json!({"id":id,"type":"varSetNumber","props":{"scope":"global","id":HOME,"elements":[{"type":"const","value":value}]},"outputs":{"output":[]}}));
        }
        assert!(wired(&nodes, PRO, "42"));
        for (i, field, value) in [
            (1, "value", json!(2)),
            (3, "v1", json!(true)),
            (6, "did", json!("44")),
            (8, "id", json!("other")),
        ] {
            let mut bad = nodes.clone();
            bad[i]["props"][field] = value;
            assert!(!wired(&bad, PRO, "42"));
        }
        nodes[0] = source(PRO, "home.trigger");
        assert!(!wired(&nodes, PRO, "42"));
    }
}
