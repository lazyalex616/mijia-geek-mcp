//! Read one JPEG from an operator-configured, local go2rtc stream.
//! No per-call URL, stream, credentials, or transcoding parameters.

use std::{net::Ipv4Addr, time::Duration};

use reqwest::{
    Client, StatusCode, Url,
    header::{ACCEPT, ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE},
    redirect::Policy,
};

const INVALID: &str = "invalid local camera frame endpoint";
const UNAVAILABLE: &str = "camera frame unavailable";
const BAD_IMAGE: &str = "invalid camera JPEG";
const TOO_LARGE: &str = "camera frame exceeds size limit";
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_EDGE: usize = 8192;
const MAX_PIXELS: usize = 16 * 1024 * 1024;

#[derive(Clone)]
pub struct FrameSource {
    client: Client,
    url: Url,
}

impl FrameSource {
    pub fn new(endpoint: &str) -> Result<Self, &'static str> {
        let url = endpoint_url(endpoint)?;
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| UNAVAILABLE)?;
        Ok(Self { client, url })
    }

    /// Fetch exactly one frame. The caller must fully decode it before use.
    pub async fn capture(&self) -> Result<Vec<u8>, &'static str> {
        let mut response = self
            .client
            .get(self.url.clone())
            .header(ACCEPT, "image/jpeg")
            .header(ACCEPT_ENCODING, "identity")
            .header(CACHE_CONTROL, "no-cache")
            .send()
            .await
            .map_err(|_| UNAVAILABLE)?;
        if response.status() != StatusCode::OK {
            return Err(UNAVAILABLE);
        }
        let headers = response.headers();
        let mut types = headers.get_all(CONTENT_TYPE).iter();
        if !types
            .next()
            .is_some_and(|h| h.as_bytes().eq_ignore_ascii_case(b"image/jpeg"))
            || types.next().is_some()
            || headers
                .get_all(CONTENT_ENCODING)
                .iter()
                .any(|h| !h.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return Err(BAD_IMAGE);
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_BYTES as u64)
        {
            return Err(TOO_LARGE);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| UNAVAILABLE)? {
            if chunk.len() > MAX_BYTES - bytes.len() {
                return Err(TOO_LARGE);
            }
            bytes.extend_from_slice(&chunk);
        }
        check_jpeg(&bytes)?;
        Ok(bytes)
    }
}

fn endpoint_url(endpoint: &str) -> Result<Url, &'static str> {
    // Validate the literal input before URL normalization. This rejects path
    // traversal, userinfo (even empty), numeric host aliases, and query escapes.
    let target = endpoint
        .strip_prefix("http://")
        .or_else(|| endpoint.strip_prefix("https://"))
        .ok_or(INVALID)?;
    let (authority, source) = target.split_once("/api/frame.jpeg?src=").ok_or(INVALID)?;
    if !(1..=128).contains(&source.len())
        || !source
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        || !source.bytes().any(|b| b.is_ascii_alphanumeric())
    {
        return Err(INVALID);
    }
    let host = match authority.split_once(':') {
        Some((host, port)) => {
            if !port.bytes().all(|b| b.is_ascii_digit())
                || !port.parse::<u16>().is_ok_and(|n| n != 0)
            {
                return Err(INVALID);
            }
            host
        }
        None => authority,
    };
    let ip: Ipv4Addr = host.parse().map_err(|_| INVALID)?;
    if !ip.is_loopback() && !ip.is_private() {
        return Err(INVALID);
    }
    Url::parse(endpoint).map_err(|_| INVALID)
}

