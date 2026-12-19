//! Dedicated, outbound-only camera connection for a single configured 3 Pro.
//! Protocol interoperability based on go2rtc v1.9.14 (MIT, Alexey Khit).
//! See licenses/go2rtc.txt. No arbitrary network destination or command input.
use crate::cloud;
pub mod frame;
mod session;

use mijia_service::commit::camera::MODEL;
use rand_core::OsRng;
use serde::Deserialize;
use std::net::Ipv4Addr;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Credentials {
    pub(crate) account: String,
    pub(crate) pass_token: String,
    pub(crate) did: String,
    pub(crate) model: String,
    pub(crate) ip: Ipv4Addr,
    pub(crate) mac: String,
}

impl Drop for Credentials {
    fn drop(&mut self) {
        self.account.zeroize();
        self.pass_token.zeroize();
    }
}

pub(crate) fn parse(raw: &[u8], did: &str) -> Result<Credentials, &'static str> {
    const INVALID: &str = "invalid private camera configuration";
    let c: Credentials = serde_json::from_slice(raw).map_err(|_| INVALID)?;
    if !c
        .account
        .parse::<u64>()
        .is_ok_and(|id| id > 0 && id.to_string() == c.account)
        || c.pass_token.is_empty()
        || c.pass_token.len() > 4096
        || !c
            .pass_token
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b';' | b',' | b'"' | 92))
        || c.model != MODEL
        || c.did != did
        || !did
            .parse::<u64>()
            .is_ok_and(|id| id > 0 && id.to_string() == did)
        || !c.ip.is_private()
        || c.mac.len() != 17
        || !c
            .mac
            .split(':')
            .all(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(INVALID);
    }
    Ok(c)
}

/// A short-lived authenticated control session. Preflight drops it immediately.
pub struct Connected(session::Session);

pub async fn connect(raw: &[u8], did: &str) -> Result<Connected, &'static str> {
    let c = parse(raw, did)?;
    let secret = StaticSecret::random_from_rng(OsRng);
    let public = hex::encode(PublicKey::from(&secret).as_bytes());
    let (device, sign) =
        cloud::authorize(&c.account, &c.pass_token, did, &c.mac, c.ip, &public).await?;
    let ip = c.ip;
    drop(c);
    session::connect(ip, secret, &public, &device, &sign)
        .await
        .map(Connected)
}

impl Connected {
    /// Raw coordinates used by the Mi Home position selector, not degrees.
    pub async fn position(&mut self) -> Result<(i32, i32), &'static str> {
        self.0.position().await
    }
    /// A single press, never a continuous motor command.
    pub async fn nudge(&mut self, direction: &str) -> Result<(), &'static str> {
        self.0.nudge(direction).await
    }

    /// Consume the session. Any transport failure after this call is indeterminate.
    pub async fn calibrate(self) -> Result<(), &'static str> {
        self.0.calibrate().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TEST: &str = r#"{"account":"41","pass_token":"local-only","did":"101","model":"chuangmi.camera.061a01","ip":"192.168.5.6","mac":"02:03:04:05:06:07"}"#;
    #[test]
    fn only_private_bound_credentials() {
        assert!(parse(TEST.as_bytes(), "101").is_ok());
        assert!(parse(TEST.as_bytes(), "102").is_err());
        for (k, v) in [
            ("41", "x"),
            ("local-only", ""),
            ("local-only", "a;field=1"),
            ("192.168.5.6", "127.0.0.1"),
            ("192.168.5.6", "8.8.8.8"),
            ("02:03", "no"),
            ("061a01", "other"),
            ("{", r#"{"unknown":true,"#),
        ] {
            let bad = TEST.replace(k, v);
            assert!(matches!(
                parse(bad.as_bytes(), "101"),
                Err("invalid private camera configuration")
            ));
        }
    }
}
