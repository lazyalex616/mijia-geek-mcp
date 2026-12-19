//! Optional read-only connection to the authorized local hub session.
//! Only this adapter knows the paired endpoint. No token, certificate, endpoint
//! or IPC command can be supplied through the public property tools.
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use mijia_service::{
    Error, Result,
    ports::{HubIdentity, Operation},
    telemetry::Reader,
};
use rand_core::{OsRng, RngCore};
use reqwest::{Client, redirect::Policy};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    net::Ipv4Addr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const REQUEST: &[u8] = b"mijia-reader-v1";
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
}
pub struct LocalReader {
    host: String,
    client: Client,
    identity: HubIdentity,
    request: Zeroizing<[u8; 32]>,
    reply: Zeroizing<[u8; 32]>,
}

fn cipher(key: &[u8; 32]) -> Aes256Gcm {
    Aes256Gcm::new(key.into())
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
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(14))
            .no_proxy()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| FAILURE)?;
        let mut hash = Sha256::new();
        hash.update(b"mijia-geek-mcp/hub/v1\0");
        hash.update(crate::transport::MODEL.as_bytes());
        hash.update([0]);
        hash.update(trusted.as_bytes());
        Ok(Self {
            host: format!(
                "http://{}:{}/api/mijia_geek_reader/v1",
                options.host, options.port
            ),
            client,
            identity: HubIdentity(hash.finalize().into()),
            request,
            reply,
        })
    }
    async fn call(&self, mut query: Value) -> Result<Value> {
        if !matches!(query["op"].as_str(), Some("routes" | "read" | "events")) {
            return Err(INVALID);
        }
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
            cipher(&self.request)
                .encrypt(
                    Nonce::from_slice(&nonce),
                    Payload {
                        msg: &data,
                        aad: REQUEST,
                    },
                )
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
}
