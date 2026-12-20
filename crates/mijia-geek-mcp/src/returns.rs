//! Keep movement local. A visit is evidence of a recent open, never a viewer count.
use crate::{
    account::read,
    quiet::Quiet,
    viewers::{Guard, State, Viewers},
};
use mijia_gateway::{
    camera::Connected,
    cloud::activity::{self, Reader, Sample},
};
use mijia_mcp::tools::{GraphId, Operations};
use mijia_service::ports::{Clock, WallClock};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};

const TICK: Duration = Duration::from_secs(2);
const CLOUD_LIMIT: Duration = Duration::from_secs(4);
const VALID: Duration = Duration::from_secs(8);
const REFRESH: Duration = Duration::from_secs(30);

#[derive(Default, Clone)]
pub struct Report(
    Arc<Mutex<HashMap<String, (Instant, Value)>>>,
    Arc<Mutex<Links>>,
);

type Channel = tokio::sync::Mutex<Connected>;
#[derive(Default)]
struct Links {
    reader: Weak<Reader>,
    sessions: HashMap<String, Weak<Channel>>,
}

impl Report {
    pub fn channel(&self, did: &str) -> Option<Arc<Channel>> {
        self.1.lock().ok()?.sessions.get(did)?.upgrade()
    }
    pub fn reader(&self) -> Option<Arc<Reader>> {
        self.1.lock().ok()?.reader.upgrade()
    }
    fn save(&self, did: &str, track: &Track, reading: Value) {
        if let Ok(mut links) = self.1.lock()
            && let Some(conn) = &track.session
        {
            links.sessions.insert(did.to_owned(), Arc::downgrade(conn));
        }
        if let Ok(mut map) = self.0.lock() {
            map.insert(did.to_owned(), (Instant::now(), reading));
        }
    }
    pub fn status(&self, did: &str) -> Value {
        if let Ok(map) = self.0.lock()
            && let Some((at, v)) = map.get(did)
            && at.elapsed() <= VALID
        {
            return v.clone();
        }
        json!({"status":"unknown","message":"没有新鲜样本，暂停归位。"})
    }
    pub fn ready(&self, did: &str) -> bool {
        let v = self.status(did);
        v["idle"] == true && v["atTarget"] == true && v["targetIndex"] == 1
    }
}

#[derive(Clone)]
pub struct Watch {
    pub viewers: Viewers,
    pub path: PathBuf,
    pub primary: String,
    pub peers: Vec<(String, String)>,
    pub graph: GraphId,
    pub report: Report,
}

// Motor discovery can block for seconds. Sample the three signed feeds
// independently, including while a different camera is reconnecting.
// Keep the most recent hold edge even if a whole visit fell between reads.
#[derive(Default, Clone, Copy)]
struct MeterReading {
    wan: State,
    wifi: State,
    rates: Option<(u64, u64)>,
    local_rate: Option<u64>,
    frozen: bool,
    last_block: Option<Instant>,
    tentative: bool,
}
#[derive(Default)]
struct Meter {
    zoom_relay: bool,
    traffic: Guard,
    relay: crate::relay_guard::RelayGuard,
    local: crate::wifi_guard::WifiGuard,
    reading: MeterReading,
}
impl Meter {
    fn update(
        &mut self,
        snapshot: &crate::viewers::Snapshot,
        did: &str,
        now: Instant,
    ) -> MeterReading {
        let raw = self.traffic.update(snapshot, did, now);
        let wan = if snapshot.relay_enabled() {
            self.relay
                .update(snapshot.pair(did), raw, now, self.zoom_relay)
        } else {
            raw
        };
        let wifi = if snapshot.wifi_enabled(did) {
            self.local.update(snapshot.wifi_sample(did), now)
        } else {
            State::Disabled
        };
        let previous = self.reading;
        let blocked = [previous.wan, previous.wifi, wan, wifi]
            .iter()
            .any(|x| matches!(x, State::Unknown | State::Viewing));
        self.reading = MeterReading {
            wan,
            wifi,
            rates: self.relay.rates,
            tentative: self.relay.tentative,
            local_rate: self.local.rate,
            frozen: self.local.frozen,
            last_block: if blocked {
                Some(now)
            } else {
                previous.last_block
            },
        };
        self.reading
    }
}

