//! A long-lived DNS-SD browser gates a separately authenticated, pinned client.
//! No advertised address, MQTT name or certificate can replace a provisioned pin.
use crate::{
    discovery::{Advertisement, GatewayPin, SERVICE},
    enrollment::{Identity, RENEW_MARGIN, load_identity},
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
const CHECK_INTERVAL: u64 = 6 * 3600;

#[derive(Clone, Copy, Default)]
struct Renewal {
    provider: Option<&'static str>,
    error: Option<&'static str>,
    checked_at: Option<u64>,
    renewed_at: Option<u64>,
    next_at: Option<u64>,
    history_error: bool,
    expires: u64,
    renewed: bool,
}
fn problem(err: &Error) -> &'static str {
    match err {
        Error::Unavailable("external operation disabled by local network policy") => {
            "issuance_blocked"
        }
        Error::Unavailable("local property reader") => "paired_issuer_unreachable",
        Error::Invalid("missing MIPS issuer") => "issuer_not_configured",
        Error::Invalid("MIPS issuer pairing") => "invalid_pairing",
        Error::Invalid("independent MIPS authorization") => "invalid_authorization",
        Error::Unavailable("MIPS authorization requires renewal") => "reauthorization_required",
        Error::Storage(_) => "private_file_unavailable",
        Error::Busy(_) => "enrollment_busy",
        Error::Conflict("MIPS certificate is not newer") => "certificate_not_newer",
        Error::Conflict(_) => "binding_changed",
        Error::Invalid(_) => "invalid_identity_or_certificate",
        Error::Timeout(_) => "issuer_timeout",
        Error::Unavailable("clock") => "clock_error",
        _ => "issuer_unavailable",
    }
}

fn cadence(state: Renewal, t: u64) -> u64 {
    let remaining = state.expires.saturating_sub(t);
    if remaining > RENEW_MARGIN {
        return CHECK_INTERVAL.min(remaining - RENEW_MARGIN);
    }
    if matches!(
        state.error,
        Some("issuer_timeout" | "issuer_unavailable" | "paired_issuer_unreachable")
    ) && state.expires > 0
    {
        if remaining <= 86400 && state.provider == Some("direct") {
            1800
        } else {
            3600
        }
    } else {
        CHECK_INTERVAL
    }
}

/// A real local discovery recovery can advance a failed due check. Never
/// probe an external server just to infer availability of the internet.
async fn await_check(
    delay: u64,
    mut route: watch::Receiver<Status>,
    stop: &CancellationToken,
) -> bool {
    let started = tokio::time::Instant::now();
    let mut connected = route.borrow_and_update().client.is_some();
    let end = tokio::time::sleep(Duration::from_secs(delay));
    tokio::pin!(end);
    loop {
        tokio::select! {
            biased;
            _=stop.cancelled()=>return false,
            _=&mut end=>return true,
            result=route.changed(),if delay==1800||delay==3600=>{
                if result.is_err(){return false}
                let current=route.borrow_and_update().client.is_some();
                if !connected&&current&&started.elapsed()>=Duration::from_secs(900){return true}
                connected=current;
            }
        }
    }
}

