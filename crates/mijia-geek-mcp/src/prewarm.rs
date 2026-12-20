//! Hold one existing TV transcode open for other clients. Only a deployment
//! setting can opt in. There is no client-selected destination or media cache.
use crate::returns::{Report, Watch};
use reqwest::{
    Client, StatusCode,
    header::{ACCEPT, ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, HeaderMap},
    redirect::Policy,
};
use serde_json::Value;
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

const ENDPOINT: &str = "http://127.0.0.1:1984/api/stream.mp4";
const INVALID: &str = "expected a short, non-doorbell go2rtc TV alias ending in _tv";
const OPEN: Duration = Duration::from_secs(20);
const IDLE: Duration = Duration::from_secs(12);
const STABLE: Duration = Duration::from_secs(60);
const FIRST_RETRY: Duration = Duration::from_secs(2);
const LAST_RETRY: Duration = Duration::from_secs(120);
// Longer than Report's 8 s freshness bound: one cached report cannot start
// a consumer. Never make the camera wait for a new 90 s idle interval.
const SETTLE: Duration = Duration::from_secs(10);
const PENDING_GRACE: Duration = Duration::from_secs(6);

#[derive(Clone)]
pub struct Prewarm {
    name: String,
    guard: Option<ZoomGuard>,
}

#[derive(Clone)]
struct ZoomGuard {
    report: Report,
    did: String,
}

impl Prewarm {
    pub fn configured(
        input: &str,
        watch: &Watch,
        wifi_ids: Option<&str>,
    ) -> Result<Self, &'static str> {
        let guarded = input.strip_suffix("@zoom");
        let name = guarded.unwrap_or(input);
        validate(name)?;
        let guard = if guarded.is_some() {
            let Some((did, _)) = watch
                .peers
                .iter()
                .find(|(_, model)| model == "xiaomi.camera.083ac1")
            else {
                return Err("@zoom preview requires a bound zoom camera");
            };
            if !watch.viewers.enabled()
                || watch.viewers.wifi().is_none()
                || !wifi_ids.is_some_and(|ids| ids.split(',').any(|id| id.trim() == did.as_str()))
            {
                return Err(
                    "@zoom preview requires both WAN and Wi-Fi monitoring for the zoom camera",
                );
            }
            Some(ZoomGuard {
                report: watch.report.clone(),
                did: did.clone(),
            })
        } else {
            None
        };
        Ok(Self {
            name: name.to_owned(),
            guard,
        })
    }
}

// A small unconfirmed WAN residual can be a single keyframe. It cannot
// start a stream and can only keep an existing one briefly. All confirmed
// holds, missing readings and off-preset poses take precedence.
fn allowed(v: &Value, running: bool, since: &mut Option<Instant>, now: Instant) -> bool {
    let clear = v["status"] == "ok"
        && v["wanState"] == "quiet"
        && v["wifiState"] == "quiet"
        && v["wifiCounterFrozen"] == false
        && v["positionAgeSeconds"].as_u64().is_some_and(|age| age <= 8)
        && v["atTarget"] == true
        && v["targetIndex"] == 1;
    if clear && v["wanPending"] == false && v["returnHeld"] == false {
        if !running {
            return now.duration_since(*since.get_or_insert(now)) >= SETTLE;
        }
        *since = None;
        return true;
    }
    if clear && running && v["wanPending"] == true && v["returnHeld"] == true {
        return now.duration_since(*since.get_or_insert(now)) < PENDING_GRACE;
    }
    *since = None;
    false
}

impl ZoomGuard {
    async fn wait_for_change(&self, running: bool) {
        let mut since = None;
        loop {
            let reading = self.report.status(&self.did);
            if allowed(&reading, running, &mut since, Instant::now()) != running {
                return;
            }
            sleep(Duration::from_secs(1)).await;
        }
    }
}

pub fn validate(name: &str) -> Result<(), &'static str> {
    let stem = name.strip_suffix("_tv").ok_or(INVALID)?;
    if name.len() > 32
        || stem
            .split('_')
            .any(|part| part.is_empty() || !part.bytes().all(|c| c.is_ascii_alphanumeric()))
    {
        return Err(INVALID);
    }
    // Even probing a doorbell stream can ring a physical chime. Also reject
    // split and mixed-case spellings, model aliases and phonetic names.
    let compact = stem.replace('_', "").to_ascii_lowercase();
    if [
        "door", "bell", "chime", "dingdong", "intercom", "peephole", "cateye", "midr", "sd400",
        "ring", "menling", "menkou", "maoyan",
    ]
    .iter()
    .any(|word| compact.contains(*word))
    {
        return Err(INVALID);
    }
    Ok(())
}

fn media_headers(headers: &HeaderMap) -> bool {
    let mut types = headers.get_all(CONTENT_TYPE).iter();
    let mime = types.next().and_then(|h| h.to_str().ok());
    mime.is_some_and(|v| {
        v.split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("video/mp4")
    }) && types.next().is_none()
        && headers
            .get_all(CONTENT_ENCODING)
            .iter()
            .all(|h| h.as_bytes().eq_ignore_ascii_case(b"identity"))
}

