//! One authenticated LAN session for 3 Pro calibration. Wire format adapted
//! from AlexxIT/go2rtc v1.9.14, pkg/xiaomi/{miss,miss/cs2,crypto}.
//!
//! MIT License
//!
//! Copyright (c) 2022 Alexey Khit
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use chacha20::{
    ChaCha20,
    cipher::{KeyIvInit, StreamCipher, consts::U10},
};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    time::{Instant, interval, sleep_until, timeout, timeout_at},
};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, Zeroizing};

const DISCOVERY: &str = "摄像机未完成局域网 TCP 握手";
const LOGIN: &str = "摄像机登录未通过";
const FRAME: &str = "摄像机登录响应格式异常";
const UNKNOWN: &str = "校准发送结果不确定，请核对画面，勿自动重发";
const HEADER: usize = 24;
const MAX_FRAME: usize = 4096;
const PING: [u8; 12] = [0, 4, 0x68, 0, 0, 0, 0, 0, 0xf1, 0xe0, 0, 0];
const PONG: [u8; 12] = [0, 4, 0x68, 0, 0, 0, 0, 0, 0xf1, 0xe1, 0, 0];

pub(super) struct Session {
    stream: TcpStream,
    key: Zeroizing<[u8; 32]>,
}

pub(super) async fn connect(
    ip: Ipv4Addr,
    client_secret: StaticSecret,
    client_public: &str,
    device_public: &str,
    sign: &str,
) -> Result<Session, &'static str> {
    // The caller has already matched this IP to the authorized camera.
    if !ip.is_private() {
        return Err("摄像机地址不在私有局域网范围内");
    }
    let key = session_key(client_secret, client_public, device_public)?;
    let request = login_frame(client_public, sign)?;
    let peer = timeout(Duration::from_secs(5), discover(ip))
        .await
        .map_err(|_| DISCOVERY)??;
    let mut stream = timeout(Duration::from_secs(3), TcpStream::connect(peer))
        .await
        .map_err(|_| DISCOVERY)?
        .map_err(|_| DISCOVERY)?;
    timeout(Duration::from_secs(5), login(&mut stream, &request))
        .await
        .map_err(|_| LOGIN)??;
    Ok(Session { stream, key })
}

fn session_key(
    secret: StaticSecret,
    client: &str,
    device: &str,
) -> Result<Zeroizing<[u8; 32]>, &'static str> {
    let mut local = [0; 32];
    let mut remote = [0; 32];
    hex::decode_to_slice(client, &mut local).map_err(|_| LOGIN)?;
    hex::decode_to_slice(device, &mut remote).map_err(|_| LOGIN)?;
    if PublicKey::from(&secret).as_bytes() != &local {
        return Err(LOGIN);
    }
    let shared = secret.diffie_hellman(&PublicKey::from(remote));
    if !shared.was_contributory() {
        return Err(LOGIN);
    }
    // NaCl box.Precompute uses HSalsa20 on the X25519 output.
    let mut material = salsa20::hsalsa::<U10>(shared.as_bytes().into(), &Default::default());
    let mut key = Zeroizing::new([0; 32]);
    key.copy_from_slice(&material);
    material[..].zeroize();
    Ok(key)
}

async fn discover(ip: Ipv4Addr) -> Result<SocketAddr, &'static str> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .await
        .map_err(|_| DISCOVERY)?;
    let mut peer = SocketAddr::from((ip, 32108));
    let mut request = vec![0xf1, 0x30, 0, 0];
    let mut buf = [0; 1200];
    // Only discovery is repeated. Follow port changes on the same IP only.
    for expected in [0x41, 0x43] {
        let mut tick = interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    socket.send_to(&request, peer).await.map_err(|_| DISCOVERY)?;
                }
                result = socket.recv_from(&mut buf) => {
                    let (n, source) = result.map_err(|_| DISCOVERY)?;
                    if source.ip() != ip || source.port() == 0 || n < 16 || buf[..2] != [0xf1, expected] {
                        continue;
                    }
                    peer = source;
                    if expected == 0x41 {
                        request = buf[..n].to_vec();
                    }
                    break;
                }
            }
        }
    }
    Ok(peer)
}

#[derive(Serialize)]
struct Login<'a> {
    public_key: &'a str,
    sign: &'a str,
    uuid: &'static str,
    support_encrypt: u8,
}

fn login_frame(client: &str, sign: &str) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    if sign.trim().is_empty() || sign.len() > 1024 {
        return Err(LOGIN);
    }
    let mut frame = Zeroizing::new(Vec::with_capacity(MAX_FRAME));
    frame.resize(HEADER, 0);
    serde_json::to_writer(
        &mut *frame,
        &Login {
            public_key: client,
            sign,
            uuid: "",
            support_encrypt: 0,
        },
    )
    .map_err(|_| LOGIN)?;
    if frame.len() > MAX_FRAME {
        return Err(LOGIN);
    }
    Step::Login.header(&mut frame);
    Ok(frame)
}

