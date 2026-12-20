//! Explicit, hub-bound fallback over existing Geek rule cards. A refresh
//! writes a dedicated request variable and is only available via control.
//! A status call always reads existing data with its age, never pulses a card.
mod config;
mod contract;
#[cfg(test)]
mod tests;

use super::{Arc, Connected, Error, Operations, Result, Value, json};
use config::{Binding, Kind, Policy};
use mijia_service::ports::ReadMethod;
use std::{path::PathBuf, time::Duration};
use tokio::time::{sleep, timeout};

const BAD: Error = Error::Invalid("Geek bridge binding");
const DISABLED: Error = Error::Unavailable("Geek bridge not configured");
const PROTOCOL: Error = Error::Protocol("Geek bridge variable or receipt");
const VIA: &str = "geek_bridge";
const MAX_AGE: u64 = 30000;

#[derive(Default)]
pub(super) struct Bridge {
    file: Option<PathBuf>,
    trusted: Option<String>,
    gate: tokio::sync::Mutex<()>,
}

impl Bridge {
    async fn policy(&self) -> Result<Policy> {
        let file = self.file.clone().ok_or(DISABLED)?;
        let hub = self.trusted.clone().ok_or(BAD)?;
        tokio::task::spawn_blocking(move || Policy::load(&file, &hub))
            .await
            .map_err(|_| BAD)?
    }
}

fn reason(e: &Error) -> &'static str {
    match e {
        Error::Conflict(reason) | Error::Unavailable(reason) | Error::Protocol(reason) => reason,
        Error::Disconnected | Error::Replaced => "session_changed",
        Error::Timeout(_) => "timeout",
        _ => "binding_unavailable",
    }
}

fn number(raw: &Value) -> Result<u64> {
    raw.as_u64()
        .or_else(|| {
            let s = raw.as_str()?;
            if !s.bytes().all(|ch| ch.is_ascii_digit()) || s.len() > 16 {
                return None;
            }
            s.parse().ok()
        })
        .filter(|i| *i <= 9_007_199_254_740_991)
        .ok_or(PROTOCOL)
}

fn scalar(kind: Kind, raw: Value) -> Result<Value> {
    match kind {
        Kind::Light | Kind::Switch | Kind::Mute => match (raw.as_bool(), raw.as_f64()) {
            (Some(b), _) => Ok(json!(b)),
            (_, Some(1.)) => Ok(json!(true)),
            (_, Some(0.)) => Ok(json!(false)),
            _ => Err(PROTOCOL),
        },
        Kind::Contact | Kind::Motion | Kind::Occupancy
            if raw.is_boolean() || raw.as_u64().is_some_and(|n| n <= 255) =>
        {
            Ok(raw)
        }
        Kind::Battery | Kind::Humidity | Kind::Brightness | Kind::Volume
            if raw.as_f64().is_some_and(|n| (0.0..=100.0).contains(&n)) =>
        {
            Ok(raw)
        }
        Kind::ColorTemperature if raw.as_u64().is_some_and(|n| (1000..=15000).contains(&n)) => {
            Ok(raw)
        }
        Kind::Temperature if raw.as_f64().is_some_and(|t| (-100.0..=150.0).contains(&t)) => Ok(raw),
        _ => Err(PROTOCOL),
    }
}

