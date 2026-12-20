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
// Longer than both the 24 s WAN and 23 s Wi-Fi windows. A single
// lingering burst or repeated reads of one sample cannot qualify.
const FULL_VIEW: Duration = Duration::from_secs(30);

#[derive(Default, Clone)]
pub struct Report(Arc<Mutex<HashMap<String, CachedReport>>>, Arc<Mutex<Links>>);

struct CachedReport {
    saved_at: Instant,
    pose_at: Option<Instant>,
    reading: Value,
}

impl CachedReport {
    fn at(&self, now: Instant) -> Option<Value> {
        if now.checked_duration_since(self.saved_at)? > VALID {
            return None;
        }
        // A fresh traffic report may reuse an older motor sample. Neither
        // refreshing the report nor reading it again renews that sample.
        let mut value = self.reading.clone();
        if let Some(at) = self.pose_at {
            value["positionAgeSeconds"] = json!(now.checked_duration_since(at)?.as_secs());
        }
        Some(value)
    }
}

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
            map.insert(
                did.to_owned(),
                CachedReport {
                    saved_at: Instant::now(),
                    pose_at: track.last_pose.map(|p| p.time),
                    reading,
                },
            );
        }
    }
    pub fn status(&self, did: &str) -> Value {
        if let Ok(map) = self.0.lock()
            && let Some(value) = map.get(did).and_then(|entry| entry.at(Instant::now()))
        {
            return value;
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
    last_viewing: Option<Instant>,
    last_unknown: Option<Instant>,
    polled: Option<Instant>,
    viewing_since: Option<Instant>,
    tentative: bool,
    burst_pending: bool,
    isolated: Option<crate::relay_guard::Isolated>,
}

impl MeterReading {
    fn viewing(&self) -> bool {
        self.wan == State::Viewing || self.wifi == State::Viewing
    }
    fn unknown(&self) -> bool {
        self.wan == State::Unknown || self.wifi == State::Unknown || self.frozen
    }
    fn update_edges(
        &mut self,
        previous: Self,
        now: Instant,
        wan_end: Option<Instant>,
        wifi_end: Option<Instant>,
    ) {
        self.last_block = previous
            .last_block
            .max(edge(previous.wan, self.wan, wan_end, now))
            .max(edge(previous.wifi, self.wifi, wifi_end, now));
        // Remember interruptions even between two motor polls. A pending
        // WAN burst cannot by itself qualify a gap for recovery.
        self.last_unknown = if self.unknown() {
            Some(now)
        } else {
            previous.last_unknown
        };
        self.last_viewing = if self.unknown() || self.tentative {
            None
        } else if self.viewing() {
            Some(now)
        } else {
            previous.last_viewing
        };
        // A new uninterrupted viewing interval can supersede uncertainty
        // from startup or a previous outage. Do not join two short views.
        let continuous = previous.polled.is_some_and(|at| {
            now.checked_duration_since(at)
                .is_some_and(|age| age <= VALID)
        });
        self.polled = Some(now);
        self.viewing_since = if self.unknown()
            || self.tentative
            || self.wan == State::Disabled
            || self.wifi == State::Disabled
        {
            None
        } else if self.viewing() {
            if continuous && previous.viewing() {
                previous.viewing_since.or(Some(now))
            } else {
                Some(now)
            }
        } else if continuous {
            previous.viewing_since
        } else {
            None
        };
    }
    fn sustained_exit(&self, target_since: Instant) -> Option<Instant> {
        if self.wan != State::Quiet || self.wifi != State::Quiet || self.tentative || self.frozen {
            return None;
        }
        // Exclude the quiet tail itself from the required viewing window.
        let start = self.viewing_since?.max(target_since);
        let end = self.last_block?;
        (end.min(self.last_viewing?).checked_duration_since(start)? >= FULL_VIEW).then_some(end)
    }
    fn released_after(&self, before: Instant) -> Option<Instant> {
        if self.viewing()
            || self.unknown()
            || self.tentative
            || self.last_unknown.is_some_and(|at| at >= before)
            || self.last_viewing? <= before
        {
            return None;
        }
        // Having observed a real viewer since the last good pose and no
        // unknown feed, both holds must now have cleared. last_block is the
        // later of the two release edges, including their verified tails.
        self.last_block.filter(|at| *at > before)
    }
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
        self.reading = MeterReading {
            wan,
            wifi,
            rates: self.relay.rates,
            tentative: self.relay.tentative,
            burst_pending: self.relay.burst_pending(),
            isolated: self.relay.isolated,
            local_rate: self.local.rate,
            frozen: self.local.frozen,
            ..MeterReading::default()
        };
        self.reading.update_edges(
            previous,
            now,
            self.relay.end.confirmed(now, 24),
            self.local.end.confirmed(now, 18),
        );
        self.reading
    }
}