async fn history(p: Arc<Provision>) -> Result<(Option<u64>, Value)> {
    tokio::task::spawn_blocking(move || {
        crate::enrollment::renewal_history(&p.dir, &p.settings.hub_did)
    })
    .await
    .map_err(|_| Error::Storage("renewal history worker"))?
}
async fn renewal_worker(
    p: Arc<Provision>,
    tx: watch::Sender<Renewal>,
    stop: CancellationToken,
    route: watch::Receiver<Status>,
) {
    let mut state = Renewal::default();
    match history(p.clone()).await {
        Ok((t, _)) => state.renewed_at = t,
        Err(_) => state.history_error = true,
    }
    loop {
        let result = tokio::select! {
            biased;
            _=stop.cancelled()=>return,
            result=crate::enrollment::renew_if_due(&p.dir,&p.settings.hub_did)=>result
        };
        let outcome = result.and_then(|report| {
            state.provider = Some(report.provider);
            if state.expires != 0 && state.expires != report.expires_at {
                state.renewed_at = None
            }
            state.expires = report.expires_at;
            report.renewed
        });
        let checked = now();
        state.checked_at = Some(checked);
        state.renewed = matches!(outcome, Ok(true));
        if state.renewed {
            state.renewed_at = state.checked_at;
        }
        state.error = outcome.as_ref().err().map(problem);
        if let Some(provider) = state.provider
            && (state.renewed
                || (state.error.is_some() && state.expires.saturating_sub(checked) <= RENEW_MARGIN))
        {
            let next = p.clone();
            state.history_error = !matches!(
                tokio::task::spawn_blocking(move || crate::enrollment::write_outcome(
                    &next.dir,
                    &next.settings.hub_did,
                    provider,
                    state.expires,
                    checked,
                    state.error
                ))
                .await,
                Ok(Ok(()))
            );
        }
        let delay = cadence(state, checked);
        state.next_at = Some(checked.saturating_add(delay));
        tx.send_replace(state);
        if !await_check(delay, route.clone(), &stop).await {
            return;
        }
    }
}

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
    fn info(&self, auto: bool, renewal: Renewal, routes: &Value, time: u64) -> Value {
        // Discovery and authentication are separate. Losing mDNS does not
        // imply a missing or expired certificate.
        let expires = if self.expires != 0 {
            self.expires
        } else {
            renewal.expires
        };
        let remaining = expires.saturating_sub(time);
        let warning = match (expires, remaining) {
            (0, _) => Some("unknown"),
            (_, 0) => Some("expired"),
            (_, 1..=86400) => Some("critical"),
            (_, 1..=RENEW_MARGIN) => Some("due"),
            (_, 1..=604800) => Some("upcoming"),
            _ => None,
        };
        let due = expires > 0 && remaining <= RENEW_MARGIN;
        let connection = self.client.as_ref().map(|c| c.status());
        let verified = routes["subscriptionsVerified"] == true
            && connection == Some("ready")
            && (!renewal.renewed || self.expires >= renewal.expires);
        let phase = if !auto {
            "off"
        } else if renewal.error.is_some() {
            "renewal_failed"
        } else if renewal.checked_at.is_none() {
            "checking"
        } else if renewal.renewed {
            "renewed"
        } else if due {
            "due"
        } else {
            "standby"
        };
        json!({
            "discovery":self.state,"connection":connection,"certificateExpiresAt":expires,
            "certificateWarning":warning, "renewalDue":due,"renewal":phase,
            "renewalProvider":renewal.provider,"renewalError":renewal.error,
            "lastRenewalCheckAt":renewal.checked_at,
            "nextRenewalCheckAt":renewal.next_at.or_else(|| renewal.checked_at.map(|n|n.saturating_add(CHECK_INTERVAL))),
            "renewalHistoryUnavailable":renewal.history_error,
            "postRenewalVerified":renewal.renewed_at.map(|_|verified&&renewal.expires==self.expires),
            "issuanceAllowedByPolicy":crate::network::Purpose::Certificate.allowed(),
            "lastRenewalAt":renewal.renewed_at,
            "signalSubscriptions":routes["signalSubscriptions"].as_u64().unwrap_or_default(),
            "expectedSubscriptions":routes["expectedSubscriptions"].as_u64(),
            "subscriptionsVerified":verified
        })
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
    renewal: watch::Sender<Renewal>,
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
            renewal: watch::channel(Renewal::default()).0,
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
                tokio::spawn(renewal_worker(p, renewal, stop, self.state.subscribe()));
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
    pub(super) async fn doctor(&self) -> Result<Value> {
        // Never call active() or start() here. Diagnostics can inspect an
        // installed identity without starting a signer or a second MQTT client.
        let p = &self.provision;
        let (probe, receipts) = tokio::join!(
            crate::enrollment::preflight(&p.dir, &p.settings.hub_did),
            history(p.clone())
        );
        let (mut preflight, leaf) = match probe {
            Ok((details, leaf)) => (details, Some(leaf)),
            Err(e) => (
                json!({"error":problem(&e),"issuanceRequested":false,"authorityVerified":false}),
                None,
            ),
        };
        let snapshot = self.state.borrow().clone();
        let routes = match &snapshot.client {
            Some(client) if client.status() == "ready" => client
                .fetch(json!({"op":"routes"}))
                .await
                .unwrap_or_default(),
            _ => Value::Null,
        };
        let current = self.state.borrow().clone();
        let same =
            matches!((&snapshot.client,&current.client),(Some(a),Some(b)) if Arc::ptr_eq(a,b));
        let time = now();
        let mut renewal = *self.renewal.borrow();
        let events = match receipts {
            Ok((last, events)) => {
                if renewal.renewed_at.is_none() {
                    renewal.renewed_at = last
                }
                events
            }
            Err(_) => {
                renewal.history_error = true;
                Value::Array(vec![])
            }
        };
        let mut info = current.info(
            self.automatic,
            renewal,
            if same { &routes } else { &Value::Null },
            time,
        );
        if let Some(exp) = preflight["installedExpiresAt"].as_u64() {
            let matched = exp == current.expires && same && leaf.is_some() && current.epoch == leaf;
            preflight["activeIdentityMatches"] = json!(matched);
            preflight["providerMatchesLastCheck"] =
                json!(renewal.provider.map(|v| preflight["provider"] == v));
            if !matched && info["postRenewalVerified"] == true {
                info["postRenewalVerified"] = json!(false);
            }
            info["remainingSeconds"] = json!(exp.saturating_sub(time));
            info["renewalWindowAt"] = json!(exp.saturating_sub(RENEW_MARGIN));
        }
        info["preflight"] = preflight;
        info["renewalHistory"] = events;
        Ok(info)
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
    fn native_hub(&self) -> bool {
        true
    }
    fn start_native(&self) {
        self.start();
    }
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
            row["nativeHub"] =
                self.state
                    .borrow()
                    .info(self.automatic, *self.renewal.borrow(), &row, now());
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
        Ok(client) => {
            // Establish the MQTT session and restore subscriptions without
            // waiting for a client request or an active Geek login.
            client.start();
            replace(
                tx,
                Status {
                    state: "matched",
                    epoch: Some(epoch),
                    client: Some(client),
                    expires,
                },
            )
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_loss_does_not_impersonate_expiry_or_subscription_success() {
        let status = Status::empty("not_matched");
        let last = Renewal {
            checked_at: Some(1),
            renewed_at: Some(1),
            provider: Some("direct"),
            expires: RENEW_MARGIN + 1000,
            ..Renewal::default()
        };
        let known = status.info(true, last, &json!({"subscriptionsVerified":true}), 100);
        assert_eq!(known["renewal"], "standby");
        assert_eq!(known["renewalDue"], false);
        assert_eq!(known["subscriptionsVerified"], false);
        assert_eq!(known["lastRenewalAt"], 1);
        assert_eq!(known["nextRenewalCheckAt"], 1 + CHECK_INTERVAL);
        assert_eq!(known["certificateWarning"], "upcoming");
        let offline = status.info(true, last, &Value::Null, 1000);
        assert_eq!(offline["renewal"], "due");
        assert_eq!(offline["certificateWarning"], "due");
        let failed = Renewal {
            error: Some("issuer_unavailable"),
            ..last
        };
        let expiring = status.info(true, failed, &Value::Null, last.expires - 1);
        assert_eq!(expiring["renewal"], "renewal_failed");
        assert_eq!(expiring["certificateWarning"], "critical");
        let expired = status.info(true, failed, &Value::Null, last.expires);
        assert_eq!(expired["certificateWarning"], "expired");
        assert_eq!(expired["renewalError"], "issuer_unavailable");
        let missing = status.info(false, Renewal::default(), &Value::Null, last.expires);
        assert_eq!(missing["renewal"], "off");
        assert_eq!(missing["certificateWarning"], "unknown");
        assert_eq!(missing["renewalDue"], false);
    }

    #[test]
    fn schedule_targets_the_window_and_limits_due_retries() {
        let mut state = Renewal {
            provider: Some("direct"),
            expires: RENEW_MARGIN + 901,
            ..Default::default()
        };
        assert_eq!(cadence(state, 900), 1);
        state.error = Some("issuer_timeout");
        assert_eq!(cadence(state, 901), 3600);
        assert_eq!(cadence(state, state.expires - 1), 1800);
        state.provider = Some("ha_adapter");
        assert_eq!(cadence(state, state.expires - 1), 3600);
        state.error = Some("reauthorization_required");
        assert_eq!(cadence(state, state.expires - 1), CHECK_INTERVAL);
    }
    #[tokio::test]
    async fn certificate_worker_reports_a_missing_identity_without_network_or_login() {
        let dir = tempfile::tempdir().unwrap();
        let binding = json!({"interface":"10.0.0.1","host":"10.0.0.2","port":8883,
            "group_id":"0101010101010101","hub_did":"12345","server_cert_sha256":"11".repeat(32)});
        let hub = Central::new(
            binding.to_string().as_bytes(),
            dir.path().to_owned(),
            "12345",
        )
        .unwrap()
        .with_renewal(true);
        let info = hub.doctor().await.unwrap();
        assert_eq!(info["preflight"]["issuanceRequested"], false);
        assert_eq!(info["preflight"]["error"], "private_file_unavailable");
        assert!(hub.started.get().is_none());
        let mut rx = hub.renewal.subscribe();
        // Only run the certificate worker. No browser, MQTT, WebSocket or HA.
        let worker = tokio::spawn(renewal_worker(
            hub.provision.clone(),
            hub.renewal.clone(),
            hub.stop.clone(),
            hub.state.subscribe(),
        ));
        tokio::time::timeout(Duration::from_secs(5), rx.changed())
            .await
            .unwrap()
            .unwrap();
        let outcome = *rx.borrow_and_update();
        assert_eq!(outcome.error, Some("private_file_unavailable"));
        assert!(outcome.checked_at.is_some());
        assert_eq!(outcome.renewed_at, None);
        drop(hub);
        tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .unwrap()
            .unwrap();
    }
}