enum Step {
    Login,
    Calibration,
}

impl Step {
    fn header(self, frame: &mut [u8]) {
        // CS2 TCP prefix, DRW channel zero, then a length-prefixed MISS command.
        let (seq, command): (u16, u32) = match self {
            Self::Login => (0, 0x100),
            Self::Calibration => (1, 0x1001),
        };
        let n = frame.len() as u16;
        frame[..2].copy_from_slice(&(n - 8).to_be_bytes());
        frame[2] = 0x68;
        frame[8..10].copy_from_slice(&[0xf1, 0xd0]);
        frame[10..12].copy_from_slice(&(n - 12).to_be_bytes());
        frame[12] = 0xd1;
        frame[14..16].copy_from_slice(&seq.to_be_bytes());
        frame[16..20].copy_from_slice(&u32::from(n - 20).to_be_bytes());
        frame[20..24].copy_from_slice(&command.to_be_bytes());
    }
}

async fn read_frame(
    stream: &mut (impl AsyncRead + Unpin),
    buf: &mut [u8; MAX_FRAME],
) -> Result<usize, &'static str> {
    let mut prefix = [0; 8];
    stream.read_exact(&mut prefix).await.map_err(|_| FRAME)?;
    let n = usize::from(u16::from_be_bytes([prefix[0], prefix[1]]));
    if prefix[2] != 0x68 || !(4..=MAX_FRAME).contains(&n) {
        return Err(FRAME);
    }
    stream.read_exact(&mut buf[..n]).await.map_err(|_| FRAME)?;
    if buf[0] != 0xf1 || usize::from(u16::from_be_bytes([buf[2], buf[3]])) != n - 4 {
        return Err(FRAME);
    }
    Ok(n)
}

async fn login(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    request: &[u8],
) -> Result<(), &'static str> {
    #[derive(Deserialize)]
    struct Reply<'a> {
        result: &'a str,
    }

    stream.write_all(request).await.map_err(|_| LOGIN)?;
    let mut buf = Zeroizing::new([0; MAX_FRAME]);
    let mut reply = Zeroizing::new(Vec::with_capacity(MAX_FRAME));
    // The login reply may span several DRW frames. Bound both frames and bytes.
    for _ in 0..32 {
        let n = read_frame(stream, &mut buf).await?;
        match buf[1] {
            0xe0 => stream.write_all(&PONG).await.map_err(|_| LOGIN)?,
            0xe1 | 0x43 => continue,
            0xd0 if n >= 8 && buf[4..6] == [0xd1, 0] => {
                if reply.len() + n - 8 > MAX_FRAME {
                    return Err(FRAME);
                }
                reply.extend_from_slice(&buf[8..n]);
                if reply.len() < 4 {
                    continue;
                }
                let len = u32::from_be_bytes(reply[..4].try_into().map_err(|_| FRAME)?) as usize;
                if !(4..=MAX_FRAME - 4).contains(&len) {
                    return Err(FRAME);
                }
                if reply.len() < 4 + len {
                    continue;
                }
                // Some MISS firmware returns the response ID in little endian.
                if reply[4..8] != 0x101_u32.to_be_bytes() && reply[4..8] != 0x101_u32.to_le_bytes()
                {
                    return Err(FRAME);
                }
                let json = &reply[8..4 + len];
                let json = json.strip_suffix(&[0]).unwrap_or(json);
                let auth: Reply<'_> = serde_json::from_slice(json).map_err(|_| FRAME)?;
                if auth.result != "success" {
                    return Err(LOGIN);
                }
                stream.write_all(&PING).await.map_err(|_| LOGIN)?;
                return Ok(());
            }
            _ => return Err(FRAME),
        }
    }
    Err(FRAME)
}

impl Session {
    /// Consume the session even on an ambiguous write. Success means sent only.
    pub(super) async fn calibrate(mut self) -> Result<(), &'static str> {
        send_once(&mut self.stream, &self.key).await
    }
}