// Bound dimensions before the downstream decoder allocates pixels. Walk
// segments by their declared lengths, never by searching inside metadata.
fn check_jpeg(bytes: &[u8]) -> Result<(), &'static str> {
    let mut rest = bytes.strip_prefix(&[0xff, 0xd8]).ok_or(BAD_IMAGE)?;
    let mut components = 0;
    let mut quantization = false;
    let mut huffman = false;
    let mut scanned = false;
    while let Some(mut markers) = rest.strip_prefix(&[0xff]) {
        while let Some(next) = markers.strip_prefix(&[0xff]) {
            markers = next;
        }
        let (&marker, segment) = markers.split_first().ok_or(BAD_IMAGE)?;
        if marker == 0xd9 && scanned && segment.is_empty() {
            return Ok(());
        }
        let (size, _) = segment.split_first_chunk::<2>().ok_or(BAD_IMAGE)?;
        let len = usize::from(u16::from_be_bytes(*size));
        let (segment, next) = segment.split_at_checked(len).ok_or(BAD_IMAGE)?;
        let payload = segment.get(2..).ok_or(BAD_IMAGE)?;
        rest = next;
        match marker {
            0xe0..=0xef | 0xfe => {}         // APPn or COM
            0xdd if payload.len() == 2 => {} // restart interval
            0xdb if payload.len() >= 65 => quantization = true,
            0xc4 if payload.len() >= 18 => huffman = true,
            0xc0..=0xc2 if components == 0 => {
                let [8, h1, h2, w1, w2, count, descriptors @ ..] = payload else {
                    return Err(BAD_IMAGE);
                };
                let h = usize::from(u16::from_be_bytes([*h1, *h2]));
                let w = usize::from(u16::from_be_bytes([*w1, *w2]));
                components = usize::from(*count);
                if w == 0
                    || h == 0
                    || !matches!(components, 1 | 3 | 4)
                    || descriptors.len() != 3 * components
                {
                    return Err(BAD_IMAGE);
                }
                if w > MAX_EDGE || h > MAX_EDGE || w * h > MAX_PIXELS {
                    return Err(TOO_LARGE);
                }
            }
            0xda if quantization && huffman => {
                let count = usize::from(*payload.first().ok_or(BAD_IMAGE)?);
                if !(1..=components).contains(&count) || payload.len() != 4 + 2 * count {
                    return Err(BAD_IMAGE);
                }
                rest = after_scan(rest)?;
                scanned = true;
            }
            _ => return Err(BAD_IMAGE),
        }
    }
    Err(BAD_IMAGE)
}

