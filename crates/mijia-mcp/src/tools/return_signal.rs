//! Background worker only. The gateway owns the door decision and camera actions.
use super::{Connected, GraphId, Operations};
use mijia_rules::{Scope, text::Context};
use mijia_service::{
    Error,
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

async fn read_bounded<T>(
    request: impl std::future::Future<Output = mijia_service::Result<T>>,
) -> std::result::Result<T, &'static str> {
    match timeout(LIMIT, request).await {
        Ok(Ok(result)) => Ok(result),
        Err(_) | Ok(Err(Error::Timeout(_))) => Err("readTimeout"),
        Ok(Err(Error::Disconnected | Error::Replaced)) => Err("leaseChanged"),
        Ok(Err(_)) => Err("readFailed"),
    }
}

async fn read_marker(active: &Connected, id: &str) -> std::result::Result<u64, &'static str> {
    let hub = &active.inventory.lease().hub;
    let get = hub.read(
        ReadMethod::GetVarValue,
        json!({"scope":"global","id":id}),
        LIMIT,
    );
    value(&read_bounded(get).await?, id).ok_or("invalidMarker")
}

/// Only the monitored peer that actually returned to its first preset
/// qualifies. Neither the target nor the synchronization value comes from
/// user-supplied context, a saved command or a fixed magnification.
pub(super) struct HomeZoom<'a>(pub &'a Operations, pub &'a Connected);

fn parked_zoom(v: &Value) -> Option<u64> {
    let ratio = v["zoomTenths"].as_u64()?;
    (v["status"] == "ok"
        && v["activeIndex"] == 1
        && v["targetIndex"] == 1
        && v["atTarget"] == true
        && v["targetZoomTenths"] == ratio
        && (10..=90).contains(&ratio)
        && v["positionAgeSeconds"].as_u64()? <= 5
        && v["wanState"] == "quiet"
        && v["wifiState"] == "quiet"
        && v["returnHeld"] == false
        && v["wanPending"] == false
        && v["wifiCounterFrozen"] == false)
        .then_some(ratio)
}

impl mijia_service::control::ZoomHome for HomeZoom<'_> {
    fn home<'a>(
        &'a self,
        did: &'a str,
        after_sync: bool,
    ) -> mijia_service::ports::Operation<'a, Option<(u64, u64)>> {
        Box::pin(async move {
            let (ops, active) = (self.0, self.1);
            let Some(camera) = ops
                .camera
                .as_ref()
                .filter(|c| c.model(did) == Some("xiaomi.camera.083ac1"))
            else {
                return Ok(None);
            };
            let lease = active.inventory.lease();
            let Some(id) = lease.hub.identity() else {
                return Ok(None);
            };
            if !ops.return_lease(active, lease.generation, id) {
                return Ok(None);
            }
            let args = json!({"op":"activity"});
            let (report, returned, zoom_at, ratio) = tokio::join!(
                active.writer.camera_control(camera, did, &args),
                read_marker(active, "camZoomReturn"),
                read_marker(active, ZOOM_AT),
                read_marker(active, "camZoomRatio")
            );
            let (Ok(v), Ok(sent), Ok(at), Ok(value)) = (report, returned, zoom_at, ratio) else {
                return Ok(None);
            };
            // A manual zoom or later edit no longer corresponds to this
            // preset call. The sync itself can emit another ratio event.
            if sent == 0
                || at < sent
                || (!after_sync && at - sent > 5_000)
                || parked_zoom(&v) != Some(value)
                || !ops.return_lease(active, lease.generation, id)
            {
                return Ok(None);
            }
            Ok(Some((value, sent)))
        })
    }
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
        current().then_some((lease.generation, stamp.ok()?, [zoom.ok(), max.ok()]))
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
        self.try_return_signal(graph, generation, did, marker)
            .await
            .ok()
    }

    /// Err means the positive request did not start. Ok(false) is an
    /// unconfirmed attempt, never permission to retry. Only return fixed codes.
    pub async fn try_return_signal(
        &self,
        graph: &GraphId,
        generation: u64,
        did: &str,
        marker: u64,
    ) -> std::result::Result<bool, &'static str> {
        let camera = self.camera.as_ref().ok_or("cameraUnbound")?;
        let (id, check) = match camera.model(did) {
            Some(MODEL) if did == camera.did() => (PRO, HOME),
            Some("xiaomi.camera.083ac1") => ("camZoomReturn", ZOOM_AT),
            Some("xiaomi.camera.pc02") => ("camMaxReturn", MAX_AT),
            _ => return Err("cameraUnbound"),
        };
        let active = self.connected().map_err(|_| "disconnected")?;
        let hub = &active.inventory.lease().hub;
        let trusted = hub.identity().ok_or("untrusted")?;
        let current = || self.return_lease(&active, generation, trusted);
        // Skip busy windows. Coordinator acquires this same lock for dispatch
        // and revalidates the pinned lease, so release it before execute.
        let guard = self
            .connections
            .writer()
            .try_lock()
            .map_err(|_| "writerBusy")?;
        if !current() {
            return Err("leaseChanged");
        }
        let rule = read_bounded(query::graph(hub.as_ref(), graph)).await?;
        if !rule.enabled() || !wired(rule.nodes(), id, did) {
            return Err("graphInactive");
        }
        if !current() {
            return Err("leaseChanged");
        }
        if read_marker(&active, check).await? != marker {
            return Err("markerChanged");
        }
        let started = tokio::time::Instant::now();
        let previous = read_marker(&active, id).await?;
        drop(guard);
        // A native >0 card can remain true across different positive values.
        // Explicitly re-arm it. Never treat the neutral write as a movement.
        if previous != 0 {
            if !current() {
                return Err("leaseChanged");
            }
            if !store_signal(&active, id, 0).await? {
                return Err("rearmUnconfirmed");
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            let latest = read_bounded(query::graph(hub.as_ref(), graph)).await?;
            if !latest.enabled() || !wired(latest.nodes(), id, did) {
                return Err("graphInactive");
            }
            if latest.revisions().map_err(|_| "graphChanged")?.hash
                != rule.revisions().map_err(|_| "graphChanged")?.hash
            {
                return Err("graphChanged");
            }
        }
        let neutral = read_marker(&active, id).await;
        if previous != 0 && neutral != Ok(0) {
            return Err("rearmUnconfirmed");
        }
        if neutral? != 0 || read_marker(&active, check).await? != marker {
            return Err("markerChanged");
        }
        if started.elapsed() > Duration::from_secs(1) {
            return Err("stale");
        }
        if !current() {
            return Err("leaseChanged");
        }
        let now = self.clock.millis();
        if now == 0 {
            return Err("invalidClock");
        }
        Ok(store_signal(&active, id, now).await? && current())
    }
}

