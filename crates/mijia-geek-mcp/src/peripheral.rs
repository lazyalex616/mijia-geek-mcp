//! Explicit local go2rtc bindings. The metadata path never opens media.
//! Only an executed probe may request a bounded sample of JPEG frames.
use mijia_gateway::enrollment::read_private;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, net::Ipv4Addr, path::PathBuf, time::Duration};
use zeroize::Zeroizing;

const USAGE: &str =
    "mijia camera streams [ALIAS] [--json] | mijia camera probe ALIAS [--execute] [--json]";
const FRAMES: usize = 3;
const MAX_JPEG: usize = 4 << 20;
const PAUSE_MS: u64 = 500;
const SLOW_MS: u64 = 3000;
const DEADLINE_SECS: u64 = 16;
const UNKNOWN: &str = "No such enrolled camera alias";
const INVALID: &str =
    "Expected an explicit private MIJIA_STREAM_FILE with a local IPv4 endpoint and unique aliases";
const UNAVAILABLE: &str = "Cannot read the configured local go2rtc status";
const BAD: &str = "Invalid or oversized local stream status";
type Result<T> = std::result::Result<T, String>;
const MAX: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    host: Ipv4Addr,
    port: u16,
    streams: Vec<Binding>,
    #[serde(default)]
    basic: Option<Credentials>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    username: String,
    password: String,
}
impl Drop for Credentials {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.username.zeroize();
        self.password.zeroize()
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    alias: String,
    stream: String,
}
fn label(s: &str) -> bool {
    (1..=96).contains(&s.len())
        && s.trim() == s
        && !s.starts_with('-')
        && s.chars().all(|c| c.is_alphanumeric() || " _-.".contains(c))
}
impl Endpoint {
    fn parse(raw: &[u8]) -> Result<Self> {
        let cfg: Self = serde_json::from_slice(raw).map_err(|_| INVALID)?;
        let mut aliases = BTreeSet::new();
        let mut names = BTreeSet::new();
        if cfg.port == 0
            || !(cfg.host.is_private() || cfg.host == Ipv4Addr::LOCALHOST)
            || matches!(cfg.host.octets()[3], 0 | 255)
            || !(1..=64).contains(&cfg.streams.len())
            || cfg.streams.iter().any(|s| {
                !label(&s.alias)
                    || !label(&s.stream)
                    || !aliases.insert(s.alias.to_lowercase())
                    || !names.insert(&s.stream)
            })
            || cfg.basic.as_ref().is_some_and(|x| {
                cfg.host != Ipv4Addr::LOCALHOST
                    || x.username.contains(':')
                    || [&x.username, &x.password]
                        .iter()
                        .any(|v| v.is_empty() || v.len() > 256 || v.chars().any(char::is_control))
            })
        {
            return Err(INVALID.into());
        }
        Ok(cfg)
    }
    fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(auth) = self.basic.as_ref() {
            request.basic_auth(&auth.username, Some(&auth.password))
        } else {
            request
        }
    }
    async fn inspect(&self, filter: Option<&str>) -> Result<Value> {
        if let Some(s) = filter
            && !self.streams.iter().any(|b| b.alias == s)
        {
            return Err(UNKNOWN.into());
        }
        let client = local_client()?;
        let url = format!("http://{}:{}/api/streams", self.host, self.port);
        let mut res = self
            .authorize(client.get(url))
            .send()
            .await
            .map_err(|_| UNAVAILABLE)?;
        if res.status() != reqwest::StatusCode::OK {
            return Err(UNAVAILABLE.into());
        }
        if res.content_length().is_some_and(|v| v > MAX as u64) {
            return Err(BAD.into());
        }
        let mut body = Zeroizing::new(Vec::new());
        while let Some(chunk) = res.chunk().await.map_err(|_| UNAVAILABLE)? {
            if body.len() + chunk.len() > MAX {
                return Err(BAD.into());
            }
            body.extend_from_slice(&chunk)
        }
        self.report(filter, &serde_json::from_slice(&body).map_err(|_| BAD)?)
    }
    fn report(&self, filter: Option<&str>, raw: &Value) -> Result<Value> {
        let streams = raw.as_object().ok_or(BAD)?;
        let mut items = vec![];
        let mut missing = 0;
        let mut unknown = 0;
        for b in self
            .streams
            .iter()
            .filter(|b| filter.is_none_or(|k| b.alias == k))
        {
            let Some(meta) = streams.get(&b.stream) else {
                missing += 1;
                items.push(json!({"alias":b.alias,"status":"missing","registered":false}));
                continue;
            };
            let producers = meta["producers"].as_array();
            let consumers = meta["consumers"].as_array();
            let connected = producers
                .into_iter()
                .flatten()
                .filter(|p| {
                    p["medias"].as_array().is_some_and(|m| !m.is_empty())
                        || p["recv"].as_u64().is_some_and(|n| n > 0)
                })
                .count();
            let state = if !meta.is_object()
                || producers.is_none() && !meta.get("producers").is_some_and(Value::is_null)
            {
                unknown += 1;
                "unknown"
            } else if connected > 0 {
                "upstream_reported"
            } else {
                "idle_or_unverified"
            };
            items.push(json!({"alias":b.alias,"status":state,"registered":true,"sources":producers.map(Vec::len),
                "upstreamsReportingMedia":connected,"clients":consumers.map(Vec::len)}))
        }
        Ok(
            json!({"readOnly":true,"execute":false,"streamStarted":false,"framesVerified":false,
            "complete":missing==0&&unknown==0,"missing":missing,"unknown":unknown,"items":items}),
        )
    }
}
fn local_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .referer(false)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| UNAVAILABLE.into())
}

