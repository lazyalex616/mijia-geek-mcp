//! Only a fresh, settled home event can start a visual check. Every write
//! belongs to the original rule, marker and authenticated hub lease.
use super::{Camera, Connected, GraphId, Operations};
use mijia_rules::ContentRevision;
use mijia_service::{
    ports::{HubIdentity, Operation, ReadMethod},
    query,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};

const MARKER: &str = "cameraHomeAt";
const READ_LIMIT: Duration = Duration::from_secs(3);
const SAMPLE_LIMIT: Duration = Duration::from_secs(8);
const SETTLE_MS: u64 = 6_000;
const CHECK_MS: u64 = 28_000;
const TRIGGER_MS: u64 = 57_000;
const RESTORE_MS: u64 = 180_000;

pub trait AlignmentPort: Send + Sync {
    fn target(&self) -> (i32, i32);
    fn sample(&self) -> Operation<'_, Option<Measurement>>;
}

#[derive(Clone, Copy)]
pub struct Measurement {
    pub dx: i32,
    pub dy: i32,
    pub frame_hash: u64,
}

impl Measurement {
    fn displacement(self) -> u32 {
        self.dx.unsigned_abs().max(self.dy.unsigned_abs())
    }
}

fn marker(data: &Value, scope: &str) -> Option<u64> {
    if data.get("scope").is_some_and(|s| s != scope)
        || data.get("id").is_some_and(|id| id != MARKER)
    {
        return None;
    }
    let value = &data["value"];
    value.as_u64().or_else(|| {
        let raw = value.as_str()?;
        if !raw.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        raw.parse().ok()
    })
}

struct Check<'a> {
    ops: &'a Operations,
    active: &'a Connected,
    trusted: HubIdentity,
    graph: &'a GraphId,
    watch: &'a dyn AlignmentPort,
    camera: &'a Camera,
}

impl Operations {
    /// Only started by the configured server. Keep one check in flight and
    /// consume its marker before sampling, even when a later step fails.
    pub async fn run_alignment(
        self: Arc<Self>,
        graph_id: GraphId,
        watch: Arc<dyn AlignmentPort>,
        automatic: bool,
    ) {
        let Some(camera) = &self.camera else { return };
        let mut last = 0;
        let mut ticks = interval(Duration::from_secs(7));
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            ticks.tick().await;
            let Ok(active) = self.connected() else {
                continue;
            };
            let Some(trusted) = active.inventory.lease().hub.identity() else {
                continue;
            };
            let check = Check {
                ops: &self,
                active: &active,
                trusted,
                graph: &graph_id,
                watch: watch.as_ref(),
                camera,
            };
            let Some(event) = check.read_marker().await else {
                continue;
            };
            if event <= last || !check.fresh(event, CHECK_MS) {
                continue;
            }
            last = event;
            let outcome = check.run(event, automatic).await;
            eprintln!("camera alignment: {outcome}");
        }
    }
}

