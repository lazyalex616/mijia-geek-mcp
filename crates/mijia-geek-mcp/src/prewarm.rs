//! Hold one existing TV transcode open for other clients. Only a deployment
//! setting can opt in. There is no client-selected destination or media cache.
use reqwest::{
    Client, StatusCode,
    header::{ACCEPT, ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, HeaderMap},
    redirect::Policy,
};
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

const ENDPOINT: &str = "http://127.0.0.1:1984/api/stream.mp4";
const INVALID: &str = "expected a short, non-doorbell go2rtc TV alias ending in _tv";
const OPEN: Duration = Duration::from_secs(20);
const IDLE: Duration = Duration::from_secs(12);
const STABLE: Duration = Duration::from_secs(60);
const FIRST_RETRY: Duration = Duration::from_secs(2);
const LAST_RETRY: Duration = Duration::from_secs(120);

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

pub async fn run(name: String) {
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
        let stable = consume(&client, &name).await;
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
