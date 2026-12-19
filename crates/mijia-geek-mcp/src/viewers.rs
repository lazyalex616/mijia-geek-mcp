//! Negative evidence for camera returns. WAN traffic can veto a movement,
//! but quiet WAN counters say nothing about a viewer on the same Wi-Fi.
use mijia_mcp::http::CameraTraffic;
use mijia_service::ports::{Clock, WallClock};
use ring::hmac;
use serde::{
    Deserialize,
    de::{Deserializer, Error as _, MapAccess, Visitor},
};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const LIMIT: usize = 4096;
const MAX_AGE: Duration = Duration::from_secs(10);
const FUTURE_MS: u64 = 3_000;
const HOLD: Duration = Duration::from_secs(6);
const HIT_WINDOW: Duration = Duration::from_secs(9);
const RATE: u64 = 5 * 1024;
const BURST: u64 = 12 * 1024;

#[derive(Clone, Default)]
pub struct Viewers {
    wan: Option<Arc<Feed>>,
    relay: Option<Arc<Feed>>,
}

struct Feed {
    key: hmac::Key,
    is_relay: bool,
    allowed: HashSet<String>,
    // Keep the last timestamp even after the sample expires. A delayed
    // message must not replace a newer reading or extend its lifetime.
    latest: Mutex<Option<(Instant, Arc<Sample>)>>,
}

#[derive(Default)]
pub struct Snapshot {
    disabled: bool,
    sample: Option<Arc<Sample>>,
    relay: Option<Arc<Sample>>,
    relay_enabled: bool,
}

impl Snapshot {
    pub(crate) fn relay_enabled(&self) -> bool {
        self.relay_enabled
    }

    /// Return separately timestamped cumulative counters in WAN, relay order.
    /// There is no safe zero substitute for an expired or missing side.
    pub(crate) fn pair(&self, did: &str) -> Option<[(u64, u64); 2]> {
        let row = |s: &Sample| Some((s.sample_ms, s.cameras.get(did)?.total_up));
        Some([row(self.sample.as_deref()?)?, row(self.relay.as_deref()?)?])
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Sample {
    sample_ms: u64,
    #[serde(deserialize_with = "camera_map")]
    cameras: HashMap<String, Counters>,
}

#[derive(Deserialize, Copy, Clone, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Counters {
    total_up: u64,
    upload: u64,
}

// Duplicate device keys are ambiguous. Do not let a second row silently
// replace a busy camera with an idle one.
fn camera_map<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<String, Counters>, D::Error> {
    struct Cameras;
    impl<'de> Visitor<'de> for Cameras {
        type Value = HashMap<String, Counters>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("camera counters keyed by decimal DID")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut rows = HashMap::new();
            while let Some((id, row)) = map.next_entry::<String, Counters>()? {
                if !id
                    .parse::<u64>()
                    .is_ok_and(|n| n != 0 && n.to_string() == id)
                    || rows.insert(id, row).is_some()
                {
                    return Err(A::Error::custom("invalid camera key"));
                }
            }
            Ok(rows)
        }
    }
    deserializer.deserialize_map(Cameras)
}

fn fresh(stamp: u64, wall_ms: u64) -> bool {
    stamp != 0
        && wall_ms != 0
        && wall_ms.saturating_sub(stamp) <= MAX_AGE.as_millis() as u64
        && stamp.saturating_sub(wall_ms) <= FUTURE_MS
}

fn parse(raw: &[u8], wall_ms: u64) -> Option<Arc<Sample>> {
    let sample: Sample = serde_json::from_slice(raw).ok()?;
    (!sample.cameras.is_empty() && fresh(sample.sample_ms, wall_ms)).then(|| Arc::new(sample))
}

impl Viewers {
    pub fn enabled(&self) -> bool {
        self.wan.is_some()
    }

