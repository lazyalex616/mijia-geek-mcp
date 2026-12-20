//! A long-lived DNS-SD browser gates a separately authenticated, pinned client.
//! No advertised address, MQTT name or certificate can replace a provisioned pin.
use crate::{
    discovery::{Advertisement, GatewayPin, SERVICE},
    enrollment::{Identity, load_identity},
    mips::{Config, Mips},
};
use mdns_sd::{IfKind, ResolvedService, ServiceDaemon, ServiceEvent};
use mijia_service::{
    Error, Result,
    control::{Address, Command},
    ports::{HubIdentity, Operation},
    telemetry::Reader,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const BAD: Error = Error::Invalid("native hub binding");
const UNAVAILABLE: Error = Error::Unavailable("native hub unavailable");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    interface: Ipv4Addr,
    host: Ipv4Addr,
    port: u16,
    group_id: String,
    hub_did: String,
    server_cert_sha256: String,
    #[serde(default)]
    controls: Vec<Address>,
}
struct Provision {
    settings: Settings,
    dir: PathBuf,
    pin: GatewayPin,
    fingerprint: [u8; 32],
}
impl Provision {
    fn connect(&self, ident: Identity) -> Result<Arc<Mips>> {
        Mips::new(Config {
            addr: SocketAddrV4::new(self.settings.host, self.settings.port),
            hub_did: self.settings.hub_did.clone(),
            client_did: ident.virtual_did,
            ca_pem: ident.ca_pem,
            cert_pem: ident.cert_pem,
            key_pem: ident.key_pem,
            server_cert_sha256: self.fingerprint,
            controls: self.settings.controls.clone(),
        })
        .map(Arc::new)
    }
}
#[derive(Clone)]
struct Status {
    state: &'static str,
    expires: u64,
    epoch: Option<[u8; 32]>,
    client: Option<Arc<Mips>>,
}
impl Status {
    fn empty(state: &'static str) -> Self {
        Self {
            state,
            expires: 0,
            epoch: None,
            client: None,
        }
    }
    fn info(&self) -> Value {
        let seconds = self.expires.saturating_sub(now());
        json!({"discovery":self.state,"connection":self.client.as_ref().map(|c|c.status()),"certificateExpiresAt":self.expires,
            "renewalDue":self.expires==0||seconds<=crate::enrollment::RENEW_MARGIN})
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|x| x.as_secs())
        .unwrap_or(u64::MAX)
}

pub struct Central {
    identity: HubIdentity,
    provision: Arc<Provision>,
    started: OnceLock<()>,
    state: watch::Sender<Status>,
    stop: CancellationToken,
    automatic: bool,
    renewal: watch::Sender<&'static str>,
}
impl Central {
    pub fn new(raw: &[u8], dir: PathBuf, trusted: &str) -> Result<Self> {
        let settings: Settings = serde_json::from_slice(raw).map_err(|_| BAD)?;
        let mut fingerprint = [0; 32];
        hex::decode_to_slice(&settings.server_cert_sha256, &mut fingerprint).map_err(|_| BAD)?;
        let mut grants = HashSet::new();
        if !settings.interface.is_private()
            || settings.interface == settings.host
            || !dir.is_absolute()
            || settings.hub_did != trusted
            || fingerprint == [0; 32]
            || settings.controls.len() > 1024
            || settings
                .controls
                .iter()
                .any(|a| !a.valid() || !grants.insert(a) || super::child(a))
        {
            return Err(BAD);
        }
        let pin = GatewayPin::new(
            trusted,
            &settings.group_id,
            SocketAddrV4::new(settings.host, settings.port),
        )
        .map_err(|_| BAD)?;
        Ok(Self {
            identity: crate::reader::identity(trusted),
            provision: Arc::new(Provision {
                settings,
                dir,
                pin,
                fingerprint,
            }),
            started: OnceLock::new(),
            state: watch::channel(Status::empty("starting")).0,
            stop: CancellationToken::new(),
            automatic: false,
            renewal: watch::channel("off").0,
        })
    }