struct Meters<'a> {
    feed: &'a Viewers,
    all: Mutex<HashMap<&'a str, Meter>>,
}
impl<'a> Meters<'a> {
    fn new(watch: &'a Watch) -> Self {
        let ids =
            std::iter::once(watch.primary.as_str()).chain(watch.peers.iter().map(|p| p.0.as_str()));
        Self {
            feed: &watch.viewers,
            all: Mutex::new(
                ids.map(|id| {
                    let zoom_relay = watch
                        .peers
                        .iter()
                        .any(|(did, model)| did == id && model == "xiaomi.camera.083ac1");
                    (
                        id,
                        Meter {
                            zoom_relay,
                            ..Meter::default()
                        },
                    )
                })
                .collect(),
            ),
        }
    }
    async fn poll(&self) {
        let mut tick = interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let snapshot = self.feed.read().await;
            if let Ok(mut all) = self.all.lock() {
                let now = Instant::now();
                for (&id, meter) in all.iter_mut() {
                    meter.update(&snapshot, id, now);
                }
            }
        }
    }
    async fn read(&self, id: &str) -> MeterReading {
        // Include a sample received since the last timer tick at dispatch.
        let snapshot = self.feed.read().await;
        self.all
            .lock()
            .ok()
            .and_then(|mut all| {
                all.get_mut(id)
                    .map(|meter| meter.update(&snapshot, id, Instant::now()))
            })
            .unwrap_or_default()
    }
}

#[derive(Default)]
struct Track {
    quiet: Quiet,
    meter: MeterReading,
    wan: State,
    wifi: State,
    session: Option<Arc<Channel>>,
    last_pose: Option<PoseRead>,
    zoom_event: Option<u64>,
    defer_until: Option<Instant>,
    retry: Option<Instant>,
    failures: u32,
    shared_slots: bool,
}

#[derive(Clone, Copy)]
struct PoseRead {
    time: Instant,
    index: u8,
    target: (i32, i32, u8),
    position: (i32, i32),
}
impl Track {
    fn recent(&self, now: Instant, target: (i32, i32, u8), index: u8) -> Option<PoseRead> {
        let last = self.last_pose?;
        let interval = if self.quiet.home() {
            REFRESH
        } else if self.quiet.remaining(now) > 8 {
            Duration::from_secs(8)
        } else {
            TICK
        };
        (last.target == target
            && last.index == index
            && now.checked_duration_since(last.time)? < interval)
            .then_some(last)
    }
    fn blocked(&self) -> bool {
        [self.wan, self.wifi]
            .iter()
            .any(|s| matches!(s, State::Viewing | State::Unknown))
    }
    fn traffic_hold(&mut self, wan: State, wifi: State, now: Instant) -> bool {
        let previously_held = self.blocked();
        self.wan = wan;
        self.wifi = wifi;
        let held = self.blocked();
        // The first clear reading starts a new full interval, even when
        // one viewer left much earlier than the other.
        if held || previously_held {
            self.quiet.visit(now, Duration::ZERO);
        }
        held
    }
    async fn check_traffic(&mut self, meters: &Meters<'_>, did: &str) -> bool {
        let reading = meters.read(did).await;
        self.apply_meter(reading, Instant::now())
    }
    fn apply_meter(&mut self, reading: MeterReading, now: Instant) -> bool {
        // Consume each hold edge once. Reapplying an old edge would
        // advance last_event past the time of every new motor sample.
        if let Some(at) = reading.last_block
            && self.meter.last_block.is_none_or(|old| at > old)
        {
            self.quiet.visit(now, now.saturating_duration_since(at));
        }
        self.meter = reading;
        self.traffic_hold(reading.wan, reading.wifi, now) || reading.tentative
    }
    fn reconnect_delay(&self) -> Duration {
        // A video viewer can take a motor slot while MIoT still responds.
        // Avoid a four-minute tail after that viewer leaves. The caller only
        // probes cameras with valid device properties, never missing devices.
        if self.shared_slots {
            Duration::from_secs(15)
        } else {
            Duration::from_secs(15 << self.failures.min(4))
        }
    }
    async fn position(&mut self, io: &Reader, did: &str) -> Option<(i32, i32)> {
        if self.retry.is_some_and(|t| t > Instant::now()) {
            return None;
        }
        let conn = async {
            if self.session.is_none() {
                self.session = Some(Arc::new(Channel::new(io.position_session(did).await.ok()?)));
            }
            self.session.as_ref()?.lock().await.position().await.ok()
        };
        if let Ok(Some(p)) = timeout(CLOUD_LIMIT, conn).await {
            self.failures = 0;
            return Some(p);
        }
        // A timed-out stream may be mid-frame. Reconnect with bounded backoff.
        self.session = None;
        self.failures = self.failures.saturating_add(1);
        self.retry = Some(Instant::now() + self.reconnect_delay());
        None
    }
}