// The four-byte box size and ftyp tag can be split across HTTP chunks.
// Retain only the prefix length, never the payload.
fn check_prefix(seen: &mut usize, chunk: &[u8]) -> bool {
    for &byte in chunk.iter().take(8 - *seen) {
        if *seen >= 4 && byte != b"ftyp"[*seen - 4] {
            return false;
        }
        *seen += 1;
    }
    true
}

/// True only if the stream delivered data continuously for at least STABLE.
/// A short success followed by EOF must not reset the backoff.
async fn consume(client: &Client, name: &str) -> bool {
    let request = client
        .get(format!("{ENDPOINT}?src={name}"))
        .header(ACCEPT, "video/mp4")
        .header(ACCEPT_ENCODING, "identity")
        .header(CACHE_CONTROL, "no-store")
        .send();
    let Ok(Ok(mut response)) = timeout(OPEN, request).await else {
        return false;
    };
    if response.status() != StatusCode::OK || !media_headers(response.headers()) {
        return false;
    }
    let mut seen = 0;
    let mut deadline = Instant::now() + IDLE;
    let mut first = None;
    let mut stable = false;
    while let Ok(Ok(Some(chunk))) = tokio::time::timeout_at(deadline, response.chunk()).await {
        if chunk.is_empty() {
            continue;
        }
        if seen < 8 {
            if !check_prefix(&mut seen, &chunk) {
                return false;
            }
            if seen < 8 {
                continue;
            }
        }
        let now = Instant::now();
        stable = now.duration_since(*first.get_or_insert(now)) >= STABLE;
        deadline = now + IDLE;
    }
    stable
}

fn backoff(previous: Duration, stable: bool) -> Duration {
    if stable || previous.is_zero() {
        FIRST_RETRY
    } else {
        previous.saturating_mul(2).min(LAST_RETRY)
    }
}