    pub fn configured(path: &Path, allowed: &[String]) -> Result<Self, &'static str> {
        Ok(Self {
            wan: Some(Arc::new(Feed::configured(path, allowed, false)?)),
            relay: None,
        })
    }

    pub fn with_relay(mut self, path: &Path, allowed: &[String]) -> Result<Self, &'static str> {
        let wan = self
            .wan
            .as_ref()
            .ok_or("relay traffic requires camera WAN traffic")?;
        if self.relay.is_some() {
            return Err("duplicate camera relay traffic input");
        }
        let relay = Feed::configured(path, allowed, true)?;
        if !relay.allowed.is_subset(&wan.allowed) {
            return Err("unbound relay camera");
        }
        // Check key separation at startup without retaining any raw key bytes.
        let context = b"mijia-geek/camera-traffic/distinct-inputs";
        let tag = hmac::sign(&wan.key, context);
        if hmac::verify(&relay.key, context, tag.as_ref()).is_ok() {
            return Err("camera traffic inputs must use distinct keys");
        }
        self.relay = Some(Arc::new(relay));
        Ok(self)
    }

    pub fn relay(&self) -> Option<Arc<dyn CameraTraffic>> {
        self.relay
            .clone()
            .map(|feed| feed as Arc<dyn CameraTraffic>)
    }

    pub(crate) fn relay_enabled(&self) -> bool {
        self.relay.is_some()
    }

    pub async fn read(&self) -> Snapshot {
        let wall = WallClock.millis();
        Snapshot {
            disabled: !self.enabled(),
            sample: self.wan.as_ref().and_then(|feed| feed.read(wall)),
            relay: self.relay.as_ref().and_then(|feed| feed.read(wall)),
            relay_enabled: self.relay_enabled(),
        }
    }
}

impl Feed {
    fn configured(path: &Path, allowed: &[String], is_relay: bool) -> Result<Self, &'static str> {
        const BAD_KEY: &str = "invalid private camera traffic key";
        if !path.is_absolute() {
            return Err(BAD_KEY);
        }
        let ids: HashSet<_> = allowed.iter().cloned().collect();
        if ids.is_empty()
            || ids.len() != allowed.len()
            || ids.iter().any(|id| {
                !id.parse::<u64>()
                    .is_ok_and(|n| n != 0 && n.to_string() == *id)
            })
        {
            return Err("invalid camera traffic bindings");
        }
        let raw = crate::account::read_bounded(path, 66).map_err(|_| BAD_KEY)?;
        let encoded = raw
            .strip_suffix(b"\r\n")
            .or_else(|| raw.strip_suffix(b"\n"))
            .unwrap_or(&raw);
        let mut secret = Zeroizing::new([0u8; 32]);
        hex::decode_to_slice(encoded, &mut secret[..]).map_err(|_| BAD_KEY)?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, &secret[..]);
        Ok(Self {
            key,
            is_relay,
            allowed: ids,
            latest: Mutex::default(),
        })
    }

    fn read(&self, wall_ms: u64) -> Option<Arc<Sample>> {
        let latest = self.latest.lock().ok()?;
        let (received, sample) = latest.as_ref()?;
        (received.elapsed() <= MAX_AGE && fresh(sample.sample_ms, wall_ms))
            .then(|| Arc::clone(sample))
    }
}

// The main route can only update the WAN feed. Its relay handle is a
// separate verifier with an independent replay window and sample store.
impl CameraTraffic for Viewers {
    fn ingest(&self, signature: &str, body: &[u8]) -> bool {
        self.wan
            .as_ref()
            .is_some_and(|feed| feed.ingest(signature, body))
    }
}