impl Watch {
    pub async fn run(self, ops: Arc<Operations>) {
        let mut retry = 30;
        loop {
            let Some((generation, _, _)) = ops.return_state().await else {
                sleep(TICK).await;
                continue;
            };
            let file = self.path.clone();
            let raw = tokio::task::spawn_blocking(move || read(&file)).await;
            if let Ok(Ok(raw)) = raw {
                let io = activity::open(&raw, &self.primary, &self.peers).await;
                drop(raw);
                if let Ok(io) = io {
                    retry = 30;
                    let io = Arc::new(io);
                    if let Ok(mut links) = self.report.1.lock() {
                        links.reader = Arc::downgrade(&io);
                    }
                    let meters = Meters::new(&self);
                    tokio::select! {
                        _ = self.observe(&ops, generation, &io, &meters) => {},
                        _ = meters.poll() => {},
                    }
                } else {
                    eprintln!("camera return: authorization unavailable");
                }
            }
            sleep(Duration::from_secs(retry)).await;
            retry = (retry * 2).min(600);
        }
    }

    async fn observe(&self, ops: &Operations, generation: u64, io: &Reader, meters: &Meters<'_>) {
        let mut ids = vec![self.primary.as_str()];
        ids.extend(self.peers.iter().map(|p| p.0.as_str()));
        let mut tracks = vec![];
        for _ in &ids {
            tracks.push(Track {
                shared_slots: self.viewers.relay_enabled(),
                ..Track::default()
            });
        }
        let mut ticks = interval(TICK);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let start = Instant::now();
        let mut props = HashMap::new();
        let mut refreshed = None::<Instant>;
        let mut errors = 0;
        let mut online = false;
        loop {
            ticks.tick().await;
            let Some((lease, stamp, hints)) = ops.return_state().await else {
                return;
            };
            if lease != generation || start.elapsed() >= Duration::from_secs(6 * 3600) {
                return;
            }
            // One batched cloud read. Accelerate when away, and always refresh
            // before dispatch. The high frequency position queries stay on LAN.
            let zoom_event = |did: &str| {
                let offset = self
                    .peers
                    .iter()
                    .find(|p| p.0 == did)
                    .map(|p| if p.1 == "xiaomi.camera.083ac1" { 0 } else { 1 })?;
                hints[offset]
            };
            let refresh = refreshed.is_none_or(|t| t.elapsed() >= REFRESH)
                || ids.iter().zip(&tracks).any(|(id, t)| {
                    needs_refresh(
                        t,
                        zoom_event(id),
                        refreshed.map(|t| t.elapsed()).unwrap_or_default(),
                    )
                });
            if refresh {
                let Ok(Ok(samples)) = timeout(CLOUD_LIMIT, io.properties()).await else {
                    refreshed = None;
                    errors += 1;
                    if errors >= 3 {
                        return;
                    }
                    continue;
                };
                errors = 0;
                props = samples;
                refreshed = Some(Instant::now());
            }
            for (&did, track) in ids.iter().zip(&mut tracks) {
                let pro = did == self.primary;
                let index = if pro && stamp == 0 { 2 } else { 1 };
                let Some(s) = props.get(did) else { continue };
                let Some(&target) = s.targets.get(&index) else {
                    continue;
                };
                let event = zoom_event(did);
                // The primary camera refused phone video with two active video
                // paths plus our idle motor connection. Do not reserve a slot.
                let shared = pro && self.viewers.relay_enabled();
                if shared {
                    track.quiet.share_slot();
                    if let Some(last) = track.recent(Instant::now(), target, index) {
                        track.check_traffic(meters, did).await;
                        self.report.save(
                            did,
                            track,
                            report(track, last.position, target, index, s),
                        );
                        continue;
                    }
                }
                // Do not compete with a viewer for a new connection. A
                // working channel can continue reporting motor coordinates.
                let wait_for_slot = track.session.is_none() && {
                    track.check_traffic(meters, did).await;
                    track.wifi == State::Viewing || track.wan == State::Viewing
                };
                let pos = if wait_for_slot {
                    None
                } else {
                    track.position(io, did).await
                };
                let Some(pos) = pos else {
                    track.last_pose = None;
                    track.check_traffic(meters, did).await;
                    track.quiet.visit(Instant::now(), Duration::ZERO);
                    let mut missing = traffic_report(track);
                    missing["status"] = json!("unknown");
                    missing["returnHeld"] = json!(true);
                    missing["message"] = json!("暂时无法读取云台位置，暂停归位。");
                    self.report.save(did, track, missing);
                    continue;
                };
                if shared {
                    track.session = None;
                }
                let now = Instant::now();
                track.last_pose = Some(PoseRead {
                    time: now,
                    index,
                    target,
                    position: pos,
                });
                track.quiet.observe(now, pos, s.zoom, target, index);
                if event.is_some() && track.zoom_event != event {
                    // Even a quick zoom and reversal between two reads reprimes the timer.
                    track.quiet.visit(now, Duration::ZERO);
                    track.zoom_event = event;
                }
                let held = track.check_traffic(meters, did).await;
                self.report
                    .save(did, track, report(track, pos, target, index, s));
                // Use a clock reading after the asynchronous traffic check.
                let now = Instant::now();
                if held
                    || !refresh
                    || !track.quiet.due(now)
                    || track.defer_until.is_some_and(|t| now < t)
                {
                    continue;
                }
                // If a graph is disabled or cloud history is unavailable,
                // throttle read-only preflight. Never retry a dispatched signal.
                track.defer_until = Some(now + REFRESH);
                // A fresh open by any shared user extends the wait. A failed
                // history lookup, stale position or moved lens prevents a write.
                let wall = WallClock.millis();
                let Ok(Ok(last)) = timeout(CLOUD_LIMIT, io.last_visit(did, wall)).await else {
                    continue;
                };
                if let Some(t) = last {
                    track.quiet.visit(
                        Instant::now(),
                        Duration::from_millis(wall.saturating_sub(t)),
                    );
                }
                track.defer_until = None;
                if !track.quiet.due(Instant::now()) {
                    self.report
                        .save(did, track, report(track, pos, target, index, s));
                    continue;
                }
                let Some(final_pos) = track.position(io, did).await else {
                    continue;
                };
                if shared {
                    track.session = None;
                }
                if final_pos != pos {
                    track.last_pose = None;
                    track
                        .quiet
                        .observe(Instant::now(), final_pos, s.zoom, target, index);
                    continue;
                }
                if !track.quiet.due(Instant::now()) || refreshed.is_none_or(|t| t.elapsed() > VALID)
                {
                    continue;
                }
                track.defer_until = Some(now + REFRESH);
                // A visit can start while the cloud request is in flight.
                if track.check_traffic(meters, did).await || !track.quiet.due(Instant::now()) {
                    self.report
                        .save(did, track, report(track, pos, target, index, s));
                    continue;
                }
                let Some(expected) = (if pro { Some(stamp) } else { event }) else {
                    continue;
                };
                let Some(ok) = ops
                    .return_signal(&self.graph, generation, did, expected)
                    .await
                else {
                    continue;
                };
                track.quiet.sent();
                eprintln!(
                    "camera return: {}",
                    if ok {
                        "signal confirmed"
                    } else {
                        "signal unconfirmed"
                    }
                );
            }
            if !online && tracks.iter().all(|t| t.last_pose.is_some()) {
                online = true;
                eprintln!("camera return: observing {} cameras", ids.len());
            }
        }
    }
}

