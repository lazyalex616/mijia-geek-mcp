//! Optional paired connection to the authorized local hub session.
//! Only this adapter knows the paired endpoint. No token, certificate, endpoint
//! or IPC command can be supplied through the public property tools.
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use mijia_service::{
    Error, Result,
    control::{Address, Command},
    ports::{HubIdentity, Operation},
    telemetry::Reader,
};
use rand_core::{OsRng, RngCore};
use reqwest::{Client, redirect::Policy};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    net::Ipv4Addr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const REQUEST: &[u8] = b"mijia-reader-v1";
const CONTROL: &[u8] = b"mijia-control-v1";
const LIMIT: usize = 2 * 1024 * 1024;
const INVALID: Error = Error::Invalid("private reader configuration");
const FAILURE: Error = Error::Unavailable("local property reader");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config<'a> {
    host: Ipv4Addr,
    port: u16,
    request_key: &'a str,
    reply_key: &'a str,
    hub_did: &'a str,
    control_key: Option<&'a str>,
    #[serde(default)]
    controls: Vec<Address>,
}
pub struct LocalReader {
    host: String,
    client: Client,
    identity: HubIdentity,
    request: Zeroizing<[u8; 32]>,
    reply: Zeroizing<[u8; 32]>,
    control: Option<Zeroizing<[u8; 32]>>,
    controls: HashSet<Address>,
}

fn cipher(key: &[u8; 32]) -> Aes256Gcm {
    Aes256Gcm::new(key.into())
}

pub(crate) fn identity(trusted: &str) -> HubIdentity {
    let mut hash = Sha256::new();
    hash.update(b"mijia-geek-mcp/hub/v1\0");
    hash.update(crate::transport::MODEL.as_bytes());
    hash.update([0]);
    hash.update(trusted.as_bytes());
    HubIdentity(hash.finalize().into())
}

impl LocalReader {
    pub fn new(raw: &[u8], trusted: &str) -> Result<Self> {
        let options: Config<'_> = serde_json::from_slice(raw).map_err(|_| INVALID)?;
        if !options.host.is_private()
            || options.port == 0
            || options.hub_did != trusted
            || trusted.is_empty()
            || !trusted.bytes().all(|n| n.is_ascii_digit())
        {
            return Err(INVALID);
        }
        let decode = |text: &str| -> Result<Zeroizing<[u8; 32]>> {
            let mut v = Zeroizing::new([0; 32]);
            hex::decode_to_slice(text, &mut *v).map_err(|_| INVALID)?;
            if *v == [0; 32] {
                return Err(INVALID);
            }
            Ok(v)
        };
        let request = decode(options.request_key)?;
        let reply = decode(options.reply_key)?;
        if *request == *reply {
            return Err(INVALID);
        }
        let control = options.control_key.map(decode).transpose()?;
        if control
            .as_ref()
            .is_some_and(|k| **k == *request || **k == *reply)
            || (control.is_none() != options.controls.is_empty())
            || options.controls.len() > 1024
        {
            return Err(INVALID);
        }
        let mut controls = HashSet::new();
        for address in options.controls {
            if !address.valid() || !controls.insert(address) {
                return Err(INVALID);
            }
        }
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(14))
            .no_proxy()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| FAILURE)?;
        Ok(Self {
            host: format!(
                "http://{}:{}/api/mijia_geek_reader/v1",
                options.host, options.port
            ),
            client,
            identity: identity(trusted),
            request,
            reply,
            control,
            controls,
        })
    }
    async fn call(&self, query: Value) -> Result<Value> {
        if !matches!(
            query["op"].as_str(),
            Some("routes" | "read" | "events" | "vrf_read")
        ) {
            return Err(INVALID);
        }
        self.exchange(query, &self.request, REQUEST).await
    }
    // A renewal-only adapter can send only the existing public request.
    // This method is not reachable via general property/tool dispatch.
    pub(crate) async fn renew_request(&self, csr: &str) -> Result<Value> {
        self.issuer_exchange(csr, "renew").await
    }
    pub(crate) async fn renew_status(&self, csr: &str) -> Result<Value> {
        self.issuer_exchange(csr, "renew_status").await
    }
    async fn issuer_exchange(&self, csr: &str, op: &'static str) -> Result<Value> {
        if self.control.is_some()
            || !self.controls.is_empty()
            || csr.len() > 2048
            || !csr.starts_with("-----BEGIN CERTIFICATE REQUEST-----")
        {
            return Err(INVALID);
        }
        self.exchange(
            serde_json::json!({"op":op,"csr":csr}),
            &self.request,
            REQUEST,
        )
        .await
    }
    async fn exchange(&self, mut query: Value, key: &[u8; 32], aad: &[u8]) -> Result<Value> {
        query["time"] = serde_json::json!(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| FAILURE)?
                .as_millis()
        );
        let mut nonce = [0; 12];
        OsRng.try_fill_bytes(&mut nonce).map_err(|_| FAILURE)?;
        let data = Zeroizing::new(serde_json::to_vec(&query).map_err(|_| INVALID)?);
        if data.len() > 32768 {
            return Err(INVALID);
        }
        let mut body = nonce.to_vec();
        body.extend(
            cipher(key)
                .encrypt(Nonce::from_slice(&nonce), Payload { msg: &data, aad })
                .map_err(|_| FAILURE)?,
        );
        let mut response = self
            .client
            .post(&self.host)
            .header("content-type", "application/octet-stream")
            .body(body)
            .send()
            .await
            .map_err(|_| FAILURE)?;
        if response.status() != 200 {
            return Err(FAILURE);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| FAILURE)? {
            if chunk.len() > LIMIT - bytes.len() {
                return Err(FAILURE);
            }
            bytes.extend_from_slice(&chunk);
        }
        decode_reply(&bytes, &nonce, &self.reply)
    }
}
fn decode_reply(bytes: &[u8], nonce: &[u8; 12], key: &[u8; 32]) -> Result<Value> {
    if bytes.len() < 28 {
        return Err(FAILURE);
    }
    let response = Zeroizing::new(
        cipher(key)
            .decrypt(
                Nonce::from_slice(&bytes[..12]),
                Payload {
                    msg: &bytes[12..],
                    aad: nonce,
                },
            )
            .map_err(|_| FAILURE)?,
    );
    let reply: Value = serde_json::from_slice(&response).map_err(|_| FAILURE)?;
    if !reply.is_object() || reply.get("error").is_some() {
        return Err(FAILURE);
    }
    Ok(reply)
}