impl CameraTraffic for Feed {
    fn ingest(&self, signature: &str, body: &[u8]) -> bool {
        if body.is_empty()
            || body.len() > LIMIT
            || signature.len() != 64
            || !signature
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return false;
        }
        let mut tag = [0u8; 32];
        if hex::decode_to_slice(signature, &mut tag).is_err()
            || hmac::verify(&self.key, body, &tag).is_err()
        {
            return false;
        }
        let Some(sample) = parse(body, WallClock.millis()) else {
            return false;
        };
        if sample
            .cameras
            .iter()
            .any(|(id, row)| !self.allowed.contains(id) || (self.is_relay && row.upload != 0))
        {
            return false;
        }
        let Ok(mut latest) = self.latest.lock() else {
            return false;
        };
        if latest
            .as_ref()
            .is_some_and(|(_, old)| sample.sample_ms <= old.sample_ms)
        {
            return false;
        }
        *latest = Some((Instant::now(), sample));
        true
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Disabled,
    #[default]
    Unknown,
    Viewing,
    Quiet,
}

struct Reading {
    did: String,
    stamp: u64,
    observed: Instant,
    counters: Counters,
}

/// One guard per camera. Only distinct source timestamps count as votes.
#[derive(Default)]
pub struct Guard {
    previous: Option<Reading>,
    hit: Option<Instant>,
    state: State,
}