fn needs_refresh(track: &Track, hint: Option<u64>, age: Duration) -> bool {
    if hint.is_some() && hint != track.zoom_event {
        return true;
    }
    let now = Instant::now();
    let about_to_return = track.quiet.due(now + Duration::from_secs(3));
    !track.quiet.home()
        && track.last_pose.is_some()
        && track.defer_until.is_none_or(|t| now >= t)
        && (about_to_return || age >= Duration::from_secs(10))
}

fn traffic_report(track: &Track) -> Value {
    let name = |s| match s {
        State::Disabled => "disabled",
        State::Quiet => "quiet",
        State::Unknown => "unknown",
        State::Viewing => "likelyViewing",
    };
    let viewing = track.wan == State::Viewing || track.wifi == State::Viewing;
    json!({
        "wanState":name(track.wan),
        "wanBytesPerSecond":track.meter.rates.map(|v|v.0),
        "relayBytesPerSecond":track.meter.rates.map(|v|v.1),
        "wifiState":name(track.wifi),
        "wifiBytesPerSecond":track.meter.local_rate,
        "wifiCounterFrozen":track.meter.frozen,
        "returnHeld":track.blocked()||track.meter.tentative,
        "wanPending":track.meter.tentative,
        "viewerState":if viewing{"likelyViewing"}else{"unknown"},
        "quietSeconds":90,
        "remainingSeconds":track.quiet.remaining(Instant::now())
    })
}

