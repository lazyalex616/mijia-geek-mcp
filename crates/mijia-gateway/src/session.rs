use std::{
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use mijia_service::{
    Error, Result,
    ports::{Connections, Connector, Lease, LoginCode, Operation},
};
use tokio::{
    sync::Mutex,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

/// One fresh login input per connection attempt. Only Disconnected and
/// Timeout indicate transient errors. An unavailable account stops the task.
pub trait LoginProvider: Send + Sync {
    fn fresh(&self) -> Operation<'_, LoginCode>;
}

const POLL: Duration = Duration::from_secs(15);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
const RETRIES: [Duration; 2] = [Duration::from_secs(60), Duration::from_secs(300)];

/// A replacement is authenticated off to the side. Cloned leases keep their
/// original peer and can never silently start talking to its replacement.
pub struct Sessions {
    connector: Arc<dyn Connector>,
    active: RwLock<Option<Lease>>,
    transitions: Mutex<()>,
    next: AtomicU64,
    maintenance_started: AtomicBool,
    maintenance_stopped: AtomicBool,
    stop_maintenance: CancellationToken,
}

impl Sessions {
    pub fn new(connector: Arc<dyn Connector>) -> Self {
        Self {
            connector,
            active: RwLock::new(None),
            transitions: Mutex::new(()),
            next: AtomicU64::new(1),
            maintenance_started: AtomicBool::new(false),
            maintenance_stopped: AtomicBool::new(false),
            stop_maintenance: CancellationToken::new(),
        }
    }

    /// Explicitly started once per server. Only manages connections, never
    /// issues business requests or replays operations from an earlier lease.
    pub async fn maintain(self: Arc<Self>, address: String, source: Arc<dyn LoginProvider>) {
        if self.maintenance_started.swap(true, Ordering::AcqRel) {
            return;
        }
        tokio::select! {
            biased;
            _ = self.stop_maintenance.cancelled() => (),
            _ = self.monitor(&address, source.as_ref()) => (),
        }
    }

    async fn monitor(&self, address: &str, source: &dyn LoginProvider) {
        let mut generation = self.next.load(Ordering::Relaxed);
        let mut failures = 0;
        loop {
            if self.active().is_some() {
                sleep(POLL).await;
                continue;
            }
            let delay = {
                // Recheck the lease and its retry budget together. A manual
                // login may have won the race while waiting for the lock.
                let _turn = self.transitions.lock().await;
                if self.stop_maintenance.is_cancelled() {
                    return;
                }
                let current = self.next.load(Ordering::Relaxed);
                if current != generation {
                    generation = current;
                    failures = 0;
                    self.maintenance_stopped.store(false, Ordering::Release);
                }
                if failures > RETRIES.len() || self.active().is_some() {
                    POLL
                } else {
                    match self.try_login_locked(address, source).await {
                        Ok(()) => POLL,
                        Err(Error::Disconnected | Error::Timeout(_)) => {
                            let delay = RETRIES.get(failures).copied().unwrap_or(POLL);
                            failures += 1;
                            self.maintenance_stopped
                                .store(failures > RETRIES.len(), Ordering::Release);
                            delay
                        }
                        Err(_) => {
                            self.maintenance_stopped.store(true, Ordering::Release);
                            return;
                        }
                    }
                }
            };
            sleep(delay).await;
        }
    }

    async fn try_login_locked(&self, address: &str, source: &dyn LoginProvider) -> Result<()> {
        timeout(LOGIN_TIMEOUT, async {
            let code = source.fresh().await?;
            if self.stop_maintenance.is_cancelled() {
                return Ok(());
            }
            self.connect_locked(address.to_owned(), code).await
        })
        .await
        .map_err(|_| Error::Timeout("automatic login"))?
    }

    async fn connect_locked(&self, address: String, code: LoginCode) -> Result<()> {
        let hub = self.connector.connect(address, code).await?;
        if !hub.is_connected() {
            let _ = hub.close().await;
            return Err(Error::Disconnected);
        }
        let generation = self.next.fetch_add(1, Ordering::Relaxed);
        let previous = self
            .active
            .write()
            .map_err(|_| Error::Disconnected)?
            .replace(Lease { generation, hub });
        if let Some(old) = previous {
            let _ = old.hub.close().await;
        }
        Ok(())
    }
}

impl Connections for Sessions {
    fn automatic_login(&self) -> Option<&'static str> {
        if !self.maintenance_started.load(Ordering::Acquire) {
            return None;
        }
        if self.stop_maintenance.is_cancelled() {
            return Some("paused");
        }
        if self.maintenance_stopped.load(Ordering::Acquire) {
            return Some("stopped");
        }
        if self.active().is_some() {
            Some("active")
        } else {
            Some("pending")
        }
    }

    fn writer(&self) -> &Mutex<()> {
        &self.transitions
    }

    fn active(&self) -> Option<Lease> {
        self.active
            .read()
            .ok()?
            .clone()
            .filter(|lease| lease.hub.is_connected())
    }

    fn login(&self, address: String, code: LoginCode, replace: bool) -> Operation<'_, ()> {
        Box::pin(async move {
            let _turn = self.transitions.lock().await;
            if !replace && self.active().is_some() {
                // 排队期间另一位客户端已登录，不能把本次请求的地址当作实际网关。
                return Err(Error::Conflict("网关已连接且可直接使用"));
            }
            self.connect_locked(address, code).await
        })
    }

    fn disconnect(&self) -> Operation<'_, ()> {
        Box::pin(async {
            // Cancel in-flight automatic work before waiting for the lock it
            // may hold. Subsequent manual logins remain available.
            self.stop_maintenance.cancel();
            let _turn = self.transitions.lock().await;
            let previous = self.active.write().map_err(|_| Error::Disconnected)?.take();
            if let Some(old) = previous {
                old.hub.close().await?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mijia_service::ports::{Hub, HubReader, ReadMethod, WriteMethod};
    use serde_json::Value;

    struct Fake(AtomicBool);
    impl HubReader for Fake {
        fn read(&self, _: ReadMethod, _: Value, _: Duration) -> Operation<'_, Value> {
            Box::pin(async {
                if self.is_connected() {
                    Ok(Value::Null)
                } else {
                    Err(Error::Disconnected)
                }
            })
        }
    }
    impl Hub for Fake {
        fn is_connected(&self) -> bool {
            self.0.load(Ordering::Acquire)
        }
        fn close(&self) -> Operation<'_, ()> {
            self.0.store(false, Ordering::Release);
            Box::pin(async { Ok(()) })
        }
        fn write(&self, _: WriteMethod, _: Value, _: Duration) -> Operation<'_, Value> {
            panic!("unexpected mutation")
        }
    }
    struct Factory(AtomicU64);
    impl Connector for Factory {
        fn connect(&self, address: String, _: LoginCode) -> Operation<'_, Arc<dyn Hub>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Box::pin(async move {
                if address == "reject" {
                    return Err(Error::LoginRejected);
                }
                Ok(Arc::new(Fake(AtomicBool::new(true))) as Arc<dyn Hub>)
            })
        }
    }

    fn dummy() -> LoginCode {
        LoginCode::parse("0".repeat(6)).unwrap()
    }

    #[tokio::test]
    async fn replacement_is_serial_and_failure_keeps_the_original_lease() -> Result<()> {
        let factory = Arc::new(Factory(AtomicU64::new(0)));
        let sessions = Sessions::new(factory.clone());
        let (first, second) = tokio::join!(
            sessions.login("one".into(), dummy(), false),
            sessions.login("two".into(), dummy(), false)
        );
        assert!(matches!(
            (first, second),
            (Ok(()), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(()))
        ));
        let original = sessions.active().unwrap();
        assert_eq!(factory.0.load(Ordering::Relaxed), 1);
        assert!(matches!(
            sessions.login("reject".into(), dummy(), true).await,
            Err(Error::LoginRejected)
        ));
        assert_eq!(factory.0.load(Ordering::Relaxed), 2);
        assert_eq!(sessions.active().unwrap().generation, original.generation);
        sessions.login("new".into(), dummy(), true).await?;
        assert_ne!(sessions.active().unwrap().generation, original.generation);
        assert!(!original.hub.is_connected());
        sessions.disconnect().await?;
        assert!(sessions.active().is_none());
        Ok(())
    }

    struct Probe {
        scenario: &'static str,
        issued: AtomicU64,
        connections: AtomicU64,
    }

    impl Probe {
        fn calls(&self) -> (u64, u64) {
            (
                self.issued.load(Ordering::Relaxed),
                self.connections.load(Ordering::Relaxed),
            )
        }

        fn input(sequence: u64) -> Result<LoginCode> {
            LoginCode::parse(format!("{sequence:06}"))
        }
    }

    impl LoginProvider for Probe {
        fn fresh(&self) -> Operation<'_, LoginCode> {
            Box::pin(async move {
                let sequence = self.issued.fetch_add(1, Ordering::Relaxed) + 1;
                match self.scenario {
                    "unavailable" => Err(Error::Unavailable("account")),
                    "slow source" => std::future::pending().await,
                    _ => Self::input(sequence),
                }
            })
        }
    }

    impl Connector for Probe {
        fn connect(&self, address: String, code: LoginCode) -> Operation<'_, Arc<dyn Hub>> {
            Box::pin(async move {
                if address != "manual" {
                    let sequence = self.connections.fetch_add(1, Ordering::Relaxed) + 1;
                    assert!(*code.into_bytes() == *Self::input(sequence)?.into_bytes());
                    match self.scenario {
                        "offline" => return Err(Error::Disconnected),
                        "rejected" => return Err(Error::LoginRejected),
                        "slow gateway" => return std::future::pending().await,
                        _ => {}
                    }
                }
                Ok(Arc::new(Fake(AtomicBool::new(true))) as Arc<dyn Hub>)
            })
        }
    }

    async fn start(
        scenario: &'static str,
    ) -> (Arc<Sessions>, Arc<Probe>, tokio::task::JoinHandle<()>) {
        let probe = Arc::new(Probe {
            scenario,
            issued: AtomicU64::default(),
            connections: AtomicU64::default(),
        });
        let sessions = Arc::new(Sessions::new(probe.clone()));
        let task = tokio::spawn(sessions.clone().maintain("automatic".into(), probe.clone()));
        tokio::task::yield_now().await;
        (sessions, probe, task)
    }

    async fn advance(seconds: u64) {
        tokio::time::advance(Duration::from_secs(seconds)).await;
        tokio::task::yield_now().await;
    }

    #[tokio::test(start_paused = true)]
    async fn maintenance_is_single_and_only_fetches_after_loss() -> Result<()> {
        let (sessions, probe, task) = start("online").await;
        let first = sessions.active().unwrap();
        assert_eq!(sessions.automatic_login(), Some("active"));
        timeout(
            Duration::from_secs(1),
            sessions.clone().maintain("duplicate".into(), probe.clone()),
        )
        .await
        .unwrap();
        advance(15).await;
        assert_eq!(probe.calls(), (1, 1));
        first.hub.close().await?;
        assert_eq!(sessions.automatic_login(), Some("pending"));
        advance(15).await;
        assert_eq!(probe.calls(), (2, 2));
        assert_ne!(sessions.active().unwrap().generation, first.generation);
        assert!(!first.hub.is_connected());
        sessions.disconnect().await?;
        task.await.unwrap();
        advance(600).await;
        assert!(sessions.active().is_none());
        assert_eq!(sessions.automatic_login(), Some("paused"));
        assert_eq!(probe.calls(), (2, 2));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn transient_failures_have_a_bounded_budget_per_outage() -> Result<()> {
        let (sessions, probe, task) = start("offline").await;
        advance(59).await;
        assert_eq!(probe.calls(), (1, 1));
        advance(1).await;
        assert_eq!(probe.calls(), (2, 2));
        advance(299).await;
        assert_eq!(probe.calls(), (2, 2));
        advance(1).await;
        assert_eq!(probe.calls(), (3, 3));
        advance(600).await;
        assert_eq!(sessions.automatic_login(), Some("stopped"));
        assert_eq!(probe.calls(), (3, 3));
        sessions.login("manual".into(), dummy(), false).await?;
        let manual = sessions.active().unwrap();
        advance(15).await;
        assert_eq!(sessions.active().unwrap().generation, manual.generation);
        assert_eq!(probe.calls(), (3, 3));
        manual.hub.close().await?;
        advance(15).await;
        assert_eq!(probe.calls(), (4, 4));
        sessions.disconnect().await?;
        task.await.unwrap();
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn explicit_refusal_or_unavailable_account_stops_maintenance() {
        for (scenario, expected) in [("unavailable", (1, 0)), ("rejected", (1, 1))] {
            let (sessions, probe, task) = start(scenario).await;
            timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(probe.calls(), expected);
            assert!(sessions.active().is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn disconnect_cancels_inflight_automatic_work_and_allows_manual_login() -> Result<()> {
        for (scenario, expected) in [("slow source", (1, 0)), ("slow gateway", (1, 1))] {
            let (sessions, probe, task) = start(scenario).await;
            assert_eq!(probe.calls(), expected);
            timeout(Duration::from_secs(1), sessions.disconnect())
                .await
                .unwrap()?;
            task.await.unwrap();
            sessions.login("manual".into(), dummy(), false).await?;
            advance(600).await;
            assert!(sessions.active().is_some());
            assert_eq!(probe.calls(), expected);
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn login_timeout_releases_the_lock_and_backoff_respects_manual_login() -> Result<()> {
        let (sessions, probe, task) = start("slow gateway").await;
        advance(30).await;
        assert!(sessions.writer().try_lock().is_ok());
        sessions.login("manual".into(), dummy(), false).await?;
        let generation = sessions.active().unwrap().generation;
        advance(60).await;
        assert_eq!(sessions.active().unwrap().generation, generation);
        assert_eq!(probe.calls(), (1, 1));
        sessions.disconnect().await?;
        task.await.unwrap();
        Ok(())
    }
}
