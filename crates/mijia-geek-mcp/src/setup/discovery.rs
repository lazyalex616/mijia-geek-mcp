//! DNS-SD only. Never use a reported DID to establish trust or open a session.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent};
use mijia_gateway::discovery::SERVICE;
use std::{
    net::Ipv4Addr,
    time::{Duration, Instant},
};

const DISCOVERY: &str =
    "Could not browse the selected interface. Verify multicast DNS and the local network.";

struct Browser(ServiceDaemon);
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

// Extract only an identity comparison hint from the public central profile.
// The MIPS monitor separately enforces group, endpoint, certificate and key.
fn candidate(encoded: &[u8]) -> Option<u64> {
    if encoded.len() > 247 {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    let p = bytes.get(..23)?;
    let id = u64::from_be_bytes(p[1..9].try_into().ok()?);
    (id > 0 && p[9..17] != [0; 8] && p[20] >> 4 == 1 && p[22] & 2 != 0).then_some(id)
}

pub(super) fn discover(interface: &str) -> Result<Value> {
    let ip = interface
        .parse::<Ipv4Addr>()
        .ok()
        .filter(Ipv4Addr::is_private)
        .ok_or("Select this computer's private LAN IPv4 address.")?;
    let pin = env::var_os("MIJIA_TRUSTED_HUB_DID")
        .map(|_| agents::trusted())
        .transpose()?;
    let browser = Browser(ServiceDaemon::new().map_err(|_| DISCOVERY)?);
    browser
        .0
        .disable_interface(IfKind::All)
        .map_err(|_| DISCOVERY)?;
    browser
        .0
        .enable_interface(IfKind::Addr(ip.into()))
        .map_err(|_| DISCOVERY)?;
    let rx = browser.0.browse(SERVICE).map_err(|_| DISCOVERY)?;
    let until = Instant::now() + Duration::from_secs(4);
    let mut items = BTreeMap::new();
    while Instant::now() < until {
        let Some(remaining) = until.checked_duration_since(Instant::now()) else {
            break;
        };
        let Ok(event) = rx.recv_timeout(remaining) else {
            break;
        };
        match event {
            ServiceEvent::ServiceResolved(s) if s.ty_domain.eq_ignore_ascii_case(SERVICE) => {
                items.remove(&s.fullname);
                let mut profiles = s
                    .txt_properties
                    .iter()
                    .filter(|t| t.key().eq_ignore_ascii_case("profile"));
                let Some(id) = profiles.next().and_then(|t| t.val()).and_then(candidate) else {
                    continue;
                };
                if profiles.next().is_some() || s.port == 0 {
                    continue;
                }
                let ips: Vec<_> = s
                    .get_addresses_v4()
                    .into_iter()
                    .filter(Ipv4Addr::is_private)
                    .collect();
                if ips.is_empty() {
                    continue;
                }
                if items.len() >= 32 {
                    return Err("Too many central announcements; select one LAN.".into());
                }
                items.insert(s.fullname.clone(),json!({
                    "addresses":ips,"matchesConfiguredDid":pin.as_ref().map(|p|p==&id.to_string()),"authenticated":false
                }));
            }
            ServiceEvent::ServiceRemoved(_, name) => {
                items.remove(&name);
            }
            ServiceEvent::SearchStopped(_) => return Err(DISCOVERY.into()),
            _ => {}
        }
    }
    Ok(
        json!({"service":SERVICE,"candidates":items.into_values().collect::<Vec<_>>(),
        "next":"核对米家 App 中的网关 IP 和设备编号。广播仅作线索，不会自动绑定。未发现设备时可直接填写网关地址。"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovery_requires_a_primary_central_profile() {
        let mut bytes = [0u8; 23];
        bytes[8] = 9;
        bytes[9] = 1;
        bytes[20] = 0x10;
        bytes[22] = 2;
        assert_eq!(candidate(STANDARD.encode(bytes).as_bytes()), Some(9));
        for k in [8, 9, 20, 22] {
            let mut invalid = bytes;
            invalid[k] = 0;
            assert_eq!(candidate(STANDARD.encode(invalid).as_bytes()), None);
        }
        assert_eq!(candidate(b"invalid"), None);
    }
}