fn report(track: &Track, pos: (i32, i32), target: (i32, i32, u8), index: u8, s: &Sample) -> Value {
    let mut value = traffic_report(track);
    let pose = json!({
        "status":"ok","positionAgeSeconds":track.last_pose.map(|l|l.time.elapsed().as_secs()),
        "position":{"angle":pos.0,"elevation":pos.1},
        "targetIndex":index,"activeIndex":s.active,"target":{"angle":target.0,"elevation":target.1},
        "zoomTenths":s.zoom,"targetZoomTenths":s.zoom.map(|_|target.2),
        "atTarget":track.quiet.home(),"idle":!track.blocked()&&!track.meter.tentative&&track.quiet.idle(Instant::now())
    });
    if let (Value::Object(v), Value::Object(p)) = (&mut value, pose) {
        v.extend(p);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wan_release_needs_ninety_seconds_and_does_not_rearm_a_sent_pose() {
        let mut t = Track::default();
        let start = Instant::now();
        for i in 0..=440 {
            let now = start + Duration::from_secs(i);
            t.quiet.observe(now, (41, 30), Some(10), (50, 50, 10), 1);
            let state = match i {
                0..=101 | 180..=210 => State::Viewing,
                225 => State::Unknown,
                _ => State::Quiet,
            };
            assert_eq!(
                t.traffic_hold(state, State::Disabled, now),
                state != State::Quiet
            );
            assert_eq!(t.quiet.due(now), i == 316);
            if i == 316 {
                t.quiet.sent();
            }
        }
    }
    #[test]
    fn overlapping_viewers_and_a_last_second_rejoin_restart_the_full_delay() {
        use State::{Quiet, Unknown, Viewing};
        let mut t = Track::default();
        let start = Instant::now();
        for i in 0..=420 {
            let now = start + Duration::from_secs(i);
            t.quiet.observe(now, (11, 12), Some(10), (42, 50, 10), 1);
            let wan = if (42..=150).contains(&i) {
                Viewing
            } else {
                Quiet
            };
            let wifi = match i {
                0..=60 | 110..=210 | 300..=317 => Viewing,
                318..=329 => Unknown,
                _ => Quiet,
            };
            let held = t.traffic_hold(wan, wifi, now);
            assert_eq!(held, i <= 210 || (300..=329).contains(&i));
            assert_eq!(t.quiet.due(now), i == 420);
            if i == 211 || i == 330 {
                assert_eq!(t.quiet.remaining(now), 90)
            }
            if i == 299 {
                assert_eq!(t.quiet.remaining(now), 2)
            }
        }
    }
    #[test]
    fn repeated_meter_edge_after_fresh_motor_read_does_not_starve_dispatch() {
        let mut track = Track::default();
        let t = Instant::now();
        let edge = t + Duration::from_millis(1);
        let reading = MeterReading {
            wan: State::Quiet,
            wifi: State::Quiet,
            last_block: Some(edge),
            ..MeterReading::default()
        };
        for n in 0..=91 {
            let sampled = t + Duration::from_secs(n);
            track
                .quiet
                .observe(sampled, (11, 12), Some(10), (42, 50, 10), 1);
            let checked = sampled + Duration::from_millis(1);
            assert!(!track.apply_meter(reading, checked));
            assert_eq!(track.quiet.due(checked), n >= 90);
            assert_eq!(track.quiet.due(sampled), n >= 91);
        }
        assert!(track.apply_meter(
            MeterReading {
                tentative: true,
                ..reading
            },
            t + Duration::from_secs(92)
        ));
        assert!(!track.apply_meter(reading, t + Duration::from_secs(93)));
        assert!(track.quiet.due(t + Duration::from_secs(93)));
    }
    #[test]
    fn complete_visit_during_motor_wait_restarts_eligibility() {
        let start = Instant::now();
        let mut track = Track::default();
        for i in (0..=180).step_by(10) {
            let now = start + Duration::from_secs(i);
            track
                .quiet
                .observe(now, (11, 12), Some(10), (42, 50, 10), 1);
            let edge = (i >= 90).then_some(start + Duration::from_secs(88));
            track.apply_meter(
                MeterReading {
                    wan: State::Quiet,
                    wifi: State::Quiet,
                    last_block: edge,
                    ..MeterReading::default()
                },
                now,
            );
            assert_eq!(track.quiet.due(now), i >= 178);
        }
    }
    #[test]
    fn viewer_contention_does_not_build_a_four_minute_delay() {
        let mut t = Track {
            shared_slots: true,
            failures: 10,
            ..Track::default()
        };
        assert_eq!(t.reconnect_delay(), Duration::from_secs(15));
        t.shared_slots = false;
        assert_eq!(t.reconnect_delay(), Duration::from_secs(240));
    }
    #[test]
    fn a_changed_target_or_elapsed_interval_forces_a_fresh_read() {
        let mut track = Track::default();
        let now = Instant::now();
        let target = (25, 46, 10);
        track.quiet.share_slot();
        track.quiet.observe(now, (25, 46), None, target, 1);
        track.last_pose = Some(PoseRead {
            time: now,
            index: 1,
            target,
            position: (25, 46),
        });
        assert!(
            track
                .recent(now + Duration::from_secs(29), target, 1)
                .is_some()
        );
        assert!(
            track
                .recent(now + Duration::from_secs(30), target, 1)
                .is_none()
        );
        assert!(track.recent(now, (20, 46, 10), 1).is_none());
        assert!(track.recent(now, target, 2).is_none());
        track.quiet.observe(now, (35, 46), None, target, 1);
        assert!(
            track
                .recent(now + Duration::from_secs(8), target, 1)
                .is_none()
        );
    }
    #[test]
    fn zoom_notifications_wake_only_the_affected_sampler() {
        let t = Track {
            zoom_event: Some(123),
            ..Track::default()
        };
        assert!(!needs_refresh(&t, Some(123), Duration::ZERO));
        assert!(needs_refresh(&t, Some(124), Duration::ZERO));
        assert!(!needs_refresh(&t, None, Duration::ZERO));
    }
    #[test]
    fn scheduled_sweep_needs_fresh_closed_idle_sample() {
        let r = Report::default();
        assert!(!r.ready("101"));
        for (age, index, home, idle, expected) in [
            (0, 1, true, true, true),
            (9, 1, true, true, false),
            (0, 2, true, true, false),
            (0, 1, false, true, false),
            (0, 1, true, false, false),
        ] {
            r.0.lock().unwrap().insert(
                "101".into(),
                (
                    Instant::now() - Duration::from_secs(age),
                    json!({"idle":idle,"atTarget":home,"targetIndex":index}),
                ),
            );
            assert_eq!(r.ready("101"), expected);
            assert!(!r.ready("102"));
        }
    }
}