async fn store_signal(
    active: &Connected,
    id: &str,
    stamp: u64,
) -> std::result::Result<bool, &'static str> {
    let (Ok(scope), Ok(variable)) = ("global".parse::<Scope>(), id.parse()) else {
        return Err("invalidSignal");
    };
    let intent = Intent::Variable(VariableEdit::Set {
        scope: scope.clone(),
        id: variable,
        value: json!(stamp),
    });
    match active
        .writer
        .execute(&intent, &Context::empty(scope), false)
        .await
    {
        Ok(r) => Ok(r["success"] == true
            && r["id"] == id
            && r["scope"] == "global"
            && r["value"] == stamp),
        Err(Error::Busy(_)) => Err("writerBusy"),
        Err(Error::NotSent(_) | Error::Invalid(_)) => Err("notSent"),
        Err(Error::Replaced | Error::Disconnected) => Err("leaseChanged"),
        // Coordinator maps lost write responses to Unknown, never to a
        // preflight timeout. Preserve consumption on rejection or ambiguity.
        Err(Error::Rejected(_) | Error::Unknown(_) | Error::Partial(_)) => Ok(false),
        Err(Error::Timeout(_)) => Err("readTimeout"),
        Err(_) => Ok(false),
    }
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
    fn sync_uses_the_bound_preset_only_with_fresh_quiet_reports() {
        let home = json!({"status":"ok","activeIndex":1,"targetIndex":1,"atTarget":true,
            "targetZoomTenths":13,"zoomTenths":13,"positionAgeSeconds":1,
            "wanState":"quiet","wifiState":"quiet","returnHeld":false,"wanPending":false,"wifiCounterFrozen":false});
        assert_eq!(parked_zoom(&home), Some(13));
        for (field, changed) in [
            ("wanState", json!("likelyViewing")),
            ("wifiState", json!("unknown")),
            ("activeIndex", json!(2)),
            ("targetIndex", json!(2)),
            ("zoomTenths", json!(15)),
            ("positionAgeSeconds", json!(6)),
            ("atTarget", json!(false)),
            ("returnHeld", json!(true)),
            ("wifiCounterFrozen", json!(true)),
            ("wanPending", json!(true)),
            ("status", json!("unknown")),
        ] {
            let mut edited = home.clone();
            edited[field] = changed;
            assert_eq!(parked_zoom(&edited), None, "{field}");
            edited.as_object_mut().unwrap().remove(field);
            assert_eq!(parked_zoom(&edited), None, "missing {field}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn read_errors_do_not_expose_raw_data() {
        assert_eq!(
            read_bounded::<()>(std::future::pending()).await,
            Err("readTimeout")
        );
        assert_eq!(
            read_bounded::<()>(async { Err(Error::Timeout("private")) }).await,
            Err("readTimeout")
        );
        assert_eq!(
            read_bounded::<()>(async { Err(Error::Protocol("private")) }).await,
            Err("readFailed")
        );
    }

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