async fn send_once(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    key: &[u8; 32],
) -> Result<(), &'static str> {
    const CALIBRATE: &[u8] = b"\x00\x00\x01\x12{\"operation\":5}";
    let mut frame = [0; HEADER + 8 + CALIBRATE.len()];
    Step::Calibration.header(&mut frame);
    let mut nonce = [0; 12];
    OsRng
        .try_fill_bytes(&mut nonce[4..])
        .map_err(|_| "摄像机随机数生成失败")?;
    frame[HEADER..HEADER + 8].copy_from_slice(&nonce[4..]);
    frame[HEADER + 8..].copy_from_slice(CALIBRATE);
    ChaCha20::new(key.into(), (&nonce).into()).apply_keystream(&mut frame[HEADER + 8..]);
    timeout(Duration::from_secs(3), stream.write_all(&frame))
        .await
        .map_err(|_| UNKNOWN)?
        .map_err(|_| UNKNOWN)?;

    // Allow the camera to consume the request before closing. Drain responses
    // without treating them as proof of movement or replaying a failed write.
    let until = Instant::now() + Duration::from_millis(1200);
    let _ = timeout_at(until, async {
        let mut buf = Zeroizing::new([0; MAX_FRAME]);
        while read_frame(stream, &mut buf).await.is_ok() {
            if buf[1] == 0xe0 && stream.write_all(&PONG).await.is_err() {
                break;
            }
        }
    })
    .await;
    sleep_until(until).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nacl_box_interop_and_invalid_peer() {
        // Public NaCl test vectors. None of these values are installation data.
        let mut bytes = [0; 32];
        hex::decode_to_slice(
            "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a",
            &mut bytes,
        )
        .unwrap();
        let local = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
        let peer = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";
        let key = session_key(StaticSecret::from(bytes), local, peer).unwrap();
        assert_eq!(
            hex::encode(&key[..]),
            "1b27556473e985d462cd51197a9a46c76009549eac6474f206c4ee0844f68389"
        );
        assert!(session_key(StaticSecret::from(bytes), local, &"00".repeat(32)).is_err());
        assert!(session_key(StaticSecret::from(bytes), peer, local).is_err());
    }

    fn fragment(data: &[u8]) -> Vec<u8> {
        let size = data.len() as u8;
        let mut frame = vec![
            0,
            size + 8,
            0x68,
            0,
            0,
            0,
            0,
            0,
            0xf1,
            0xd0,
            0,
            size + 4,
            0xd1,
            0,
            0,
            0,
        ];
        frame.extend_from_slice(data);
        frame
    }

    #[tokio::test]
    async fn fragmented_login_with_ping_sends_no_operation() {
        let (mut client, mut peer) = tokio::io::duplex(1024);
        let request = login_frame("example", "synthetic").unwrap();
        assert_eq!(&request[12..16], &[0xd1, 0, 0, 0]);
        assert_eq!(&request[20..24], &[0, 0, 1, 0]);
        assert_eq!(
            &request[24..],
            br#"{"public_key":"example","sign":"synthetic","uuid":"","support_encrypt":0}"#
        );
        let reply = b"\x00\x00\x00\x18\x00\x00\x01\x01{\"result\":\"success\"}";
        peer.write_all(&fragment(&reply[..3])).await.unwrap();
        peer.write_all(&PING).await.unwrap();
        peer.write_all(&fragment(&reply[3..])).await.unwrap();
        peer.shutdown().await.unwrap();
        login(&mut client, &request).await.unwrap();
        drop(client);
        let mut sent = Vec::new();
        peer.read_to_end(&mut sent).await.unwrap();
        assert_eq!(&sent[..request.len()], &request[..]);
        assert_eq!(&sent[request.len()..], [PONG, PING].concat());
    }

    #[tokio::test]
    async fn reject_denied_or_malformed_login_without_echoing_payload() {
        for (bytes, error) in [
            (
                fragment(b"\0\0\0\x17\0\0\x01\x01{\"result\":\"denied\"}"),
                LOGIN,
            ),
            (
                fragment(b"\0\0\0\x18\0\0\x01\x12{\"result\":\"success\"}"),
                FRAME,
            ),
            (fragment(b"\xff\xff\xff\xff"), FRAME),
            (vec![0, 3, 0x68, 0, 0, 0, 0, 0], FRAME),
        ] {
            let (mut client, mut peer) = tokio::io::duplex(1024);
            peer.write_all(&bytes).await.unwrap();
            peer.shutdown().await.unwrap();
            let request = login_frame("example", "synthetic").unwrap();
            assert_eq!(login(&mut client, &request).await, Err(error));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn one_encrypted_calibration_and_grace_period_without_ack() {
        let (mut client, mut peer) = tokio::io::duplex(1024);
        let start = Instant::now();
        let key = [7; 32];
        send_once(&mut client, &key).await.unwrap();
        assert!(start.elapsed() >= Duration::from_millis(1200));
        drop(client);
        let mut sent = Vec::new();
        peer.read_to_end(&mut sent).await.unwrap();
        assert_eq!(sent.len(), 51);
        assert_eq!(
            &sent[..24],
            &[
                0, 43, 0x68, 0, 0, 0, 0, 0, 0xf1, 0xd0, 0, 39, 0xd1, 0, 0, 1, 0, 0, 0, 31, 0, 0,
                0x10, 1
            ]
        );
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&sent[24..32]);
        ChaCha20::new((&key).into(), (&nonce).into()).apply_keystream(&mut sent[32..]);
        assert_eq!(&sent[32..], b"\x00\x00\x01\x12{\"operation\":5}");
    }

    #[tokio::test(start_paused = true)]
    async fn ambiguous_partial_write_stops_at_deadline() {
        let (mut client, mut peer) = tokio::io::duplex(9);
        assert_eq!(send_once(&mut client, &[7; 32]).await, Err(UNKNOWN));
        drop(client);
        let mut sent = Vec::new();
        peer.read_to_end(&mut sent).await.unwrap();
        assert_eq!(sent.len(), 9);
    }
}