pub async fn run(Prewarm { name, guard }: Prewarm) {
    if validate(&name).is_err() {
        eprintln!("camera prewarm: invalid TV alias");
        return;
    }
    // Bound setup and individual reads, never the total session duration.
    let Ok(client) = Client::builder()
        .no_proxy()
        .http1_only()
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .referer(false)
        .connect_timeout(Duration::from_secs(2))
        .build()
    else {
        eprintln!("camera prewarm: local client unavailable");
        return;
    };
    let mut pause = Duration::ZERO;
    loop {
        let stable = if let Some(guard) = &guard {
            guard.wait_for_change(false).await;
            let started = Instant::now();
            let outcome = tokio::select! {
                biased;
                // Dropping consume closes only our HTTP/1 response, including
                // when go2rtc has not sent headers or the next chunk yet.
                _ = guard.wait_for_change(true) => None,
                stable = consume(&client, &name) => Some(stable),
            };
            let Some(stable) = outcome else {
                // Do not log a deliberate release as a stream failure. Back
                // off repeated short starts to avoid an open/yield loop.
                pause = backoff(pause, started.elapsed() >= STABLE);
                sleep(pause).await;
                continue;
            };
            stable
        } else {
            consume(&client, &name).await
        };
        pause = backoff(pause, stable);
        if pause == FIRST_RETRY {
            eprintln!("camera prewarm: local stream ended, retrying");
        }
        sleep(pause).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;
    use serde_json::json;

    #[test]
    fn guarded_alias_pins_the_configured_zoom_and_both_meters() {
        let wan = tempfile::NamedTempFile::new().unwrap();
        let wifi = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(wan.path(), hex::encode([12; 32])).unwrap();
        std::fs::write(wifi.path(), hex::encode([21; 32])).unwrap();
        let settings = |name: &str, zoom: bool, stations: Option<&str>| {
            crate::camera::configured(|key| match key {
                "MIJIA_CAMERA_DID" => Some("101".into()),
                "MIJIA_CAMERA_CREDENTIALS" => Some(
                    wan.path()
                        .with_file_name("unused.json")
                        .to_string_lossy()
                        .into_owned(),
                ),
                "MIJIA_CAMERA_RETURN_GRAPH" => Some("return1".into()),
                "MIJIA_CAMERA_PREWARM" => Some(name.into()),
                "MIJIA_CAMERA_ZOOM_DID" if zoom => Some("202".into()),
                "MIJIA_CAMERA_TRAFFIC_KEY" if stations.is_some() => {
                    Some(wan.path().to_string_lossy().into_owned())
                }
                "MIJIA_CAMERA_WIFI_KEY" if stations.is_some() => {
                    Some(wifi.path().to_string_lossy().into_owned())
                }
                "MIJIA_CAMERA_WIFI_DIDS" => stations.map(str::to_owned),
                _ => None,
            })
            .map(|s| s.unwrap().prewarm.unwrap())
        };
        let plain = settings("room_tv", false, None).unwrap();
        assert_eq!(plain.name, "room_tv");
        assert!(plain.guard.is_none());
        let input = "room_tv@zoom";
        assert!(settings(input, false, Some("101")).is_err());
        assert!(settings(input, true, None).is_err());
        assert!(settings(input, true, Some("101")).is_err());
        for bad in [
            "doorbell_tv@zoom",
            "room_tv@max",
            "room_tv@zoom@zoom",
            "@zoom",
        ] {
            assert!(settings(bad, true, Some("202")).is_err());
        }
        let bound = settings(input, true, Some("101, 202")).unwrap();
        assert_eq!(bound.name, "room_tv");
        let guard = bound.guard.unwrap();
        assert_eq!(guard.did, "202");
        assert_eq!(guard.report.status(&guard.did)["status"], "unknown");
    }

    fn home() -> Value {
        json!({
            "status": "ok", "atTarget": true, "targetIndex": 1,
            "wanState": "quiet", "wifiState": "quiet", "wifiCounterFrozen": false,
            "wanPending": false, "returnHeld": false, "positionAgeSeconds": 0,
            "remainingSeconds": 90, "idle": false
        })
    }

    #[test]
    fn release_is_immediate_and_only_stable_home_can_reopen() {
        let now = Instant::now();
        for (field, changed) in [
            ("wanState", json!("likelyViewing")),
            ("wifiState", json!("likelyViewing")),
            ("wanState", json!("unknown")),
            ("wifiState", json!("disabled")),
            ("status", json!("unknown")),
            ("wifiCounterFrozen", json!(true)),
            ("returnHeld", json!(true)),
            ("targetIndex", json!(2)),
            ("positionAgeSeconds", json!(9)),
            ("atTarget", json!(false)),
        ] {
            let mut v = home();
            v[field] = changed;
            let mut since = None;
            assert!(!allowed(&v, true, &mut since, now), "{field}");
            assert!(!allowed(&home(), false, &mut since, now));
            assert!(!allowed(&v, false, &mut since, now + SETTLE));
            assert!(!allowed(&home(), false, &mut since, now + SETTLE));
            assert!(allowed(&home(), false, &mut since, now + SETTLE * 2));
        }
        assert!(!allowed(&json!({}), true, &mut None, now));
    }

    #[test]
    fn only_an_existing_preview_can_ride_out_a_single_pending_burst() {
        let now = Instant::now();
        let mut pending = home();
        pending["wanPending"] = json!(true);
        pending["returnHeld"] = json!(true);
        let mut since = None;
        assert!(!allowed(&pending, false, &mut since, now));
        assert!(allowed(&pending, true, &mut since, now));
        assert!(allowed(&home(), true, &mut since, now + PENDING_GRACE));
        let next = now + SETTLE;
        assert!(allowed(&pending, true, &mut since, next));
        assert!(!allowed(&pending, true, &mut since, next + PENDING_GRACE));
        pending["wifiState"] = json!("likelyViewing");
        assert!(!allowed(&pending, true, &mut None, next));
    }

    #[test]
    fn only_short_tv_names_without_doorbell_aliases() {
        for name in ["cam1_tv", "room_2_tv", "LivingRoom_tv"] {
            assert!(validate(name).is_ok());
        }
        assert!(validate(&format!("{}_tv", "a".repeat(29))).is_ok());
        assert!(validate(&format!("{}_tv", "a".repeat(30))).is_err());
        for name in [
            "",
            "_tv",
            "room",
            "room_TV",
            "room_tv ",
            "room__tv",
            "_room_tv",
            "foo.bar_tv",
            "my-camera_tv",
            "net/addr_tv",
            "cam?src=room_tv",
            "cam#video_tv",
            "cam&src=other_tv",
            "cam%26x_tv",
            "room\n_tv",
            "DoorBell4pro_tv",
            "cam_d_oo_r_1_tv",
            "Front_bELL_tv",
            "ring2_tv",
            "MIDR_cateye_tv",
            "camSD400_tv",
            "men_ling_tv",
            "猫眼_tv",
            "门铃_tv",
        ] {
            assert!(validate(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn only_uncompressed_mp4_is_accepted() {
        let mut h = HeaderMap::new();
        assert!(!media_headers(&h));
        h.insert(CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        assert!(!media_headers(&h));
        h.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("Video/MP4; codecs=avc1"),
        );
        assert!(media_headers(&h));
        h.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert!(!media_headers(&h));
        h.insert(CONTENT_ENCODING, HeaderValue::from_static("identity"));
        assert!(media_headers(&h));
        h.append(CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
        assert!(!media_headers(&h));
    }

    #[test]
    fn mp4_prefix_can_cross_read_boundaries() {
        let data = b"\0\0\0\x18ftypisom";
        for split in 0..=data.len() {
            let mut seen = 0;
            assert!(check_prefix(&mut seen, &data[..split]));
            assert!(check_prefix(&mut seen, &data[split..]));
            assert_eq!(seen, 8);
        }
        let mut seen = 0;
        assert!(!check_prefix(&mut seen, b"<html>Error"));
    }

    #[test]
    fn retries_are_capped_and_only_a_stable_stream_resets_them() {
        let mut delay = Duration::ZERO;
        for seconds in [2, 4, 8, 16, 32, 64, 120, 120] {
            delay = backoff(delay, false);
            assert_eq!(delay, Duration::from_secs(seconds));
        }
        assert_eq!(backoff(delay, true), FIRST_RETRY);
    }
}