impl Binding {
    async fn variable(&self, session: &Connected, id: &str) -> Result<Value> {
        let scope = self.graph.scope();
        let hub = session.inventory.lease().hub.as_ref();
        let mut reply = hub
            .read(
                ReadMethod::GetVarValue,
                json!({"scope":scope,"id":id}),
                Duration::from_secs(2),
            )
            .await?;
        if reply.get("id").is_some_and(|v| v != id)
            || reply.get("scope").is_some_and(|v| v != scope.as_str())
        {
            return Err(PROTOCOL);
        }
        reply.get_mut("value").map(Value::take).ok_or(PROTOCOL)
    }
    async fn stamp(&self, session: &Connected, id: &str) -> Result<u64> {
        number(&self.variable(session, id).await?)
    }
    async fn pair(&self, session: &Connected, prefix: &str) -> Result<(u64, u64)> {
        let req = format!("{prefix}Req");
        let ack = format!("{prefix}Ack");
        tokio::try_join!(self.stamp(session, &req), self.stamp(session, &ack))
    }
    async fn settled(&self, session: &Connected, prefix: &str) -> Result<u64> {
        let (req, ack) = self.pair(session, prefix).await?;
        if req != 0 && req != ack {
            return Err(Error::Conflict("pending Geek bridge request"));
        }
        Ok(req)
    }
    // Positive -> positive updates may never generate an edge. Zero can
    // only deassert these fixed (> 0, preload=false) templates. It must not
    // change the acknowledgement, even after restart or a delayed card.
    async fn reset_edge(
        &self,
        ops: &Operations,
        session: &Arc<Connected>,
        prefix: &str,
        maintenance: bool,
    ) -> Result<(u64, bool)> {
        let prior = self.pair(session, prefix).await?;
        if prior.0 != 0 && prior.0 != prior.1 && !(maintenance && prefix == "read") {
            return Err(Error::Conflict("pending Geek bridge request"));
        }
        if prior.0 != 0 {
            if !ops.bridge.policy().await?.bindings.contains(self) {
                return Err(Error::NotSent("bridge grant withdrawn"));
            }
            ops.check_bridge_session(session)?;
            session
                .writer
                .request_bridge(&self.graph, &self.hash, &format!("{prefix}Req"), prior, 0)
                .await?;
        }
        if prior != (0, 0) || maintenance {
            for n in 0..2 {
                if n == 1 {
                    sleep(Duration::from_millis(150)).await;
                }
                ops.check_bridge_session(session)?;
                if self.pair(session, prefix).await? != (0, prior.1) {
                    return Err(Error::Conflict("bridge reset interrupted"));
                }
            }
        }
        Ok((prior.1, prior.0 != 0))
    }
    async fn reset_read(
        &self,
        ops: &Operations,
        session: &Arc<Connected>,
        row: &mut Value,
    ) -> Result<&'static str> {
        let (_, changed) = self.reset_edge(ops, session, "read", true).await?;
        ops.check_bridge_binding(session, self).await?;
        row["actual"] = json!(0);
        row["resetVariable"] = json!("readReq");
        row["ackPreserved"] = json!(true);
        Ok(if changed { "reset" } else { "unchanged" })
    }
    async fn sample(&self, session: &Connected, expected: u64) -> Result<Value> {
        let mut value = scalar(self.kind, self.variable(session, "readVal").await?)?;
        if !self.extra.is_empty() {
            let mut values =
                vec![json!({"kind":self.kind,"siid":self.siid,"piid":self.piid,"value":value})];
            for (key, p) in contract::FIELDS.iter().zip(&self.extra) {
                let sample = scalar(p.kind, self.variable(session, key).await?)?;
                values.push(json!({"kind":p.kind,"siid":p.siid,"piid":p.piid,"value":sample}));
            }
            value = json!(values);
        }
        if expected == 0 || self.settled(session, "read").await? != expected {
            return Err(PROTOCOL);
        }
        Ok(value)
    }
    fn summary(&self) -> Value {
        json!({"name":self.name,"kind":self.kind,"levels":self.levels,"extra":self.extra,"writable":self.writable,"transport":VIA,"localOnly":true})
    }
    async fn inspect(&self, ops: &Operations, session: &Arc<Connected>) -> Result<Value> {
        ops.check_bridge_binding(session, self).await?;
        let mut row = self.summary();
        let stamp = if self.kind == Kind::Event {
            self.stamp(session, "eventAt").await?
        } else {
            if self.writable {
                tokio::try_join!(self.settled(session, "on"), self.settled(session, "off"))?;
            }
            let (req, ack) = self.pair(session, "read").await?;
            if req != 0 && req != ack {
                row["ready"] = json!(false);
                row["status"] = json!("read_pending");
                row["resetRequired"] = json!(true);
                row["fresh"] = json!(false);
                return Ok(row);
            }
            row["readReset"] = json!(req == 0 && ack != 0);
            if req > 0 {
                row["value"] = self.sample(session, req).await?
            }
            req
        };
        ops.check_bridge_session(session)?;
        let age = ops.clock.millis().checked_sub(stamp).filter(|_| stamp > 0);
        let fresh = age.is_some_and(|n| n <= MAX_AGE);
        row["ready"] = json!(true);
        row["status"] = json!(if row["readReset"] == true {
            "reset"
        } else if stamp == 0 {
            "never_sampled"
        } else if fresh {
            "sampled"
        } else {
            "stale"
        });
        row["fresh"] = json!(fresh);
        row["ageMs"] = json!(age);
        row["observedAt"] = json!((stamp != 0).then_some(stamp));
        Ok(row)
    }

    // A nonce is the NAS request time in milliseconds. The downstream
    // completion card must echo that exact value in this graph's scope.
    async fn pulse(&self, ops: &Operations, session: &Arc<Connected>, prefix: &str) -> Result<u64> {
        let (last, _) = self.reset_edge(ops, session, prefix, false).await?;
        // Recheck the exact grant before each side effect. If permission was
        // withdrawn during the preflight, never dispatch the device write.
        if !ops.bridge.policy().await?.bindings.contains(self) {
            return Err(Error::NotSent("bridge grant withdrawn"));
        }
        if self.pair(session, prefix).await? != (0, last) {
            return Err(PROTOCOL);
        }
        let now = ops.clock.millis();
        if now <= last || now > 9_007_199_254_740_991 {
            return Err(Error::Conflict("bridge request clock"));
        }
        ops.check_bridge_session(session)?;
        session
            .writer
            .request_bridge(
                &self.graph,
                &self.hash,
                &format!("{prefix}Req"),
                (0, last),
                now,
            )
            .await?;
        timeout(Duration::from_secs(5), async {
            loop {
                ops.check_bridge_session(session)?;
                let (req, ack) = self.pair(session, prefix).await?;
                if req != now || (ack != last && ack != now) {
                    return Err(PROTOCOL);
                }
                if ack == now {
                    return Ok(());
                }
                sleep(Duration::from_millis(125)).await;
            }
        })
        .await
        .map_err(|_| Error::Timeout("Geek bridge acknowledgement"))??;
        ops.check_bridge_session(session)?;
        Ok(now)
    }
    async fn refresh(&self, ops: &Operations, session: &Arc<Connected>) -> Result<(u64, Value)> {
        let stamp = self.pulse(ops, session, "read").await?;
        let value = self.sample(session, stamp).await?;
        ops.check_bridge_binding(session, self).await?;
        if ops
            .clock
            .millis()
            .checked_sub(stamp)
            .is_none_or(|n| n > MAX_AGE)
        {
            return Err(PROTOCOL);
        }
        Ok((stamp, value))
    }
    async fn run(
        &self,
        ops: &Operations,
        session: &Arc<Connected>,
        target: Option<&Value>,
        row: &mut Value,
    ) -> Result<&'static str> {
        let (t, actual) = self.refresh(ops, session).await?;
        row["observedAt"] = json!(t);
        row["actual"] = actual.clone();
        row["readbackTransport"] = json!(VIA);
        let Some(set) = target else {
            return Ok("sampled");
        };
        row["before"] = actual.clone();
        if mijia_rules::same_value(&actual, set) {
            return Ok("unchanged");
        }
        // The preflight sample is never evidence of a sent command's outcome.
        row["actual"] = Value::Null;
        row["readbackTransport"] = Value::Null;
        row["observedAt"] = Value::Null;
        let cmd = self.command(set)?;
        let stamp = self.pulse(ops, session, cmd).await?;
        row["acknowledgedAt"] = json!(stamp);
        sleep(Duration::from_millis(350)).await;
        let (at, readback) = self.refresh(ops, session).await?;
        if self.settled(session, cmd).await? != stamp {
            return Err(PROTOCOL);
        }
        ops.check_bridge_session(session)?;
        row["observedAt"] = json!(at);
        row["actual"] = readback.clone();
        row["readbackTransport"] = json!(VIA);
        Ok(if mijia_rules::same_value(&readback, set) {
            "verified"
        } else {
            "mismatch"
        })
    }
}