    pub fn with_renewal(mut self, enabled: bool) -> Self {
        self.automatic = enabled;
        self
    }

    fn start(&self) {
        self.started.get_or_init(|| {
            if self.automatic {
                let p = self.provision.clone();
                let renewal = self.renewal.clone();
                let stop = self.stop.clone();
                tokio::spawn(async move {
                    let mut clock = tokio::time::interval(Duration::from_secs(6 * 3600));
                    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    loop {
                        tokio::select! {_=stop.cancelled()=>return,_=clock.tick()=>{}}
                        let outcome =
                            crate::enrollment::renew_if_due(&p.dir, &p.settings.hub_did).await;
                        let state = match outcome {
                            Ok(true) => "renewed",
                            Ok(false) => "standby",
                            Err(_) => "renewal_failed",
                        };
                        renewal.send_replace(state);
                    }
                });
            }
            let p = self.provision.clone();
            let tx = self.state.clone();
            let stop = self.stop.clone();
            tokio::spawn(async move {
                loop {
                    let _ = monitor(&p, &tx, &stop).await;
                    replace(&tx, Status::empty("browser_unavailable"));
                    tokio::select! {
                        _=stop.cancelled()=>break,
                        _=tokio::time::sleep(Duration::from_secs(5))=>{},
                    }
                }
            });
        });
    }
    async fn active(&self) -> Result<Arc<Mips>> {
        self.start();
        let mut state = self.state.subscribe();
        for _ in 0..2 {
            let status = state.borrow_and_update().clone();
            if let Some(client) = status.client.filter(|_| status.expires > now()) {
                return Ok(client);
            }
            if status.state != "starting" {
                break;
            }
            let _ = tokio::time::timeout(Duration::from_secs(3), state.changed()).await;
        }
        Err(UNAVAILABLE)
    }
}
impl Drop for Central {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
impl Reader for Central {
    fn identity(&self) -> HubIdentity {
        self.identity
    }
    fn fetch(&self, req: Value) -> Operation<'_, Value> {
        Box::pin(async move {
            let routes = req["op"] == "routes";
            let reply = match self.active().await {
                Ok(active) => active.fetch(req).await,
                Err(e) => Err(e),
            };
            if !routes {
                return reply;
            }
            let mut row =
                reply.unwrap_or_else(|_| json!({"devices":[],"connected":false,"subscriptions":0}));
            row["nativeHub"] = self.state.borrow().info();
            row["nativeHub"]["renewal"] = json!(*self.renewal.borrow());
            Ok(row)
        })
    }
    fn allows(&self, a: &Address) -> bool {
        let status = self.state.borrow();
        status.expires > now() && status.client.as_ref().is_some_and(|c| c.allows(a))
    }
    fn control(&self, cmd: Command) -> Operation<'_, Value> {
        Box::pin(async move {
            let client = self
                .active()
                .await
                .map_err(|_| Error::NotSent("no verified local MIPS connection"))?;
            client.control(cmd).await
        })
    }
}

struct Record {
    ips: Vec<Ipv4Addr>,
    port: u16,
    txt: Vec<Vec<u8>>,
    expires_at: Instant,
}
impl From<&ResolvedService> for Record {
    fn from(row: &ResolvedService) -> Self {
        let txt = row
            .txt_properties
            .iter()
            .filter(|p| p.key().eq_ignore_ascii_case("profile"))
            .map(|p| [b"profile=".as_slice(), p.val().unwrap_or_default()].concat())
            .collect();
        Self {
            ips: row.get_addresses_v4().into_iter().collect(),
            port: row.port,
            txt,
            expires_at: Instant::now() + Duration::from_secs(90),
        }
    }
}
fn verified(records: &BTreeMap<String, Record>, p: &Provision) -> bool {
    let txt: Vec<Vec<&[u8]>> = records
        .values()
        .map(|r| r.txt.iter().map(Vec::as_slice).collect())
        .collect();
    let t = Instant::now();
    // Do not extend our upper bound by re-reading a cached record.
    let ads: Vec<_> = records
        .values()
        .zip(&txt)
        .map(|(r, fields)| Advertisement {
            service_type: SERVICE,
            addresses: &r.ips,
            port: r.port,
            txt: fields,
            expires_at: r.expires_at,
        })
        .collect();
    p.pin.select(&ads, t).is_ok()
}

