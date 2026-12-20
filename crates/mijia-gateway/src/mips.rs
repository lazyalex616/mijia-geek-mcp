//! A single enrolled NAS identity on a pinned, local MQTT v5 gateway.
//! Every reconnect creates a new event loop, queues and transaction IDs.
//! No transport errors, endpoints or credentials cross the Reader boundary.

mod session;
#[cfg(test)]
mod tests;
mod tls;
mod wire;

use mijia_service::{
    Error, Result,
    control::{Address, Command},
    ports::{HubIdentity, Operation},
    telemetry::Reader,
};
use rumqttc::{TlsConfiguration, Transport, v5::MqttOptions};
use serde_json::{Value, json};
use session::Session;

use std::{
    collections::HashSet,
    net::SocketAddrV4,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{sync::watch, time::timeout};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

const INVALID: Error = Error::Invalid("native MIPS configuration");
const OFFLINE: Error = Error::Unavailable("local MIPS gateway");
const VIA: &str = "native_mips";

/// Private provisioning only. Never derive a client identity from the
/// physical hub identifier or accept trust anchors via a tool call.
pub struct Config {
    pub addr: SocketAddrV4,
    pub hub_did: String,
    pub client_did: String,
    pub ca_pem: Vec<u8>,
    pub cert_pem: Vec<u8>,
    pub key_pem: Zeroizing<Vec<u8>>,
    pub server_cert_sha256: [u8; 32],
    pub controls: Vec<Address>,
}

pub struct Mips {
    identity: HubIdentity,
    lease: tls::Lease,
    grants: HashSet<Address>,
    options: MqttOptions,
    started: OnceLock<()>,
    current: watch::Sender<Option<Arc<Session>>>,
    status: watch::Sender<&'static str>,
    stop: CancellationToken,
}

impl Mips {
    pub fn new(cfg: Config) -> Result<Self> {
        if !cfg.addr.ip().is_private()
            || cfg.addr.port() == 0
            || cfg.hub_did.is_empty()
            || !cfg.hub_did.bytes().all(|c| c.is_ascii_digit())
            || !wire::did_ok(&cfg.client_did)
            || cfg.client_did == cfg.hub_did
            || cfg.client_did == "master"
            || cfg.controls.len() > 1024
        {
            return Err(INVALID);
        }
        let (tls, lease) = tls::client(&cfg)?;
        let transport = Transport::Tls(TlsConfiguration::Rustls(tls));
        let mut options =
            MqttOptions::new(cfg.client_did, cfg.addr.ip().to_string(), cfg.addr.port());
        options
            .set_transport(transport)
            .set_keep_alive(Duration::from_secs(20))
            .set_clean_start(true)
            .set_connection_timeout(5)
            .set_max_packet_size(Some(wire::MAX as u32));
        let mut grants = HashSet::new();
        for entry in cfg.controls {
            if !entry.valid() || !grants.insert(entry) {
                return Err(INVALID);
            }
        }
        Ok(Self {
            identity: crate::reader::identity(&cfg.hub_did),
            lease,
            status: watch::channel("idle").0,
            grants,
            options,
            started: OnceLock::new(),
            current: watch::channel(None).0,
            stop: CancellationToken::new(),
        })
    }

    /// Revoke outstanding references before replacing an mDNS lease or certificate.
    pub fn retire(&self) {
        self.stop.cancel();
        self.current.send_replace(None);
    }

    /// Sanitized transport state for a local diagnostic. No private endpoint,
    /// device identifiers or certificate details are exposed.
    pub fn status(&self) -> &'static str {
        if self.stop.is_cancelled() {
            "retired"
        } else if !self.lease.valid() {
            "certificate_expired"
        } else {
            *self.status.borrow()
        }
    }

    fn online(&self) -> Option<Arc<Session>> {
        self.current
            .borrow()
            .clone()
            .filter(|s| s.is_live() && !self.stop.is_cancelled())
    }

    pub(crate) fn start(&self) {
        self.started.get_or_init(|| {
            tokio::spawn(session::supervise(
                self.options.clone(),
                self.current.clone(),
                self.status.clone(),
                self.lease.clone(),
                self.stop.clone(),
            ));
        });
    }

    async fn ready(&self) -> Result<Arc<Session>> {
        if self.stop.is_cancelled() || !self.lease.valid() {
            return Err(OFFLINE);
        }
        self.start();
        let mut rx = self.current.subscribe();
        if let Some(s) = self.online() {
            return Ok(s);
        }
        tokio::select! {
            biased;
            _=self.stop.cancelled()=>Err(OFFLINE),
            r=timeout(Duration::from_secs(5),rx.wait_for(|s|s.as_ref().is_some_and(|s|s.is_live())))=>{
                r.map_err(|_|OFFLINE)?.map_err(|_|OFFLINE)?.clone().filter(|s|s.is_live()).ok_or(OFFLINE)
            }
        }
    }

    async fn query(&self, query: Value) -> Result<Value> {
        let op = query["op"].as_str().ok_or(INVALID)?;
        if !matches!(op, "routes" | "events" | "signals" | "read") {
            return Err(INVALID);
        }
        let link = self.ready().await?;
        let mut result = match op {
            "routes" => link.routes()?,
            "events" | "signals" => {
                link.page(query["cursor"].as_str().unwrap_or(""), op == "signals")?
            }
            _ => link.read(query).await?,
        };
        if !link.is_live() {
            return Err(OFFLINE);
        }
        result["transport"] = json!(VIA);
        Ok(result)
    }
}
impl Drop for Mips {
    fn drop(&mut self) {
        self.retire();
    }
}

impl Reader for Mips {
    fn identity(&self) -> HubIdentity {
        self.identity
    }
    fn allows(&self, addr: &Address) -> bool {
        let did = match addr {
            Address::Property { did, .. } | Address::Action { did, .. } => did,
        };
        self.lease.valid()
            && !self.stop.is_cancelled()
            && !did.starts_with("proxy.")
            && self.grants.contains(addr)
    }
    fn fetch(&self, request: Value) -> Operation<'_, Value> {
        Box::pin(self.query(request))
    }
    fn control(&self, command: Command) -> Operation<'_, Value> {
        Box::pin(async move {
            if !self.allows(command.address()) {
                return Err(Error::NotSent("MIPS grant required"));
            }
            // Never queue writes pending a reconnect.
            let link = self.online().ok_or(Error::NotSent("MIPS unavailable"))?;
            link.control(command).await
        })
    }
}