impl Operations {
    pub fn with_bridge(mut self, file: Option<String>, trusted: Option<String>) -> Self {
        self.bridge.file = file.filter(|s| !s.is_empty()).map(PathBuf::from);
        self.bridge.trusted = trusted;
        self
    }
    pub(super) async fn bridge_reserved(&self, args: &Value) -> bool {
        let scope = args["scope"].as_str().unwrap_or("global");
        if self.bridge.file.is_none() || !scope.starts_with('R') {
            return false;
        }
        match self.bridge.policy().await {
            Ok(p) => p.bindings.iter().any(|b| {
                b.graph.scope().as_str() == scope && b.variables().any(|id| args["id"] == id)
            }),
            Err(_) => {
                args["id"]
                    .as_str()
                    .is_some_and(|v| contract::FIELDS.contains(&v))
                    || matches!(
                        args["id"].as_str(),
                        Some(
                            "readReq"
                                | "onReq"
                                | "offReq"
                                | "readVal"
                                | "readAck"
                                | "onAck"
                                | "offAck"
                                | "eventAt"
                        )
                    )
            }
        }
    }
    pub(super) async fn bridge_status(&self, args: &Value) -> Result<Value> {
        if self.bridge.file.is_none() {
            return Ok(json!({"configured":false,"bindings":[]}));
        }
        let p = self.bridge.policy().await?;
        let session = self.connected()?;
        self.check_bridge_session(&session)?;
        let filter = args["device"].as_str();
        let mut bindings = vec![];
        for b in p
            .bindings
            .iter()
            .filter(|b| filter.is_none_or(|n| n == b.name))
        {
            let report = b.inspect(self, &session).await.unwrap_or_else(|e| {
                let mut value = b.summary();
                value["ready"] = json!(false);
                value["status"] = json!("unavailable");
                value["reason"] = json!(reason(&e));
                value
            });
            bindings.push(report);
        }
        self.check_bridge_session(&session)?;
        if bindings.is_empty() {
            return Err(BAD);
        }
        Ok(json!({"configured":true,"bindings":bindings}))
    }
    pub(super) async fn bridge_command(&self, args: &Value) -> Result<Value> {
        if args.as_object().is_none_or(|m| {
            m.keys()
                .any(|k| !matches!(k.as_str(), "bridge" | "execute"))
        }) {
            return Err(BAD);
        }
        let request = &args["bridge"];
        if request.as_object().is_none_or(|m| {
            m.keys()
                .any(|k| !matches!(k.as_str(), "name" | "op" | "value"))
        }) {
            return Err(BAD);
        }
        let execute = match args.get("execute") {
            None => false,
            Some(Value::Bool(b)) => *b,
            _ => return Err(BAD),
        };
        let target = match (request["op"].as_str(), request.get("value")) {
            (Some("refresh" | "reset"), None) => None,
            (Some("set"), Some(v)) if v.is_boolean() || v.is_u64() => Some(v),
            _ => return Err(BAD),
        };
        let _guard = self
            .bridge
            .gate
            .try_lock()
            .map_err(|_| Error::Busy("Geek bridge"))?;
        let _serial = self
            .native
            .actions
            .try_lock()
            .map_err(|_| Error::Busy("device control"))?;
        let p = self.bridge.policy().await?;
        let b = p
            .bindings
            .iter()
            .find(|b| request["name"] == b.name)
            .ok_or(BAD)?;
        if b.kind == Kind::Event || target.is_some() && !b.writable {
            return Err(Error::NotSent("no Geek bridge grant"));
        }
        if let Some(v) = target {
            b.command(v)?;
        }
        let session = self.connected()?;
        self.check_bridge_binding(&session, b).await?;
        if target.is_some() {
            tokio::try_join!(b.settled(&session, "on"), b.settled(&session, "off"))?;
        }
        let reset = request["op"] == "reset";
        if !reset {
            b.settled(&session, "read").await?;
        }
        self.check_bridge_session(&session)?;
        let mut row = b.summary();
        row["op"] = request["op"].clone();
        if let Some(v) = target {
            row["value"] = json!(v)
        }
        let status = if execute {
            let result = timeout(Duration::from_secs(50), async {
                if reset {
                    b.reset_read(self, &session, &mut row).await
                } else {
                    b.run(self, &session, target, &mut row).await
                }
            })
            .await;
            if target.is_some() {
                session.telemetry.invalidate_device(&b.did)
            }
            match result {
                Ok(Ok(phase)) => phase,
                _ => {
                    row["reason"] = json!("missing_confirmation_do_not_retry");
                    "uncertain"
                }
            }
        } else {
            "preview"
        };
        row["status"] = json!(status);
        let complete = matches!(
            status,
            "unchanged" | "verified" | "preview" | "sampled" | "reset"
        );
        Ok(
            json!({"transport":VIA,"localOnly":true,"execute":execute,"count":1,"items":[row],"complete":complete}),
        )
    }
}
impl Binding {
    fn valid_grant(&self) -> bool {
        if !self.writable {
            return self.levels.is_none();
        }
        match self.kind {
            Kind::Light | Kind::Switch | Kind::Mute => self.levels.is_none(),
            Kind::Brightness | Kind::ColorTemperature | Kind::Volume => {
                self.levels.is_some_and(|[a, b]| {
                    let bounds = match self.kind {
                        Kind::Brightness => 1..=100,
                        Kind::ColorTemperature => 1000..=15000,
                        _ => 0..=40,
                    };
                    a > b && bounds.contains(&a) && bounds.contains(&b)
                })
            }
            _ => false,
        }
    }
    fn command(&self, v: &Value) -> Result<&'static str> {
        if self.writable && self.valid_grant() {
            if let Some([hi, lo]) = self.levels {
                if *v == hi {
                    return Ok("on");
                }
                if *v == lo {
                    return Ok("off");
                }
            } else if let Some(b) = v.as_bool() {
                return Ok(if b { "on" } else { "off" });
            }
        }
        Err(Error::NotSent("not an authorized Geek preset"))
    }
}
/// Explicit offline plan. Does not generate a valid grant for an existing graph.
pub fn bridge_template(
    device: &Value,
    kind: &str,
    siid: u32,
    iid: u32,
    write: bool,
    levels: Option<[u32; 2]>,
) -> Result<Value> {
    let did = device["did"].as_str().ok_or(BAD)?;
    let mut proposal = json!({"name":"Preview","kind":kind,"siid":siid,"did":did,"writable":write,"levels":levels,
        "graph":"preview","hash":"0000000000000000"});
    proposal[if kind == "event" { "eiid" } else { "piid" }] = json!(iid);
    let data = json!({"hub_did":"0","bindings":[proposal]}).to_string();
    let policy = Policy::parse(data.as_bytes(), "0")?;
    let b = &policy.bindings[0];
    let mut ctx = mijia_rules::text::Context::empty(b.graph.scope());
    ctx.devices.insert(did.into(), device.clone());
    let text = b.draft(device, &ctx)?;
    proposal["graph"] = Value::Null;
    proposal["hash"] = Value::Null;
    Ok(
        json!({"template":text,"binding":proposal,"execute":false,"localOnly":true,"variables":b.variables().map(|id|json!({"id":id,"scope":"$R","type":"number","initial":0})).collect::<Vec<_>>(),
        "next":"Review the dedicated graph. Pin its real ID and verified content hash in the private policy. Never retry a missing receipt."}),
    )
}
/// Collapse up to eight read ports of a single physical device into one
/// acknowledgement chain. Write permissions are deliberately never merged.
pub fn bridge_collection(device: &Value, templates: &[Value]) -> Result<Value> {
    let did = device["did"].as_str().ok_or(BAD)?;
    let mut ports = templates
        .iter()
        .map(|t| &t["binding"])
        .filter(|b| b["piid"].is_number());
    let mut b = ports.next().ok_or(BAD)?.clone();
    let mut extra = vec![];
    if b["did"] != did {
        return Err(BAD);
    }
    for v in ports {
        if v["did"] != did || extra.len() >= 7 {
            return Err(BAD);
        }
        extra.push(json!({"kind":v["kind"],"siid":v["siid"],"piid":v["piid"]}));
    }
    if extra.is_empty() {
        return Err(BAD);
    }
    b["writable"] = json!(false);
    b["levels"] = Value::Null;
    b["extra"] = json!(extra);
    b["graph"] = json!("preview");
    b["hash"] = json!("0000000000000000");
    let policy = Policy::parse(
        json!({"hub_did":"0","bindings":[b]}).to_string().as_bytes(),
        "0",
    )?;
    let grant = &policy.bindings[0];
    let mut ctx = mijia_rules::text::Context::empty(grant.graph.scope());
    ctx.devices.insert(did.into(), device.clone());
    let text = grant.draft(device, &ctx)?;
    b["graph"] = Value::Null;
    b["hash"] = Value::Null;
    let variables = grant
        .variables()
        .map(|id| json!({"id":id,"type":"number","value":0}))
        .collect::<Vec<_>>();
    Ok(json!({"template":text,"variables":variables,"binding":b,"execute":false,"localOnly":true}))
}