impl Check<'_> {
    fn current(&self) -> bool {
        let pinned = self.active.inventory.lease();
        self.ops.connections.active().is_some_and(|lease| {
            lease.generation == pinned.generation
                && Arc::ptr_eq(&lease.hub, &pinned.hub)
                && lease.hub.is_connected()
                && lease.hub.identity() == Some(self.trusted)
        })
    }

    fn fresh(&self, event: u64, limit: u64) -> bool {
        event != 0
            && self
                .ops
                .clock
                .millis()
                .checked_sub(event)
                .is_some_and(|age| (SETTLE_MS..=limit).contains(&age))
    }

    async fn read_marker(&self) -> Option<u64> {
        if !self.current() {
            return None;
        }
        let scope = "global";
        let data = self
            .active
            .inventory
            .lease()
            .hub
            .read(
                ReadMethod::GetVarValue,
                json!({"scope":scope, "id":MARKER}),
                READ_LIMIT,
            )
            .await
            .ok()?;
        if !self.current() {
            return None;
        }
        marker(&data, scope)
    }

    async fn revision(&self) -> Option<ContentRevision> {
        if !self.current() {
            return None;
        }
        let hub = self.active.inventory.lease().hub.as_ref();
        let graph = timeout(READ_LIMIT, query::graph(hub, self.graph))
            .await
            .ok()?
            .ok()?;
        // Older hub IDs cannot always create a valid rule-local scope. A
        // global signal is accepted only for its configured producer graph.
        let writes = |expression: &str| {
            graph.nodes().iter().any(|n| {
                let props = &n["props"];
                n["type"] == "varSetNumber"
                    && props["scope"] == "global"
                    && props["id"] == MARKER
                    && props["elements"].as_array().is_some_and(|a| {
                        a.len() == 1 && a[0]["type"] == "const" && a[0]["value"] == expression
                    })
            })
        };
        let owns_camera = graph.nodes().iter().any(|n| {
            let p = &n["props"];
            n["type"] == "deviceOutput"
                && p["did"] == self.camera.did()
                && p["siid"] == 10
                && p["piid"] == 2
                && p["value"] == 1
        });
        if !graph.enabled() || !self.current() || !writes("now()") || !writes("0") || !owns_camera {
            return None;
        }
        Some(graph.revisions().ok()?.hash)
    }

    async fn home(&self, event: u64, limit: u64) -> bool {
        self.read_marker().await == Some(event) && self.fresh(event, limit)
    }

    async fn measure(
        &self,
        event: u64,
        verify: bool,
        seen: &mut Vec<Measurement>,
    ) -> Result<(), &'static str> {
        let first = seen.len();
        for i in 0..3 {
            if i != 0 {
                sleep(Duration::from_secs(1)).await;
            }
            let limit = match (verify, i) {
                (true, _) => RESTORE_MS,
                (false, 0) => CHECK_MS,
                _ => TRIGGER_MS,
            };
            if !self.home(event, limit).await {
                return Err("state changed");
            }
            let Ok(Ok(Some(frame))) = timeout(SAMPLE_LIMIT, self.watch.sample()).await else {
                return Err("untrusted frame");
            };
            eprintln!("camera alignment: sample dx={} dy={}", frame.dx, frame.dy);
            if seen.iter().any(|p| p.frame_hash == frame.frame_hash) {
                return Err("duplicate frame");
            }
            if !verify {
                if frame.displacement() < 90 {
                    return Err(if i == 0 {
                        "within tolerance"
                    } else {
                        "inconsistent"
                    });
                }
                if seen
                    .iter()
                    .any(|p| p.dx.abs_diff(frame.dx) > 10 || p.dy.abs_diff(frame.dy) > 10)
                {
                    return Err("inconsistent");
                }
            }
            seen.push(frame);
        }
        if verify && seen[first..].iter().any(|p| p.displacement() > 60) {
            return Err("not restored");
        }
        Ok(())
    }

    // A motor that has not reached its saved position can be restored
    // without sweeping the room. A changed preset invalidates the reference.
    async fn at_target(&self) -> Option<bool> {
        let (x, y) = self.watch.target();
        let writer = &self.active.writer;
        let presets = writer
            .camera_control(self.camera, self.camera.did(), &json!({"op":"list"}))
            .await
            .ok()?;
        let saved = presets["presets"]
            .as_array()?
            .iter()
            .find(|v| v["index"] == 1)?;
        if saved["angle"] != x
            || saved["elevation"] != y
            || presets.get("activeIndex").is_some_and(|v| v != 1)
        {
            return None;
        }
        let reply = writer
            .camera_control(self.camera, self.camera.did(), &json!({"op":"position"}))
            .await
            .ok()?;
        let pos = &reply["position"];
        let a = i32::try_from(pos["angle"].as_i64()?).ok()?;
        let e = i32::try_from(pos["elevation"].as_i64()?).ok()?;
        if a.abs_diff(x) > 6 || e.abs_diff(y) > 9 {
            return None;
        }
        Some((a, e) == (x, y))
    }

    async fn verify_home(
        &self,
        event: u64,
        revision: &ContentRevision,
        seen: &mut Vec<Measurement>,
    ) -> Result<(), &'static str> {
        sleep(Duration::from_secs(6)).await;
        if self.revision().await.as_ref() != Some(revision) {
            return Err("rule changed");
        }
        self.measure(event, true, seen).await?;
        if !self.home(event, RESTORE_MS).await || self.revision().await.as_ref() != Some(revision) {
            return Err("state changed");
        }
        Ok(())
    }

    async fn run(&self, event: u64, automatic: bool) -> &'static str {
        let Some(revision) = self.revision().await else {
            return "rule unavailable";
        };
        if !self.fresh(event, CHECK_MS) {
            return "expired";
        }
        let mut seen = Vec::with_capacity(6);
        if let Err(reason) = self.measure(event, false, &mut seen).await {
            return reason;
        }
        if self.revision().await.as_ref() != Some(&revision) || !self.home(event, TRIGGER_MS).await
        {
            return "state changed";
        }
        if !automatic {
            return "drift observed";
        }
        let writer = &self.active.writer;
        let Some(at_target) = self.at_target().await else {
            return "position or reference mismatch";
        };
        if self.revision().await.as_ref() != Some(&revision) || !self.home(event, TRIGGER_MS).await
        {
            return "state changed";
        }
        if !at_target {
            // Re-evaluate any residual on the next independent home event.
            // Never follow an uncertain write with a second movement.
            let args = json!({"op":"goto","index":1,"execute":true});
            match writer
                .camera_control(self.camera, self.camera.did(), &args)
                .await
            {
                Ok(v) if v["status"] == "verified" || v["status"] == "sent" => {
                    eprintln!("camera alignment: direct preset sent")
                }
                Ok(v) if v["status"] == "unknown" => {
                    eprintln!("camera alignment: direct preset unknown")
                }
                _ => return "preset refused",
            }
            return match self.verify_home(event, &revision, &mut seen).await {
                Ok(()) => "restored with preset",
                Err(reason) => reason,
            };
        }
        match writer.visual_calibration(self.camera, event).await {
            Ok(v) if v["status"] == "sent" => eprintln!("camera alignment: calibration sent"),
            Ok(v) if v["status"] == "unknown" => eprintln!("camera alignment: calibration unknown"),
            Ok(v) if v["status"] == "cooldown" => return "cooldown",
            _ => return "calibration refused",
        }
        sleep(Duration::from_secs(45)).await;
        if self.revision().await.as_ref() != Some(&revision) {
            return "rule changed";
        }
        let index = match self.read_marker().await {
            Some(0) => 2,
            Some(stamp) if stamp == event => 1,
            _ => return "state changed",
        };
        if !self.fresh(event, RESTORE_MS) {
            return "expired";
        }
        let args = json!({"op":"goto","index":index,"execute":true});
        match writer
            .camera_control(self.camera, self.camera.did(), &args)
            .await
        {
            Ok(v) if v["status"] == "sent" || v["status"] == "verified" => {
                eprintln!("camera alignment: preset sent")
            }
            Ok(v) if v["status"] == "unknown" => eprintln!("camera alignment: preset unknown"),
            _ => return "preset refused",
        }
        if index == 2 {
            return "open preset requested";
        }
        match self.verify_home(event, &revision, &mut seen).await {
            Ok(()) => "restored",
            Err(reason) => reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mijia_service::{
        commit::camera::{CalibrationPort, MODEL, Status},
        ports::{
            Clock, Connections, Document, Hub, HubReader, Lease, LoginCode, Models, Owner,
            RandomIds, State, Update, WriteMethod,
        },
    };
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::time::Instant;
    use uuid::Uuid;

    const EVENT: u64 = 1_000_000;
    struct Fake {
        case: &'static str,
        start: Instant,
        frames: AtomicU64,
        calibrations: AtomicU64,
        preset: AtomicU64,
    }
    impl Clock for Fake {
        fn millis(&self) -> u64 {
            EVENT
                + match self.case {
                    "old" => 28_001,
                    "early" => 5_999,
                    _ => 6_000,
                }
                + self.start.elapsed().as_millis() as u64
        }
    }
    impl HubReader for Fake {
        fn read(&self, method: ReadMethod, _: Value, _: Duration) -> Operation<'_, Value> {
            Box::pin(async move {
                let later = self.start.elapsed().as_secs() >= 45;
                Ok(match method {
                    ReadMethod::GetVarValue => {
                        let stamp = match self.case {
                            "open during sampling" if self.frames.load(Ordering::Relaxed) >= 1 => 0,
                            "opened" if later => 0,
                            "new home" if later => EVENT + 1,
                            "missing" if later => return Ok(json!({})),
                            _ => EVENT,
                        };
                        json!({"scope":"global","id":MARKER,"value":stamp})
                    }
                    ReadMethod::GetGraphList => {
                        let disabled =
                            self.case == "disabled" || (self.case == "turned off" && later);
                        json!([{"id":"demo","enable":!disabled}])
                    }
                    ReadMethod::GetGraph => {
                        if later && self.case == "edited" {
                            json!({"id":"demo","nodes":[{"id":"b","type":"onLoad"}]})
                        } else {
                            json!({"id":"demo","nodes":[
                                {"id":"mark","type":"varSetNumber","props":{"scope":"global","id":MARKER,"elements":[{"type":"const","value":"now()"}]}},
                                {"id":"clear","type":"varSetNumber","props":{"scope":"global","id":MARKER,"elements":[{"type":"const","value":"0"}]}},
                                {"id":"home","type":"deviceOutput","props":{"did":"101","siid":10,"piid":2,"value":1}}
                            ]})
                        }
                    }
                    ReadMethod::GetDevList => {
                        json!({"devList":{"101":{"model":MODEL,"online":true}}})
                    }
                    _ => panic!(),
                })
            })
        }
    }
    impl Hub for Fake {
        fn identity(&self) -> Option<HubIdentity> {
            Some(HubIdentity([7; 32]))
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

    struct Session(Arc<Fake>, tokio::sync::Mutex<()>);
    impl Connections for Session {
        fn active(&self) -> Option<Lease> {
            let replaced = self.0.case == "reconnected" && self.0.start.elapsed().as_secs() >= 45;
            Some(Lease {
                generation: if replaced { 2 } else { 1 },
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
    impl Models for Fake {
        fn definition(&self, _: String) -> Operation<'_, Arc<Value>> {
            panic!()
        }
    }
    impl State for Fake {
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
    impl AlignmentPort for Fake {
        fn target(&self) -> (i32, i32) {
            (50, 50)
        }
        fn sample(&self) -> Operation<'_, Option<Measurement>> {
            Box::pin(async move {
                let i = self.frames.fetch_add(1, Ordering::Relaxed);
                let dx = match (self.case, i) {
                    ("blocked", 1) | ("half open", 0) => return Ok(None),
                    ("small", 0) => 89,
                    ("unstable", 1) => 101,
                    ("moving", 2) => -90,
                    ("not restored" | "direct incomplete", 4) => 61,
                    (_, 0..=2) => 90,
                    _ => 60,
                };
                let frame_hash = if self.case == "repeated" { 1 } else { i + 1 };
                Ok(Some(Measurement {
                    dx,
                    dy: -2,
                    frame_hash,
                }))
            })
        }
    }
    struct Port(Arc<Fake>);
    impl CalibrationPort for Port {
        fn request<'a>(&'a self, _: &'a str, _: bool) -> Operation<'a, Status> {
            panic!()
        }
        fn visual_request<'a>(&'a self, _: &'a str, event: u64) -> Operation<'a, Status> {
            assert_eq!(event, EVENT);
            assert_eq!(self.0.frames.load(Ordering::Relaxed), 3);
            assert!(self.0.start.elapsed() >= Duration::from_secs(2));
            assert_eq!(self.0.calibrations.fetch_add(1, Ordering::Relaxed), 0);
            Box::pin(async move {
                Ok(match self.0.case {
                    "cooldown" => Status::Cooldown,
                    "uncertain" => Status::Unknown,
                    _ => Status::Sent,
                })
            })
        }
        fn control<'a>(&'a self, _: &'a str, args: &'a Value) -> Operation<'a, Value> {
            let case = self.0.case;
            if args["op"] == "list" {
                let y = if case == "different preset" { 42 } else { 50 };
                return Box::pin(async move {
                    Ok(json!({"status":"ok","presets":[{"index":1,"angle":50,"elevation":y}]}))
                });
            }
            if args["op"] == "position" {
                let y = match case {
                    "direct" | "direct incomplete" => 42,
                    "outside" => 30,
                    _ => 50,
                };
                return Box::pin(async move {
                    Ok(json!({"status":"ok","position":{"angle":50,"elevation":y}}))
                });
            }
            if !case.starts_with("direct") {
                assert!(self.0.start.elapsed() >= Duration::from_secs(47));
            }
            assert_eq!(args["op"], "goto");
            assert_eq!(args["execute"], true);
            let index = args["index"].as_u64().unwrap();
            assert_eq!(self.0.preset.swap(index, Ordering::Relaxed), 0);
            Box::pin(async { Ok(json!({"status":"sent"})) })
        }
    }

    fn fixture(case: &'static str) -> (Operations, Arc<Fake>) {
        let peer = Arc::new(Fake {
            case,
            start: Instant::now(),
            frames: AtomicU64::default(),
            calibrations: AtomicU64::default(),
            preset: AtomicU64::default(),
        });
        let ops = Operations::new(
            Arc::new(Session(peer.clone(), tokio::sync::Mutex::new(()))),
            peer.clone(),
            peer.clone(),
            peer.clone(),
            Arc::new(RandomIds),
            None,
        );
        let camera = Camera::new("101".into(), Box::new(Port(peer.clone()))).unwrap();
        (ops.with_camera(Some(camera)), peer)
    }

    async fn exercise(case: &'static str, automatic: bool) -> (&'static str, u64, u64, u64) {
        let (ops, peer) = fixture(case);
        let active = ops.connected().unwrap();
        let graph = "demo".parse().unwrap();
        let check = Check {
            ops: &ops,
            active: &active,
            graph: &graph,
            watch: peer.as_ref(),
            camera: ops.camera.as_ref().unwrap(),
            trusted: HubIdentity([7; 32]),
        };
        let result = check.run(EVENT, automatic).await;
        (
            result,
            peer.calibrations.load(Ordering::Relaxed),
            peer.preset.load(Ordering::Relaxed),
            peer.frames.load(Ordering::Relaxed),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn repeated_polls_do_not_sample_a_consumed_marker_again() {
        let (ops, peer) = fixture("small");
        let task =
            tokio::spawn(Arc::new(ops).run_alignment("demo".parse().unwrap(), peer.clone(), true));
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(7)).await;
            tokio::task::yield_now().await;
        }
        assert_eq!(peer.frames.load(Ordering::Relaxed), 1);
        assert_eq!(peer.calibrations.load(Ordering::Relaxed), 0);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn uncertain_frames_or_a_changing_door_cannot_move_the_camera() {
        for case in [
            "old",
            "early",
            "disabled",
            "blocked",
            "half open",
            "moving",
            "repeated",
            "unstable",
            "open during sampling",
        ] {
            let (_, writes, preset, _) = exercise(case, true).await;
            assert_eq!((writes, preset), (0, 0), "{case}");
        }
        assert_eq!(exercise("small", true).await, ("within tolerance", 0, 0, 1));
        assert_eq!(
            exercise("observe", false).await,
            ("drift observed", 0, 0, 3)
        );
        assert_eq!(exercise("cooldown", true).await, ("cooldown", 1, 0, 3));
    }

    #[tokio::test(start_paused = true)]
    async fn choose_direct_recall_only_if_the_saved_position_is_known() {
        assert_eq!(
            exercise("direct", true).await,
            ("restored with preset", 0, 1, 6)
        );
        assert_eq!(
            exercise("direct incomplete", true).await,
            ("not restored", 0, 1, 6)
        );
        for case in ["outside", "different preset"] {
            assert_eq!(
                exercise(case, true).await,
                ("position or reference mismatch", 0, 0, 3)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_single_calibration_is_followed_by_at_most_one_fresh_preset() {
        for case in ["normal", "uncertain"] {
            assert_eq!(exercise(case, true).await, ("restored", 1, 1, 6));
        }
        assert_eq!(
            exercise("not restored", true).await,
            ("not restored", 1, 1, 6)
        );
        assert_eq!(
            exercise("opened", true).await,
            ("open preset requested", 1, 2, 3)
        );
        for case in ["new home", "turned off", "reconnected", "edited", "missing"] {
            let (_, writes, preset, frames) = exercise(case, true).await;
            assert_eq!((writes, preset, frames), (1, 0, 3), "{case}");
        }
    }
}