impl Guard {
    pub fn update(&mut self, s: &Snapshot, did: &str, now: Instant) -> State {
        let Some((stamp, counters)) = s
            .sample
            .as_ref()
            .and_then(|sample| Some((sample.sample_ms, *sample.cameras.get(did)?)))
        else {
            *self = Self::default();
            return if s.disabled {
                State::Disabled
            } else {
                State::Unknown
            };
        };
        let next = Reading {
            did: did.to_owned(),
            stamp,
            observed: now,
            counters,
        };
        if let Some(old) = &self.previous
            && old.did == did
            && let Some(elapsed) = now.checked_duration_since(old.observed)
            && elapsed <= MAX_AGE
        {
            if old.stamp == stamp && old.counters == counters {
                return self.state;
            }
            if let Some(ms) = stamp.checked_sub(old.stamp)
                && ms > 0
                && Duration::from_millis(ms) <= MAX_AGE
                && elapsed.abs_diff(Duration::from_millis(ms)) <= Duration::from_secs(4)
                && let Some(bytes) = counters.total_up.checked_sub(old.counters.total_up)
            {
                // The instantaneous rate may be zero between video keyframes.
                let busy = counters.upload >= RATE
                    || u128::from(bytes) * 1000 >= u128::from(RATE) * u128::from(ms)
                    || (bytes >= BURST && counters.upload < 1024);
                self.previous = Some(next);
                if busy {
                    let repeated = self
                        .hit
                        .replace(now)
                        .is_some_and(|at| now.saturating_duration_since(at) <= HIT_WINDOW);
                    // A single burst could be an alert upload. Block movement
                    // immediately but require another hit before reporting viewing.
                    self.state = if repeated {
                        State::Viewing
                    } else {
                        State::Unknown
                    };
                } else if self
                    .hit
                    .is_none_or(|at| now.saturating_duration_since(at) >= HOLD)
                {
                    self.state = State::Quiet;
                    self.hit = None;
                }
                return self.state;
            }
        }
        // First sample, counter reset, discontinuity, clock rollback or a
        // changed row under the same timestamp: establish a new baseline.
        self.previous = Some(next);
        self.hit = (counters.upload >= RATE).then_some(now);
        self.state = State::Unknown;
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::{State::*, *};
    use serde_json::json;

    const EPOCH: u64 = 2_000_000_000_000;
    fn frame(seconds: u64, total: u64, rate: u64) -> Snapshot {
        let wall = EPOCH + seconds * 1000;
        let raw = json!({"sampleMs":wall,"cameras":{"101":{"totalUp":total,"upload":rate}}});
        Snapshot {
            disabled: false,
            sample: parse(raw.to_string().as_bytes(), wall),
            ..Snapshot::default()
        }
    }

    #[test]
    fn repeated_reads_do_not_confirm_a_single_upload() {
        let start = Instant::now();
        let mut guard = Guard::default();
        let at = |s| start + Duration::from_secs(s);
        assert_eq!(guard.update(&frame(0, 0, 0), "101", start), Unknown);
        let hit = frame(3, 200000, 0);
        assert_eq!(guard.update(&hit, "101", at(4)), Unknown);
        assert_eq!(guard.update(&hit, "101", at(6)), Unknown);
        assert_eq!(guard.update(&frame(7, 200020, 10), "101", at(8)), Unknown);
        assert_eq!(guard.update(&frame(10, 200030, 10), "101", at(10)), Quiet);
        assert_eq!(guard.update(&frame(14, 216030, 4000), "101", at(14)), Quiet);
    }

    #[test]
    fn sustained_live_rate_and_keyframe_pulses_hold_returns() {
        let start = Instant::now();
        let mut guard = Guard::default();
        let mut push = |sec, bytes, up| {
            guard.update(
                &frame(sec, bytes, up),
                "101",
                start + Duration::from_secs(sec),
            )
        };
        assert_eq!(push(0, 0, RATE), Unknown);
        assert_eq!(push(3, RATE * 3, RATE), Viewing);
        assert_eq!(push(6, RATE * 3 + 100, 10), Viewing);
        assert_eq!(push(9, RATE * 3 + 200, 10), Quiet);

        let mut g = Guard::default();
        let mut pulse = |sec, total| {
            g.update(
                &frame(sec, total, 0),
                "101",
                start + Duration::from_secs(sec),
            )
        };
        assert_eq!(pulse(0, 0), Unknown);
        assert_eq!(pulse(4, BURST), Unknown);
        assert_eq!(pulse(8, BURST), Unknown);
        assert_eq!(pulse(12, BURST * 2), Viewing);
        assert_eq!(pulse(15, BURST * 2), Viewing);
    }

    #[test]
    fn gaps_clock_changes_and_counter_resets_are_unknown() {
        let start = Instant::now();
        let mut guard = Guard::default();
        let mut push = |sec, total, observed| {
            guard.update(
                &frame(sec, total, 0),
                "101",
                start + Duration::from_secs(observed),
            )
        };
        assert_eq!(push(0, 100, 0), Unknown);
        assert_eq!(push(3, 200, 3), Quiet);
        assert_eq!(push(6, 50, 6), Unknown);
        assert_eq!(push(9, 80, 9), Quiet);
        assert_eq!(push(9, 81, 10), Unknown);
        assert_eq!(push(8, 90, 11), Unknown);
        assert_eq!(push(11, 100, 10), Unknown);
        assert_eq!(push(13, 110, 24), Unknown);
        assert_eq!(push(25, 120, 26), Unknown);
        assert_eq!(push(28, 130, 29), Quiet);
        assert_eq!(push(28, 130, 40), Unknown);
    }

    #[test]
    fn bounded_timestamp_and_unambiguous_device_data() {
        let wall = EPOCH;
        let packet = |stamp| {
            json!({"sampleMs":stamp,
            "cameras":{"101":{"totalUp":0,"upload":0}}})
            .to_string()
        };
        for t in [wall - 10000, wall + 3000] {
            assert!(parse(packet(t).as_bytes(), wall).is_some());
        }
        for t in [wall - 10001, wall + 3001, 0, u64::MAX] {
            assert!(parse(packet(t).as_bytes(), wall).is_none());
        }
        for bad in [
            r#"{"sampleMs":100,"cameras":{}}"#,
            r#"{"sampleMs":100,"cameras":{"101":{"upload":0}}}"#,
            r#"{"sampleMs":100,"cameras":{"101":{"upload":-1,"totalUp":0}}}"#,
            r#"{"sampleMs":100,"cameras":{"01":{"upload":0,"totalUp":0}}}"#,
            r#"{"sampleMs":100,"cameras":{"101":{"upload":0,"totalUp":1},"101":{"upload":0,"totalUp":2}}}"#,
        ] {
            assert!(parse(bad.as_bytes(), 100).is_none());
        }
    }

    fn secret() -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), format!("{}\r\n", hex::encode([31; 32]))).unwrap();
        file
    }
    fn sign(body: &[u8]) -> String {
        let k = hmac::Key::new(hmac::HMAC_SHA256, &[31; 32]);
        hex::encode(hmac::sign(&k, body).as_ref())
    }
    fn packet(stamp: u64, did: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"sampleMs":stamp,"cameras":{(did):{"totalUp":41,"upload":1}}}))
            .unwrap()
    }

    #[tokio::test]
    async fn push_is_authenticated_and_shared_but_out_of_order_samples_never_replace_it() {
        let key = secret();
        let disabled = Viewers::default();
        let mut guard = Guard::default();
        let at = Instant::now();
        let viewer = Viewers::configured(key.path(), &["101".into(), "102".into()]).unwrap();
        let stamp = WallClock.millis().saturating_sub(100);
        let first = packet(stamp, "101");
        let sig = sign(&first);
        assert!(!disabled.ingest(&sig, &first));
        assert_eq!(guard.update(&disabled.read().await, "101", at), Disabled);
        assert_eq!(guard.update(&viewer.read().await, "101", at), Unknown);
        assert!(!viewer.ingest(&sig.to_uppercase(), &first));
        assert!(!viewer.ingest("invalid", &first));
        let mut whitespace = first.clone();
        whitespace.push(b' ');
        assert!(!viewer.ingest(&sig, &whitespace));
        assert!(viewer.clone().ingest(&sig, &first));
        assert!(!viewer.ingest(&sig, &first));
        let old = packet(stamp - 1, "101");
        assert!(!viewer.ingest(&sign(&old), &old));
        assert_eq!(
            viewer.read().await.sample.as_ref().unwrap().sample_ms,
            stamp
        );
        let next = packet(stamp + 1, "102");
        assert!(viewer.ingest(&sign(&next), &next));
        assert_eq!(guard.update(&viewer.read().await, "101", at), Unknown);
        assert_eq!(
            viewer.read().await.sample.as_ref().unwrap().sample_ms,
            stamp + 1
        );
        // A stale counter stream must never be taken as a quiet WAN.
        viewer
            .wan
            .as_ref()
            .unwrap()
            .latest
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .0 = Instant::now() - Duration::from_secs(11);
        assert!(viewer.read().await.sample.is_none());
        assert!(!viewer.ingest(&sign(&next), &next));
    }

    fn relay_packet(timestamp: u64, did: &str) -> Vec<u8> {
        serde_json::to_vec(
            &json!({"sampleMs":timestamp,"cameras":{(did):{"totalUp":1012,"upload":0}}}),
        )
        .unwrap()
    }
    fn sign_relay(raw: &[u8]) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[72; 32]);
        hex::encode(hmac::sign(&key, raw).as_ref())
    }
    fn relay_secret() -> tempfile::NamedTempFile {
        let key = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(key.path(), hex::encode([72; 32])).unwrap();
        key
    }

    #[test]
    fn relay_requires_wan_and_a_distinct_key() {
        let wan = secret();
        let relay = relay_secret();
        let ids = ["101".to_owned()];
        assert!(Viewers::default().with_relay(relay.path(), &ids).is_err());
        let feed = Viewers::configured(wan.path(), &ids).unwrap();
        assert!(feed.relay().is_none());
        assert!(feed.clone().with_relay(secret().path(), &ids).is_err());
        assert!(
            feed.clone()
                .with_relay(relay.path(), &["102".into()])
                .is_err()
        );
        let feed = feed.with_relay(relay.path(), &ids).unwrap();
        assert!(feed.with_relay(relay.path(), &ids).is_err());
    }

    #[tokio::test]
    async fn relay_has_independent_authentication_and_clock_and_needs_both_rows() {
        let wan = secret();
        let relay = relay_secret();
        let ids = ["101".to_owned(), "102".to_owned()];
        let input = Viewers::configured(wan.path(), &ids).unwrap();
        assert!(!input.read().await.relay_enabled());
        let input = input.with_relay(relay.path(), &ids).unwrap();
        let sink = input.clone().relay().unwrap();
        let stamp = WallClock.millis() - 100;
        let a = packet(stamp, "101");
        let b = relay_packet(stamp - 5, "101");
        // Use payloads which are valid on both routes for the cross-signature checks.
        assert!(!input.ingest(&sign_relay(&b), &b));
        assert!(!sink.ingest(&sign(&b), &b));
        assert!(!sink.ingest(&sign_relay(&a), &a));
        assert!(input.ingest(&sign(&a), &a));
        let no_relay_sample = input.read().await;
        assert!(no_relay_sample.relay_enabled());
        assert_eq!(no_relay_sample.pair("101"), None);
        assert!(sink.ingest(&sign_relay(&b), &b));
        assert!(!sink.ingest(&sign_relay(&b), &b));
        let pair = input.read().await;
        assert_eq!(pair.pair("101"), Some([(stamp, 41), (stamp - 5, 1012)]));
        assert_eq!(pair.pair("102"), None);
        let other = relay_packet(stamp + 1, "102");
        assert!(sink.ingest(&sign_relay(&other), &other));
        assert_eq!(input.read().await.pair("101"), None);
        let c = relay_packet(stamp + 2, "101");
        assert!(sink.ingest(&sign_relay(&c), &c));
        let bad = relay_packet(stamp + 3, "103");
        assert!(!sink.ingest(&sign_relay(&bad), &bad));
        assert_eq!(
            input.read().await.pair("101"),
            Some([(stamp, 41), (stamp + 2, 1012)])
        );
        input
            .relay
            .as_ref()
            .unwrap()
            .latest
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .0 = Instant::now() - Duration::from_secs(11);
        let expired = input.read().await;
        assert!(expired.relay_enabled());
        assert_eq!(expired.pair("101"), None);
        assert!(expired.sample.is_some());
    }

    #[tokio::test]
    async fn signed_input_is_still_bounded_and_scoped() {
        let key = secret();
        let viewer = Viewers::configured(key.path(), &["101".into()]).unwrap();
        let now = WallClock.millis();
        for raw in [
            packet(now, "102"),
            packet(now.saturating_sub(11_000), "101"),
            packet(now + 30_000, "101"),
            br#"{"sampleMs":101,"cameras":{}}"#.to_vec(),
            Vec::new(),
            vec![b' '; LIMIT + 1],
        ] {
            assert!(!viewer.ingest(&sign(&raw), &raw));
        }
        assert!(viewer.read().await.sample.is_none());
    }

    #[test]
    fn only_configured_private_keys_and_valid_nonempty_device_sets() {
        let key = secret();
        let ids = ["101".to_owned()];
        assert!(Viewers::configured(Path::new("stats"), &ids).is_err());
        for bad in [
            vec![],
            vec!["0".to_owned()],
            vec!["010".to_owned()],
            vec!["101".to_owned(); 2],
        ] {
            assert!(Viewers::configured(key.path(), &bad).is_err());
        }
        for bad in [
            "ab".repeat(31),
            "Z9".repeat(32),
            "06".repeat(33),
            "09".repeat(32) + "  ",
        ] {
            std::fs::write(key.path(), bad).unwrap();
            assert!(Viewers::configured(key.path(), &ids).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn reject_exposed_or_linked_keys() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let key = secret();
        let ids = ["101".to_owned()];
        let link = root.path().join("link");
        symlink(key.path(), &link).unwrap();
        assert!(Viewers::configured(&link, &ids).is_err());
        std::fs::set_permissions(key.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Viewers::configured(key.path(), &ids).is_err());
    }
}