struct Sample {
    width: usize,
    height: usize,
    fingerprint: ring::digest::Digest,
    bytes: usize,
}
fn decode(body: &[u8]) -> Option<Sample> {
    use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    use zune_jpeg::JpegDecoder;
    if body.len() > MAX_JPEG || !body.starts_with(&[255, 216]) || !body.ends_with(&[255, 217]) {
        return None;
    }
    let options = DecoderOptions::default()
        .set_max_width(4096)
        .set_max_height(4096)
        .set_strict_mode(true)
        .jpeg_set_max_scans(16)
        .jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(body), options);
    decoder.decode_headers().ok()?;
    let (width, height) = decoder.dimensions()?;
    let pixels = width.checked_mul(height)?;
    if !(1..=10_000_000).contains(&pixels) {
        return None;
    }
    let gray = Zeroizing::new(decoder.decode().ok()?);
    if gray.len() != pixels {
        return None;
    }
    let fingerprint = ring::digest::digest(&ring::digest::SHA256, &gray);
    Some(Sample {
        width,
        height,
        fingerprint,
        bytes: body.len(),
    })
}
fn network_error(e: reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "timeout"
    } else {
        "unavailable"
    }
}
impl Endpoint {
    async fn sample(
        &self,
        client: &reqwest::Client,
        b: &Binding,
    ) -> std::result::Result<Sample, &'static str> {
        use reqwest::header::{
            ACCEPT, ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE,
        };
        let mut url = reqwest::Url::parse(&format!(
            "http://{}:{}/api/frame.jpeg",
            self.host, self.port
        ))
        .map_err(|_| "configuration")?;
        url.query_pairs_mut().append_pair("src", &b.stream);
        let mut reply = self
            .authorize(client.get(url))
            .header(ACCEPT, "image/jpeg")
            .header(ACCEPT_ENCODING, "identity")
            .header(CACHE_CONTROL, "no-cache, no-store")
            .send()
            .await
            .map_err(network_error)?;
        if reply.status() != reqwest::StatusCode::OK {
            return Err("frame_unavailable");
        }
        let headers = reply.headers();
        let mut types = headers.get_all(CONTENT_TYPE).iter();
        if types
            .next()
            .is_none_or(|h| !h.as_bytes().eq_ignore_ascii_case(b"image/jpeg"))
            || types.next().is_some()
            || headers
                .get_all(CONTENT_ENCODING)
                .iter()
                .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return Err("unexpected_media");
        }
        if reply.content_length().is_some_and(|n| n > MAX_JPEG as u64) {
            return Err("too_large");
        }
        let mut body = Zeroizing::new(Vec::new());
        while let Some(chunk) = reply.chunk().await.map_err(network_error)? {
            if chunk.len() > MAX_JPEG - body.len() {
                return Err("too_large");
            }
            body.extend_from_slice(&chunk)
        }
        tokio::task::spawn_blocking(move || decode(&body))
            .await
            .ok()
            .flatten()
            .ok_or("invalid_frame")
    }
    async fn probe(&self, alias: &str, execute: bool) -> Result<Value> {
        let b = self
            .streams
            .iter()
            .find(|v| v.alias == alias)
            .ok_or(UNKNOWN)?;
        let mut report = json!({"alias":alias,"execute":execute,"mode":"jpeg_samples","framesStored":false,
            "framesRequested":0,"framesVerified":0,"cameraControl":false,"maxRequests":FRAMES,"maxBytesPerFrame":MAX_JPEG,
            "deadlineSeconds":DEADLINE_SECS,"pauseMs":PAUSE_MS,"slowThresholdMs":SLOW_MS,"status":"preview",
            "mayWakeCamera":true,"upstreamRouteVerified":false,"liveVideoVerified":false});
        if !execute {
            return Ok(report);
        }
        // Check that the local registry still declares this source before
        // submitting exactly that stream key. Never accept an arbitrary URL.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(DEADLINE_SECS);
        let status = self.inspect(Some(alias)).await?;
        let item = &status["items"][0];
        if item["registered"] != true || item["status"] == "unknown" {
            report["status"] = item["status"].clone();
            report["complete"] = json!(false);
            return Ok(report);
        }
        let client = local_client()?;
        let mut measurements = vec![];
        let mut intervals = vec![];
        let mut previous: Option<Sample> = None;
        let mut last = None;
        let mut repeated = 0;
        let mut slow = 0;
        let mut error = None;
        for i in 0..FRAMES {
            if i != 0 {
                let wait = Duration::from_millis(PAUSE_MS);
                if tokio::time::Instant::now() + wait >= deadline {
                    error = Some("timeout");
                    break;
                }
                tokio::time::sleep(wait).await;
            }
            let start = tokio::time::Instant::now();
            if start >= deadline {
                error = Some("timeout");
                break;
            }
            report["framesRequested"] = json!(i + 1);
            let sample = match tokio::time::timeout_at(deadline, self.sample(&client, b)).await {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => {
                    error = Some(e);
                    break;
                }
                Err(_) => {
                    error = Some("timeout");
                    break;
                }
            };
            let done = tokio::time::Instant::now();
            let ms = done.duration_since(start).as_millis() as u64;
            if let Some(prior) = last {
                intervals.push(done.duration_since(prior).as_millis() as u64)
            }
            last = Some(done);
            if let Some(p) = previous.as_ref() {
                if p.width == sample.width
                    && p.height == sample.height
                    && p.fingerprint.as_ref() == sample.fingerprint.as_ref()
                {
                    repeated += 1
                }
            } else {
                report["firstFrameMs"] = json!(ms)
            }
            if ms > SLOW_MS {
                slow += 1
            }
            measurements.push(json!({"width":sample.width,"height":sample.height,"bytes":sample.bytes,"elapsedMs":ms}));
            previous = Some(sample);
        }
        report["framesVerified"] = json!(measurements.len());
        report["complete"] = json!(measurements.len() == FRAMES);
        report["status"] = json!(if let Some(e) = error {
            e
        } else if slow > 0 {
            "slow"
        } else if repeated == FRAMES - 1 {
            "unchanged"
        } else {
            "sampled"
        });
        report["slowResponses"] = json!(slow);
        report["sameLumaPairs"] = json!(repeated);
        report["deliveryIntervalsMs"] = json!(intervals);
        report["samples"] = Value::Array(measurements);
        Ok(report)
    }
}
#[derive(Debug, PartialEq)]
enum Request<'a> {
    Streams(Option<&'a str>),
    Probe(&'a str, bool),
}
fn parse(args: &[String]) -> Result<Request<'_>> {
    let words = args
        .iter()
        .map(String::as_str)
        .filter(|s| *s != "--json")
        .collect::<Vec<_>>();
    match words.as_slice() {
        ["camera", "streams"] => Ok(Request::Streams(None)),
        ["camera", "streams", s] if label(s) => Ok(Request::Streams(Some(s))),
        ["camera", "probe", s] | ["camera", "probe", s, "--dry-run"] if label(s) => {
            Ok(Request::Probe(s, false))
        }
        ["camera", "probe", s, "--execute"] if label(s) => Ok(Request::Probe(s, true)),
        _ => Err(USAGE.into()),
    }
}
pub(crate) fn run(args: &[String]) -> Result<Value> {
    let request = parse(args)?;
    let file = std::env::var_os("MIJIA_STREAM_FILE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or(INVALID)?;
    #[cfg(windows)]
    if !matches!(file.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)|std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(INVALID.into());
    }
    let raw = read_private(&file).map_err(|_| INVALID)?;
    let cfg = Endpoint::parse(&raw)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| UNAVAILABLE)?;
    let report = match request {
        Request::Streams(filter) => rt.block_on(cfg.inspect(filter)),
        Request::Probe(alias, execute) => rt.block_on(cfg.probe(alias, execute)),
    };
    rt.shutdown_timeout(Duration::from_millis(200));
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    fn jpeg() -> Vec<u8> {
        // Synthetic 16 x 16 gray frame encoded once with FFmpeg's MJPEG encoder.
        STANDARD
            .decode(concat!(
                "/9j/4AAQSkZJRgABAgAAAQABAAD//gAPTGF2YzYzLjEuMTAyAP/bAEMACAQEBAQE",
                "BQUFBQUFBgYGBgYGBgYGBgYGBgcHBwgICAcHBwYGBwcICAgICQkJCAgICAkJCgoK",
                "DAwLCw4ODhERFP/EAEoAAQAAAAAAAAAAAAAAAAAAAAABAQAAAAAAAAAAAAAAAAAAAAAQ",
                "AQAAAAAAAAAAAAAAAAAAAAARAQAAAAAAAAAAAAAAAAAAAAD/wAARCAAQABADASIAA",
                "hEAAxEA/9oADAMBAAIRAxEAPwAAD//Z"
            ))
            .unwrap()
    }

    fn cfg() -> Value {
        json!({"host":"127.0.0.1","port":1984,"streams":[{"alias":"Entry","stream":"private_alias"},{"alias":"Study","stream":"office"}]})
    }
    #[test]
    fn rejects_urls_remote_credentials_and_ambiguous_bindings() {
        for host in [
            "example.invalid",
            "169.254.169.254",
            "192.168.1.255",
            "127.0.0.2",
            "255.255.255.255",
        ] {
            let mut c = cfg();
            c["host"] = json!(host);
            assert!(Endpoint::parse(c.to_string().as_bytes()).is_err())
        }
        let mut c = cfg();
        c["host"] = json!("10.0.0.4");
        c["basic"] = json!({"username":"example","password":"fixture"});
        assert!(Endpoint::parse(c.to_string().as_bytes()).is_err());
        let mut c = cfg();
        c["streams"][0]["alias"] = json!("STUDY");
        assert!(Endpoint::parse(c.to_string().as_bytes()).is_err());
    }
    #[tokio::test]
    async fn reads_only_the_list_and_discards_sensitive_metadata() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mut c = cfg();
        c["port"] = json!(listener.local_addr().unwrap().port());
        let cfg = Endpoint::parse(c.to_string().as_bytes()).unwrap();
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut msg = vec![0; 2048];
            let n = socket.read(&mut msg).await.unwrap();
            assert!(msg[..n].starts_with(b"GET /api/streams HTTP/1.1"));
            let body=json!({"private_alias":{"producers":[{"url":"rtsp://private-host/path","medias":["video"]}],"consumers":[{"remote_addr":"private-host"}]},"unrelated":{"producers":[]}}).to_string();
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap()
        });
        let v = cfg.inspect(None).await.unwrap();
        peer.await.unwrap();
        assert_eq!(v["items"][0]["status"], "upstream_reported");
        assert_eq!(v["missing"], 1);
        assert_eq!(v["framesVerified"], false);
        for text in ["private_alias", "private-host", "unrelated", "rtsp"] {
            assert!(!v.to_string().contains(text))
        }
        assert!(cfg.inspect(Some("not-enrolled")).await.is_err());
    }

    async fn fixture() -> (Endpoint, tokio::net::TcpListener) {
        let server = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let mut c = cfg();
        c["port"] = json!(server.local_addr().unwrap().port());
        (Endpoint::parse(c.to_string().as_bytes()).unwrap(), server)
    }
    async fn reply(server: &tokio::net::TcpListener, expected: &str, headers: &str, body: &[u8]) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut socket, _) = server.accept().await.unwrap();
        let mut headers_in = Vec::new();
        while !headers_in.ends_with(b"\r\n\r\n") {
            assert!(headers_in.len() < 4096);
            headers_in.push(socket.read_u8().await.unwrap())
        }
        assert!(headers_in.starts_with(format!("GET {expected} HTTP/1.1\r\n").as_bytes()));
        let mut response = format!("HTTP/1.1 {headers}\r\nConnection: close\r\n\r\n").into_bytes();
        response.extend_from_slice(body);
        socket.write_all(&response).await.unwrap()
    }
    async fn listed(server: &tokio::net::TcpListener) {
        let body = br#"{"private_alias":{"producers":[],"consumers":[]}}"#;
        reply(
            server,
            "/api/streams",
            &format!("200 OK\r\nContent-Length: {}", body.len()),
            body,
        )
        .await;
    }
    const FRAME_PATH: &str = "/api/frame.jpeg?src=private_alias";
    #[tokio::test]
    async fn preview_never_contacts_the_endpoint_and_media_is_opt_in() {
        let request = |s: &str| s.split(' ').map(str::to_string).collect::<Vec<_>>();
        assert_eq!(
            parse(&request("camera probe Entry")).unwrap(),
            Request::Probe("Entry", false)
        );
        assert_eq!(
            parse(&request("camera probe Entry --execute --json")).unwrap(),
            Request::Probe("Entry", true)
        );
        for arg in [
            "camera probe",
            "camera probe --execute",
            "camera streams Entry --execute",
            "camera probe Entry --dry-run --execute",
            "camera probe http://invalid",
        ] {
            assert!(parse(&request(arg)).is_err())
        }
        let (cfg, server) = fixture().await;
        let v = cfg.probe("Entry", false).await.unwrap();
        assert_eq!(v["status"], "preview");
        assert_eq!(v["framesRequested"], 0);
        assert!(cfg.probe("private_alias", true).await.is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(50), server.accept())
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn samples_bounded_frames_never_publish_content_or_claim_a_freeze() {
        let (cfg, server) = fixture().await;
        let task = tokio::spawn(async move {
            listed(&server).await;
            let data = jpeg();
            for _ in 0..FRAMES {
                reply(
                    &server,
                    FRAME_PATH,
                    &format!(
                        "200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}",
                        data.len()
                    ),
                    &data,
                )
                .await;
            }
        });
        let v = cfg.probe("Entry", true).await.unwrap();
        assert_eq!(v["status"], "unchanged", "{v}");
        assert_eq!(v["framesVerified"], 3);
        assert_eq!(v["samples"][0]["width"], 16);
        assert_eq!(v["sameLumaPairs"], 2);
        assert_eq!(v["liveVideoVerified"], false);
        assert!(v["firstFrameMs"].is_number());
        assert_eq!(v["deliveryIntervalsMs"].as_array().unwrap().len(), 2);
        for private in [
            "/9j/",
            "127.0.0.1",
            "private_alias",
            "frame.jpeg",
            "fingerprint",
            "http:",
        ] {
            assert!(!v.to_string().contains(private));
        }
        task.await.unwrap();
    }
    #[tokio::test]
    async fn rejects_redirects_oversized_and_corrupt_images_without_retry() {
        for (headers, status) in [
            (
                "302 Found\r\nLocation: /secret\r\nContent-Length: 0",
                "frame_unavailable",
            ),
            (
                "200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: 4194305",
                "too_large",
            ),
            (
                "200 OK\r\nContent-Type: text/html\r\nContent-Length: 0",
                "unexpected_media",
            ),
            (
                "200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: 0",
                "invalid_frame",
            ),
        ] {
            let (cfg, server) = fixture().await;
            let task = tokio::spawn(async move {
                listed(&server).await;
                reply(&server, FRAME_PATH, headers, &[]).await;
            });
            let v = cfg.probe("Entry", true).await.unwrap();
            assert_eq!(v["status"], status);
            assert_eq!(v["framesRequested"], 1);
            assert_eq!(v["complete"], false);
            task.await.unwrap()
        }
    }
}