fn replace(tx: &watch::Sender<Status>, next: Status) {
    let prev = tx.send_replace(next);
    if let Some(c) = prev.client {
        c.retire();
    }
}

async fn reconcile(p: &Provision, tx: &watch::Sender<Status>, services: &BTreeMap<String, Record>) {
    let matched = verified(services, p);
    if !matched && tx.borrow().client.is_some() {
        replace(tx, Status::empty("not_matched"));
    }
    let dir = p.dir.clone();
    let Ok(Ok(id)) = tokio::task::spawn_blocking(move || load_identity(&dir)).await else {
        replace(tx, Status::empty("identity_invalid_or_expired"));
        return;
    };
    let expires = id.expires_at;
    if !matched || expires <= now() {
        replace(
            tx,
            Status {
                expires,
                ..Status::empty(if matched {
                    "identity_invalid_or_expired"
                } else {
                    "not_matched"
                })
            },
        );
        return;
    }
    let epoch = Sha256::digest(&id.cert_pem).into();
    if tx.borrow().epoch == Some(epoch) {
        return;
    }
    // Retire the previous MQTT generation before any new client starts.
    if tx.borrow().client.is_some() {
        replace(tx, Status::empty("starting"));
    }
    match p.connect(id) {
        Ok(client) => replace(
            tx,
            Status {
                state: "matched",
                epoch: Some(epoch),
                client: Some(client),
                expires,
            },
        ),
        Err(_) => replace(
            tx,
            Status {
                expires,
                ..Status::empty("invalid_tls_binding")
            },
        ),
    }
}

struct Browser(ServiceDaemon);
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}
async fn monitor(
    p: &Provision,
    tx: &watch::Sender<Status>,
    stop: &CancellationToken,
) -> Result<()> {
    let mut records: BTreeMap<String, Record> = BTreeMap::new();
    loop {
        let browser = Browser(ServiceDaemon::new().map_err(|_| UNAVAILABLE)?);
        let sd = &browser.0;
        sd.disable_interface(IfKind::All).map_err(|_| UNAVAILABLE)?;
        sd.enable_interface(IfKind::Addr(p.settings.interface.into()))
            .map_err(|_| UNAVAILABLE)?;
        let events = sd.browse(SERVICE).map_err(|_| UNAVAILABLE)?;
        // Start a fresh resolver each minute, including fresh TXT records.
        // Keep the prior authenticated route for at most 30 s while rediscovering.
        let reset = tokio::time::sleep(Duration::from_secs(60));
        tokio::pin!(reset);
        let mut timer = tokio::time::interval(Duration::from_secs(5));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        timer.tick().await;
        loop {
            tokio::select! {
                _=stop.cancelled()=>return Ok(()),
                _=&mut reset=>break,
                _=timer.tick()=>{
                    records.retain(|_,r|r.expires_at>Instant::now());
                }
                event=events.recv_async()=>match event.map_err(|_|UNAVAILABLE)?{
                    ServiceEvent::ServiceResolved(s) if s.ty_domain.eq_ignore_ascii_case(SERVICE)=>{
                        if records.len()>=32 && !records.contains_key(&s.fullname){return Err(UNAVAILABLE);}
                        records.insert(s.fullname.clone(),Record::from(s.as_ref()));
                    }
                    ServiceEvent::ServiceRemoved(_,name)=>{records.remove(&name);}
                    ServiceEvent::SearchStopped(_)=>return Err(UNAVAILABLE),
                    _=>continue,
                },
            }
            reconcile(p, tx, &records).await;
        }
    }
}