// The two sources can finish in either order. Never credit an unknown
// interval or override a later visit, motion, zoom or target change.
fn edge(before: State, after: State, ended: Option<Instant>, now: Instant) -> Option<Instant> {
    match (before, after) {
        (State::Viewing, State::Quiet) => Some(ended.unwrap_or(now).min(now)),
        (_, State::Unknown) | (State::Unknown, _) | (State::Quiet, State::Viewing) => Some(now),
        _ => None,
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
    session: Option<Arc<Channel>>,
    last_pose: Option<PoseRead>,
    before_gap: Option<PoseRead>,
    baseline: Baseline,
    marker: Option<u64>,
    defer_until: Option<Instant>,
    check_failure: Option<&'static str>,
    skipped_checks: u32,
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

// Bind even a cold start to an actual preset and marker. Once invalidated,
// this evidence cannot be reconstructed until a fresh motor read.
#[derive(Clone, Copy, Default)]
enum Baseline {
    #[default]
    New,
    Stable {
        since: Instant,
        index: u8,
        target: (i32, i32, u8),
    },
    Invalid,
}
impl Track {
    fn context(
        &mut self,
        now: Instant,
        primary: bool,
        marker: Option<u64>,
        index: u8,
        target: Option<(i32, i32, u8)>,
    ) {
        // Consume a zoom notification on first sight, even when a viewer
        // occupies the slot. Re-reading it after reconnect must not redate it.
        let changed = self.marker != marker;
        match self.baseline {
            Baseline::New => {
                if let (Some(_), Some(target)) = (marker, target) {
                    self.baseline = Baseline::Stable {
                        since: now,
                        index,
                        target,
                    };
                }
            }
            Baseline::Stable {
                index: old,
                target: preset,
                ..
            } if changed || old != index || Some(preset) != target => {
                self.baseline = Baseline::Invalid;
            }
            _ => {}
        }
        let invalid = marker.is_none()
            || target.is_none()
            || (changed && (primary || self.marker.is_none()))
            || self
                .last_pose
                .or(self.before_gap)
                .is_some_and(|old| old.index != index || Some(old.target) != target);
        if invalid {
            // Door changes and edits to a preset invalidate the old context
            // even if the original target comes back before the next read.
            self.last_pose = None;
            self.before_gap = None;
        }
        if invalid || changed {
            self.quiet.visit(now, Duration::ZERO);
        }
        self.marker = marker;
    }

    fn missing_pose(&mut self) {
        if let Some(last) = self.last_pose.take() {
            self.before_gap = self.shared_slots.then_some(last);
        }
        self.quiet.hold(true);
    }

    fn observe_pose(&mut self, pose: PoseRead, zoom: Option<u8>) {
        let PoseRead {
            time,
            position,
            target,
            index,
        } = pose;
        if self.last_pose.is_none() {
            let exit = self
                .before_gap
                .take()
                .and_then(|p| self.meter.released_after(p.time))
                .or_else(|| match self.baseline {
                    Baseline::Stable {
                        since,
                        index: old,
                        target: preset,
                    } if self.shared_slots
                        && self.marker.is_some()
                        && old == index
                        && preset == target =>
                    {
                        self.meter.sustained_exit(since)
                    }
                    _ => None,
                });
            self.quiet
                .recover(time, position, zoom, target, index, exit);
        } else {
            self.quiet.observe(time, position, zoom, target, index);
        }
        self.last_pose = Some(pose);
        self.baseline = if self.marker.is_some() {
            Baseline::Stable {
                since: time,
                index,
                target,
            }
        } else {
            Baseline::Invalid
        };
    }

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
        self.meter.viewing() || self.meter.unknown()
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
        self.quiet.hold(self.blocked());
        self.blocked() || reading.tentative
    }
    fn clear_check(&mut self) {
        self.check_failure = None;
        self.skipped_checks = 0;
        self.defer_until = None;
    }
    fn defer_check(&mut self, reason: &'static str, now: Instant) {
        // A zero-value rearm was attempted but not confirmed. Latch this
        // pose like an uncertain positive write, never replay either.
        if reason == "rearmUnconfirmed" {
            self.quiet.sent();
        }
        let delay = match reason {
            "graphInactive" | "untrusted" | "cameraUnbound" | "invalidSignal"
            | "rearmUnconfirmed" => REFRESH,
            _ => Duration::from_secs((1 << self.skipped_checks.min(5)).min(30)),
        };
        if self.check_failure != Some(reason) || self.skipped_checks < 5 {
            eprintln!(
                "camera return: check deferred ({reason}, {}s)",
                delay.as_secs()
            );
        }
        self.check_failure = Some(reason);
        self.skipped_checks = self.skipped_checks.saturating_add(1);
        self.defer_until = Some(now + delay);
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
                let event = if pro { Some(stamp) } else { zoom_event(did) };
                let sample = props.get(did);
                let target = sample.and_then(|s| s.targets.get(&index)).copied();
                track.context(Instant::now(), pro, event, index, target);
                let (Some(s), Some(target)) = (sample, target) else {
                    continue;
                };
                // The primary camera refused phone video with two active video
                // paths plus our idle motor connection. Do not reserve a slot.
                let shared = pro && self.viewers.relay_enabled();
                if shared {
                    track.quiet.share_slot();
                    if let Some(last) = track.recent(Instant::now(), target, index) {
                        track.check_traffic(meters, did).await;
                        // Even a short visit can move a lens between two
                        // cached home reads. Yield until the viewer leaves.
                        if !track.meter.viewing() {
                            self.report.save(
                                did,
                                track,
                                report(track, last.position, target, index, s),
                            );
                            continue;
                        }
                    }
                }
                // Do not compete with a viewer for a new connection. A
                // working channel can continue reporting motor coordinates.
                let wait_for_slot = track.session.is_none() && {
                    track.check_traffic(meters, did).await;
                    track.meter.viewing()
                };
                let pos = if wait_for_slot {
                    None
                } else {
                    track.position(io, did).await
                };
                let Some(pos) = pos else {
                    track.check_traffic(meters, did).await;
                    track.missing_pose();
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
                let held = track.check_traffic(meters, did).await;
                track.observe_pose(
                    PoseRead {
                        time: Instant::now(),
                        index,
                        target,
                        position: pos,
                    },
                    s.zoom,
                );
                if track.skipped_checks != 0
                    && (track.quiet.home() || track.quiet.remaining(Instant::now()) > 0)
                {
                    track.clear_check();
                }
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
                // A fresh open by any shared user extends the wait. A failed
                // history lookup, stale position or moved lens prevents a write.
                let wall = WallClock.millis();
                let last = match timeout(CLOUD_LIMIT, io.last_visit(did, wall)).await {
                    Ok(Ok(last)) => last,
                    other => {
                        track.defer_check(
                            if other.is_err() {
                                "historyTimeout"
                            } else {
                                "historyUnavailable"
                            },
                            Instant::now(),
                        );
                        continue;
                    }
                };
                if let Some(t) = last {
                    let now = Instant::now();
                    let age = Duration::from_millis(wall.saturating_sub(t));
                    let age = track
                        .meter
                        .isolated
                        .map_or(age, |pulse| pulse.visit_age(now, age));
                    track.quiet.visit(now, age);
                }
                if !track.quiet.due(Instant::now()) {
                    track.clear_check();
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
                // A visit can start while the cloud request is in flight.
                if track.check_traffic(meters, did).await || !track.quiet.due(Instant::now()) {
                    self.report
                        .save(did, track, report(track, pos, target, index, s));
                    continue;
                }
                let Some(expected) = event else {
                    track.defer_check("markerMissing", Instant::now());
                    continue;
                };
                let ok = match ops
                    .try_return_signal(&self.graph, generation, did, expected)
                    .await
                {
                    Ok(ok) => ok,
                    Err(reason) => {
                        track.defer_check(reason, Instant::now());
                        continue;
                    }
                };
                track.clear_check();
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
    if hint.is_some() && hint != track.marker {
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
    let viewing = track.meter.viewing();
    json!({
        "wanState":name(track.meter.wan),
        "wanBytesPerSecond":track.meter.rates.map(|v|v.0),
        "relayBytesPerSecond":track.meter.rates.map(|v|v.1),
        "wifiState":name(track.meter.wifi),
        "wifiBytesPerSecond":track.meter.local_rate,
        "wifiCounterFrozen":track.meter.frozen,
        "returnHeld":track.blocked()||track.meter.tentative,
        "wanPending":track.meter.tentative,
        "wanBurstPending":track.meter.burst_pending,
        "isolatedUploadAgeSeconds":track.meter.isolated.map(|e| e.end.elapsed().as_secs()).filter(|&s|s<=300),
        "viewerState":if viewing{"likelyViewing"}else{"unknown"},
        "returnCheckFailure":track.check_failure,
        "returnRetryMs":track.defer_until.map(|t|t.saturating_duration_since(Instant::now()).as_millis() as u64),
        "quietSeconds":90,
        "remainingSeconds":track.quiet.remaining(Instant::now())
    })
}

fn report(track: &Track, pos: (i32, i32), target: (i32, i32, u8), index: u8, s: &Sample) -> Value {
    let mut value = traffic_report(track);
    let pose = json!({
        "status":"ok",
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
    fn observe_states(track: &mut Track, wan: State, wifi: State, now: Instant) -> bool {
        let mut reading = MeterReading {
            wan,
            wifi,
            ..MeterReading::default()
        };
        reading.update_edges(track.meter, now, None, None);
        track.apply_meter(reading, now)
    }

    fn pose(time: Instant, angle: i32) -> PoseRead {
        PoseRead {
            time,
            target: (40, 50, 10),
            position: (angle, 50),
            index: 1,
        }
    }

    fn occupied(start: Instant, primary: bool) -> Track {
        let mut track = Track {
            shared_slots: true,
            ..Track::default()
        };
        let home = pose(start, 40);
        track.context(start, primary, Some(1), 1, Some(home.target));
        observe_states(&mut track, State::Quiet, State::Quiet, start);
        track.observe_pose(home, (!primary).then_some(10));
        observe_states(&mut track, State::Viewing, State::Viewing, start + TICK);
        track.missing_pose();
        track
    }

    #[test]
    fn shared_slot_uses_last_exit_in_either_order_once() {
        use State::{Quiet, Viewing};
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        for (primary, delay) in [(true, 22), (false, 70)] {
            let mut track = occupied(start, primary);
            let zoom = (!primary).then_some(13);
            let (wan, wifi) = if primary {
                (Quiet, Viewing)
            } else {
                (Viewing, Quiet)
            };
            for i in 20..=135 {
                assert!(observe_states(&mut track, wan, wifi, at(i)));
                track.missing_pose();
                assert_eq!(track.quiet.remaining(at(i)), 90);
            }
            // Only at second 136 does the long window confirm that the last
            // stream ended at second 120. The first viewer left at second 20.
            let mut reading = MeterReading {
                wan: Quiet,
                wifi: Quiet,
                ..MeterReading::default()
            };
            reading.update_edges(track.meter, at(136), Some(at(120)), Some(at(120)));
            assert!(!track.apply_meter(reading, at(136)));
            track.missing_pose();
            for i in (120 + delay..=210).step_by(2) {
                let now = at(i);
                assert!(!observe_states(&mut track, Quiet, Quiet, now));
                track.observe_pose(pose(now, 45), zoom);
                assert_eq!(track.quiet.remaining(now), 210 - i);
                assert_eq!(track.quiet.due(now), i == 210);
            }
            // A later failure must never spend the same exit twice.
            track.missing_pose();
            track.observe_pose(pose(at(212), 45), zoom);
            assert_eq!(track.quiet.remaining(at(212)), 90);
        }
    }

    #[test]
    fn uninterrupted_view_replaces_startup_uncertainty_even_without_a_first_pose() {
        use State::{Quiet, Unknown, Viewing};
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        for (initial, recovery, due) in [(true, 187, 247), (false, 187, 247), (false, 237, 257)] {
            let mut track = Track {
                shared_slots: true,
                ..Track::default()
            };
            for i in 0..=due {
                let now = at(i);
                let home = pose(now, 40);
                track.context(now, true, Some(1), 1, Some(home.target));
                let (wan, wifi) = match i {
                    0..=24 => (Unknown, Unknown),
                    25..=119 => (Viewing, Viewing),
                    120..=178 => (Viewing, Quiet),
                    _ => (Quiet, Quiet),
                };
                let mut reading = MeterReading {
                    wan,
                    wifi,
                    ..MeterReading::default()
                };
                // The last viewer leaves at 157. The rolling window clears
                // at 179 and the motor may take longer to become available.
                reading.update_edges(track.meter, now, Some(at(157)), Some(at(104)));
                track.apply_meter(reading, now);
                if initial && (8..14).contains(&i) {
                    track.observe_pose(home, None);
                } else if i < recovery {
                    track.missing_pose();
                } else {
                    track.observe_pose(pose(now, 45), None);
                    assert_eq!(track.quiet.remaining(now), due - i);
                }
                assert_eq!(track.quiet.due(now), i == due);
            }
        }
    }

    #[test]
    fn startup_needs_one_whole_view_and_a_stable_target() {
        use State::{Disabled, Quiet, Unknown, Viewing};
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        for reason in [
            "quiet",
            "short",
            "split",
            "tail",
            "meter",
            "gap",
            "disabled",
            "pending",
            "door",
            "marker",
            "preset",
            "missing",
            "lateTarget",
        ] {
            let mut track = Track {
                shared_slots: true,
                ..Track::default()
            };
            for i in 0..=90 {
                if reason == "gap" && (47..=57).contains(&i) {
                    continue;
                }
                let now = at(i);
                let target = Some(pose(now, 40).target);
                let (marker, index, target) = match reason {
                    "door" if i == 15 => (Some(0), 2, target),
                    "marker" if i == 15 => (Some(2), 1, target),
                    "preset" if i == 15 => (Some(1), 1, Some((41, 50, 10))),
                    "missing" if i == 15 => (None, 1, target),
                    "lateTarget" if i < 55 => (None, 1, None),
                    _ => (Some(1), 1, target),
                };
                track.context(now, reason == "door", marker, index, target);
                let wan = match reason {
                    "quiet" => Quiet,
                    "short" if i < 65 => Quiet,
                    "split" if i < 22 || (43..50).contains(&i) => Quiet,
                    "tail" if i < 30 => Quiet,
                    _ if i < 70 => Viewing,
                    _ => Quiet,
                };
                let wifi = match reason {
                    "meter" if i == 55 => Unknown,
                    "disabled" => Disabled,
                    _ => Quiet,
                };
                let mut reading = MeterReading {
                    wan,
                    wifi,
                    tentative: reason == "pending" && i == 55,
                    ..MeterReading::default()
                };
                let end = (reason == "tail").then_some(at(48));
                reading.update_edges(track.meter, now, end, None);
                track.apply_meter(reading, now);
                if i < 90 {
                    track.missing_pose();
                } else {
                    track.observe_pose(pose(now, 45), Some(10));
                    assert_eq!(track.quiet.remaining(now), 90, "{reason}");
                }
            }
        }
    }

    #[test]
    fn marker_seen_during_an_outage_only_restarts_once() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut track = occupied(start, false);
        let target = Some(pose(start, 40).target);
        observe_states(&mut track, State::Quiet, State::Quiet, at(30));
        for i in 40..=70 {
            track.context(at(i), false, Some(2), 1, target);
            track.missing_pose();
        }
        for i in 71..=130 {
            track.context(at(i), false, Some(2), 1, target);
            observe_states(&mut track, State::Quiet, State::Quiet, at(i));
            track.observe_pose(pose(at(i), 40), Some(13));
            assert_eq!(track.quiet.remaining(at(i)), 130 - i);
            assert_eq!(track.quiet.due(at(i)), i == 130);
        }
        track.context(at(131), false, Some(3), 1, target);
        assert_eq!(track.quiet.remaining(at(131)), 90);
    }

    #[test]
    fn recovery_requires_continuous_meter_and_unchanged_context() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let target = Some(pose(start, 40).target);
        for failure in ["meter", "door", "preset", "marker", "cold", "noView"] {
            let mut track = occupied(start, true);
            match failure {
                "meter" => {
                    // An interruption between position polls is still visible.
                    let mut missing = MeterReading {
                        wan: State::Unknown,
                        wifi: State::Viewing,
                        ..MeterReading::default()
                    };
                    missing.update_edges(track.meter, at(5), None, None);
                    track.meter = missing;
                    observe_states(&mut track, State::Viewing, State::Viewing, at(6));
                }
                "door" => track.context(at(5), true, Some(0), 2, target),
                "preset" => track.context(at(5), true, Some(1), 1, Some((51, 50, 10))),
                "marker" => track.context(at(5), true, None, 1, target),
                "cold" => {
                    track = Track {
                        meter: track.meter,
                        shared_slots: true,
                        ..Track::default()
                    }
                }
                "noView" => {
                    track.meter = MeterReading {
                        wan: State::Quiet,
                        wifi: State::Quiet,
                        ..MeterReading::default()
                    }
                }
                _ => unreachable!(),
            }
            track.context(at(8), true, Some(1), 1, target);
            observe_states(&mut track, State::Quiet, State::Quiet, at(10));
            track.observe_pose(pose(at(30), 45), None);
            assert_eq!(track.quiet.remaining(at(30)), 90, "{failure}");
        }
    }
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
                observe_states(&mut t, state, State::Disabled, now),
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
            let held = observe_states(&mut t, wan, wifi, now);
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
    fn release_keeps_latest_evidence_without_weakening_the_long_hold() {
        for (moved, expected) in [(false, 190), (true, 201)] {
            let t = Instant::now();
            let mut track = Track::default();
            for i in 0..=205 {
                let now = t + Duration::from_secs(i);
                let pos = if moved && i >= 111 {
                    (15, 15)
                } else {
                    (16, 16)
                };
                track.quiet.observe(now, pos, None, (20, 20, 10), 1);
                let wan = if i < 112 {
                    State::Viewing
                } else {
                    State::Quiet
                };
                let wifi = if i < 118 {
                    State::Viewing
                } else {
                    State::Quiet
                };
                let old = track.meter;
                let last_block = old
                    .last_block
                    .max(edge(old.wan, wan, Some(t + Duration::from_secs(98)), now))
                    .max(edge(
                        old.wifi,
                        wifi,
                        Some(t + Duration::from_secs(100)),
                        now,
                    ));
                track.apply_meter(
                    MeterReading {
                        wan,
                        wifi,
                        last_block,
                        ..MeterReading::default()
                    },
                    now,
                );
                assert_eq!(track.quiet.due(now), i >= expected);
                if i < 118 {
                    assert_eq!(track.quiet.remaining(now), 90)
                }
            }
        }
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
    fn a_busy_preflight_does_not_impose_a_thirty_second_delay() {
        let mut track = Track::default();
        let now = Instant::now();
        for secs in [1, 2, 4, 8, 16, 30, 30] {
            track.defer_check("writerBusy", now);
            assert_eq!(track.defer_until, Some(now + Duration::from_secs(secs)));
        }
        track.clear_check();
        track.defer_check("historyTimeout", now);
        assert!(track.defer_until.unwrap() <= now + TICK);
        track.clear_check();
        track.defer_check("graphInactive", now);
        assert_eq!(track.defer_until, Some(now + REFRESH));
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
            marker: Some(123),
            ..Track::default()
        };
        assert!(!needs_refresh(&t, Some(123), Duration::ZERO));
        assert!(needs_refresh(&t, Some(124), Duration::ZERO));
        assert!(!needs_refresh(&t, None, Duration::ZERO));
    }
    #[test]
    fn cached_pose_ages_between_reads_and_across_traffic_refreshes() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut entry = CachedReport {
            saved_at: start,
            pose_at: Some(start),
            reading: json!({"status":"ok"}),
        };
        for age in [0, 5, 6, 8] {
            assert_eq!(entry.at(at(age)).unwrap()["positionAgeSeconds"], age);
        }
        assert!(entry.at(start + VALID + Duration::from_nanos(1)).is_none());
        entry.saved_at = at(9);
        assert_eq!(entry.at(at(10)).unwrap()["positionAgeSeconds"], 10);
        entry.pose_at = Some(at(9));
        assert_eq!(entry.at(at(10)).unwrap()["positionAgeSeconds"], 1);
    }

    #[test]
    fn missing_motor_report_does_not_inherit_an_old_pose() {
        let r = Report::default();
        let mut track = Track {
            last_pose: Some(pose(Instant::now(), 40)),
            ..Track::default()
        };
        r.save("101", &track, json!({"status":"ok"}));
        assert!(r.status("101")["positionAgeSeconds"].is_u64());
        track.missing_pose();
        r.save("101", &track, json!({"status":"unknown","returnHeld":true}));
        let missing = r.status("101");
        assert_eq!(missing["returnHeld"], true);
        assert!(missing.get("positionAgeSeconds").is_none());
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
                CachedReport {
                    saved_at: Instant::now() - Duration::from_secs(age),
                    pose_at: None,
                    reading: json!({"idle":idle,"atTarget":home,"targetIndex":index}),
                },
            );
            assert_eq!(r.ready("101"), expected);
            assert!(!r.ready("102"));
        }
    }
}