impl Reader for LocalReader {
    fn identity(&self) -> HubIdentity {
        self.identity
    }
    fn fetch(&self, request: Value) -> Operation<'_, Value> {
        Box::pin(self.call(request))
    }
    fn allows(&self, address: &Address) -> bool {
        self.control.is_some() && self.controls.contains(address)
    }
    fn control(&self, command: Command) -> Operation<'_, Value> {
        Box::pin(async move {
            let key = self
                .control
                .as_ref()
                .filter(|_| self.allows(command.address()))
                .ok_or(Error::NotSent("control disabled"))?;
            self.exchange(command.wire(), key, CONTROL).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_private_configured_peer_and_matching_hub_are_accepted() {
        let mut cfg = serde_json::json!({"host":"127.0.0.1","port":8123,"request_key":"11".repeat(32),"reply_key":"22".repeat(32),"hub_did":"12345"});
        assert!(LocalReader::new(cfg.to_string().as_bytes(), "12345").is_err());
        cfg["host"] = serde_json::json!("10.0.0.42");
        assert!(LocalReader::new(cfg.to_string().as_bytes(), "54321").is_err());
        assert!(LocalReader::new(cfg.to_string().as_bytes(), "12345").is_ok());
    }
    #[test]
    fn response_belongs_to_one_request() {
        let key = [44; 32];
        let request = [77; 12];
        let mut body = vec![22; 12];
        body.extend(
            cipher(&key)
                .encrypt(
                    Nonce::from_slice(&[22; 12]),
                    Payload {
                        msg: br#"{"items":[]}"#,
                        aad: &request,
                    },
                )
                .unwrap(),
        );
        assert!(decode_reply(&body, &request, &key).is_ok());
        assert!(decode_reply(&body, &[88; 12], &key).is_err());
        assert!(decode_reply(&body[..12], &request, &key).is_err());
    }

    #[tokio::test]
    async fn control_requires_separate_key_and_exact_allowlist() {
        let mut cfg = serde_json::json!({"host":"10.0.0.42","port":8123,"request_key":"11".repeat(32),"reply_key":"22".repeat(32),"hub_did":"12345"});
        let load = |c: &Value| LocalReader::new(c.to_string().as_bytes(), "12345");
        let prop = serde_json::json!({"did":"fixture","siid":2,"piid":1});
        let action = serde_json::json!({"did":"fixture","siid":2,"aiid":1});
        let port: Address = serde_json::from_value(prop.clone()).unwrap();
        assert!(!load(&cfg).unwrap().allows(&port));
        cfg["controls"] = serde_json::json!([prop]);
        assert!(load(&cfg).is_err());
        cfg["control_key"] = cfg["reply_key"].clone();
        assert!(load(&cfg).is_err());
        cfg["control_key"] = cfg["request_key"].clone();
        assert!(load(&cfg).is_err());
        cfg["control_key"] = Value::String("33".repeat(32));
        let client = load(&cfg).unwrap();
        assert!(client.allows(&port));
        assert!(!client.allows(&serde_json::from_value(action).unwrap()));
        assert!(
            client
                .fetch(serde_json::json!({"op":"control"}))
                .await
                .is_err()
        );
        cfg["controls"] = serde_json::json!([prop, prop]);
        assert!(load(&cfg).is_err());
        cfg["controls"] = serde_json::json!([{"did":"fixture","siid":2,"piid":1,"aiid":1}]);
        assert!(load(&cfg).is_err());
        cfg["controls"] = serde_json::json!([]);
        assert!(load(&cfg).is_err());
    }

    #[tokio::test]
    async fn inspection_cannot_dispatch_renewal_or_device_commands() {
        use serde_json::json;
        use tokio::{
            io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = json!({"host":"10.0.0.42","port":8123,"request_key":"11".repeat(32),"reply_key":"22".repeat(32),"hub_did":"12345"});
        let mut reader = LocalReader::new(cfg.to_string().as_bytes(), "12345").unwrap();
        reader.host = format!(
            "http://{}/api/mijia_geek_reader/v1",
            listener.local_addr().unwrap()
        );
        let peer = tokio::spawn(async move {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut size = 0;
            loop {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = n.trim().parse::<usize>().unwrap();
                }
            }
            assert!((28..=32768).contains(&size));
            let mut bytes = vec![0; size];
            socket.read_exact(&mut bytes).await.unwrap();
            let (nonce, wire) = bytes.split_at(12);
            let clear = cipher(&[0x11; 32])
                .decrypt(
                    Nonce::from_slice(nonce),
                    Payload {
                        msg: wire,
                        aad: REQUEST,
                    },
                )
                .unwrap();
            let mut command: Value = serde_json::from_slice(&clear).unwrap();
            assert!(
                command
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("time")
                    .unwrap()
                    .is_u64()
            );
            assert_eq!(
                command,
                json!({"op":"renew_status","csr":"-----BEGIN CERTIFICATE REQUEST-----fixture"})
            );
            let mut reply = vec![91; 12];
            reply.extend(
                cipher(&[0x22; 32])
                    .encrypt(
                        Nonce::from_slice(&[91; 12]),
                        Payload {
                            msg: br#"{"bound":true,"eligibleAt":1234,"due":false}"#,
                            aad: nonce,
                        },
                    )
                    .unwrap(),
            );
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            );
            socket.write_all(header.as_bytes()).await.unwrap();
            socket.write_all(&reply).await.unwrap();
        });
        assert!(reader.fetch(json!({"op":"renew_status"})).await.is_err());
        assert!(reader.fetch(json!({"op":"renew"})).await.is_err());
        let data = reader
            .renew_status("-----BEGIN CERTIFICATE REQUEST-----fixture")
            .await
            .unwrap();
        assert_eq!(data["bound"], true);
        assert_eq!(data["due"], false);
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn paired_control_loopback_uses_independent_channel_and_bound_receipt() {
        use serde_json::json;
        use tokio::{
            io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = json!({"host":"10.0.0.42","port":8123,"request_key":"11".repeat(32),
            "reply_key":"22".repeat(32),"hub_did":"12345","control_key":"33".repeat(32),
            "controls":[{"did":"fixture","siid":2,"piid":1}]});
        let mut client = LocalReader::new(cfg.to_string().as_bytes(), "12345").unwrap();
        client.host = format!(
            "http://{}/api/mijia_geek_reader/v1",
            listener.local_addr().unwrap()
        );
        let msg = json!({"op":"control","did":"fixture","siid":2,"piid":1,"value":false});
        let peer = tokio::spawn(async move {
            let mut stream = BufReader::new(listener.accept().await.unwrap().0);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert_eq!(line, "POST /api/mijia_geek_reader/v1 HTTP/1.1\r\n");
            let mut size = 0;
            loop {
                line.clear();
                assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = n.trim().parse::<usize>().unwrap();
                }
            }
            assert!((28..=32768).contains(&size));
            let mut bytes = vec![0; size];
            stream.read_exact(&mut bytes).await.unwrap();
            let (nonce, body) = bytes.split_at(12);
            let plain = cipher(&[0x33; 32])
                .decrypt(
                    Nonce::from_slice(nonce),
                    Payload {
                        msg: body,
                        aad: b"mijia-control-v1",
                    },
                )
                .unwrap();
            let mut decoded: Value = serde_json::from_slice(&plain).unwrap();
            assert!(
                decoded
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("time")
                    .unwrap()
                    .is_u64()
            );
            let mut packet = vec![77; 12];
            packet.extend(
                cipher(&[0x22; 32])
                    .encrypt(
                        Nonce::from_slice(&[77; 12]),
                        Payload {
                            msg: br#"{"status":"accepted","code":1}"#,
                            aad: nonce,
                        },
                    )
                    .unwrap(),
            );
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                packet.len()
            );
            stream.write_all(header.as_bytes()).await.unwrap();
            stream.write_all(&packet).await.unwrap();
            decoded
        });
        let answer = client
            .exchange(msg.clone(), client.control.as_ref().unwrap(), CONTROL)
            .await
            .unwrap();
        assert_eq!(answer, json!({"status":"accepted","code":1}));
        assert_eq!(peer.await.unwrap(), msg);
    }
}