// Within JPEG scan data 0xff00 is an escaped byte and RSTn is not the end.
fn after_scan(mut data: &[u8]) -> Result<&[u8], &'static str> {
    let mut nonempty = false;
    while let Some(n) = data.iter().position(|&b| b == 0xff) {
        nonempty |= n > 0;
        data = &data[n..];
        match data.get(1) {
            Some(0x00) => nonempty = true,
            Some(0xd0..=0xd7) => {}
            Some(_) if nonempty => return Ok(data),
            _ => return Err(BAD_IMAGE),
        }
        data = &data[2..];
    }
    Err(BAD_IMAGE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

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

    #[test]
    fn accepts_only_one_local_ipv4_stream() {
        for good in [
            "http://127.0.0.1:1984/api/frame.jpeg?src=demo",
            "http://10.0.0.1/api/frame.jpeg?src=room_1",
            "https://192.168.1.2:443/api/frame.jpeg?src=room.2",
            "https://172.31.0.4:8888/api/frame.jpeg?src=room-west",
        ] {
            assert!(endpoint_url(good).is_ok());
        }
        for bad in [
            "http://example.com",
            "http://localhost",
            "http://[::1]",
            "http://0.0.0.0",
            "http://127.1",
            "http://2130706433",
            "http://8.8.8.8",
            "http://169.254.169.254",
            "http://172.32.0.1",
            "http://user@10.0.0.1",
            "http://@10.0.0.1",
            "http://10.0.0.1:0",
            "http://127.0.0.1:65536",
            "http://127.0.0.1/other/..",
            "ftp://10.0.0.1",
        ] {
            assert_eq!(
                endpoint_url(&format!("{bad}/api/frame.jpeg?src=demo")),
                Err(INVALID)
            );
        }
        for suffix in [
            "/api/streams?src=demo",
            "/api/frame.jpeg",
            "/api/frame.jpeg?src=",
            "/api/frame.jpeg?src=foo&src=bar",
            "/api/frame.jpeg?src=foo&rotate=90",
            "/api/frame.jpeg?src=demo#extra",
            "/api/frame.jpeg?src=rtsp://camera",
            "/api/frame.jpeg?src=foo%26bar",
            "/api/frame.jpeg?src=foo\n",
            "/api/frame.jpeg?src=../demo",
            "/api/frame.jpeg?src=demo+1",
        ] {
            assert_eq!(
                endpoint_url(&format!("http://127.0.0.1:1984{suffix}")),
                Err(INVALID)
            );
        }
    }

    #[test]
    fn checks_frame_structure_and_bounds_before_decoding() {
        let valid = jpeg();
        assert_eq!(check_jpeg(&valid), Ok(()));
        for end in 0..valid.len() {
            assert_eq!(check_jpeg(&valid[..end]), Err(BAD_IMAGE));
        }
        assert_eq!(check_jpeg(b"\xff\xd8not an image\xff\xd9"), Err(BAD_IMAGE));
        assert_eq!(check_jpeg(b"\xff\xd8\xff\xd9"), Err(BAD_IMAGE));
        let mut frame = valid.clone();
        frame.push(0);
        assert_eq!(check_jpeg(&frame), Err(BAD_IMAGE));
        frame = valid;
        let sof = frame.windows(2).position(|b| b == [0xff, 0xc0]).unwrap();
        frame[sof + 5..sof + 9].copy_from_slice(&[0x20, 0, 0x20, 0]);
        assert_eq!(check_jpeg(&frame), Err(TOO_LARGE));
        frame[sof + 5..sof + 9].fill(0);
        assert_eq!(check_jpeg(&frame), Err(BAD_IMAGE));
        frame[4..6].fill(0xff);
        assert_eq!(check_jpeg(&frame), Err(BAD_IMAGE));
        assert_eq!(after_scan(b"\xff\0\xff\xd0\xff\xd9"), Ok(&b"\xff\xd9"[..]));
    }

    // Use only a disposable listener on an OS-assigned loopback port.
    async fn capture_response(headers: &str, payload: Vec<u8>) -> Result<Vec<u8>, &'static str> {
        let peer = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = peer.local_addr().unwrap();
        let source = FrameSource::new(&format!("http://{addr}/api/frame.jpeg?src=demo")).unwrap();
        let serve = async {
            let (mut stream, _) = peer.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert!(request.len() < 2048);
                request.push(stream.read_u8().await.unwrap());
            }
            assert!(request.starts_with(b"GET /api/frame.jpeg?src=demo HTTP/1.1\r\n"));
            let head = format!("HTTP/1.1 {headers}\r\nConnection: close\r\n\r\n");
            stream.write_all(head.as_bytes()).await.unwrap();
            // A size-limit rejection can close the client mid-response.
            let _ = stream.write_all(&payload).await;
        };
        let ((), result) = tokio::join!(serve, source.capture());
        result
    }

    #[tokio::test]
    async fn returns_only_unmodified_jpeg_bytes() {
        let bytes = jpeg();
        let headers = format!(
            "200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}",
            bytes.len()
        );
        assert_eq!(
            capture_response(&headers, bytes.clone()).await.unwrap(),
            bytes
        );
        assert_eq!(
            capture_response("200 OK\r\nContent-Type: text/plain", jpeg()).await,
            Err(BAD_IMAGE)
        );
        assert_eq!(
            capture_response("200 OK\r\nContent-Type: image/jpeg", b"not JPEG".to_vec()).await,
            Err(BAD_IMAGE)
        );
        assert_eq!(
            capture_response("302 Found\r\nLocation: /other", vec![]).await,
            Err(UNAVAILABLE)
        );
    }

    #[tokio::test]
    async fn refuses_large_frames_with_or_without_declared_size() {
        let head = "200 OK\r\nContent-Type: image/jpeg";
        let length = MAX_BYTES + 1;
        let declared = format!("{head}\r\nContent-Length: {length}");
        assert_eq!(capture_response(&declared, vec![]).await, Err(TOO_LARGE));
        assert_eq!(
            capture_response(head, vec![0; length]).await,
            Err(TOO_LARGE)
        );
    }
}
