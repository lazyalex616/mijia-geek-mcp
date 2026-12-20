//! Installation-scoped automations. Only a private preset can authorize a
//! target; neither a sensor nor a graph variable ever supplies write arguments.
mod config;
mod evaluation;
#[cfg(test)]
mod tests;

use self::{config::*, evaluation::*};
use super::{Connected, Operations};
use mijia_rules::text::Context;
use mijia_service::{
    Result,
    control::Address,
    inventory::graph_list,
    plan::{Intent, VariableEdit},
    ports::ReadMethod,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::time::{sleep, timeout};

#[derive(Default)]
pub(super) struct Automation {
    settings: Option<(Option<String>, Option<String>)>,
    running: AtomicBool,
    manual_at: AtomicU64,
    status: Mutex<Option<Value>>,
}

#[derive(Default)]
struct Record {
    gate: Gate,
    hold_until: u64,
    status: &'static str,
}

struct Runtime {
    rules: Vec<Record>,
    history: VecDeque<Value>,
    previous: Value,
    last_session: Option<Arc<Connected>>,
    blocked: bool,
    signal_cursor: String,
}
impl Runtime {
    fn new(policy: &Policy) -> Self {
        Self {
            rules: policy.rules.iter().map(|_| Record::default()).collect(),
            history: VecDeque::new(),
            previous: Value::Null,
            last_session: None,
            blocked: false,
            signal_cursor: String::new(),
        }
    }

    fn pause(&mut self, policy: &Policy, now: u64) {
        self.signal_cursor.clear();
        self.last_session = None;
        for (i, rule) in policy.rules.iter().enumerate() {
            self.rules[i].gate.reset();
            self.update(i, rule, now, "paused");
        }
    }

    fn update(&mut self, index: usize, rule: &Rule, now: u64, status: &'static str) {
        if self.rules[index].status != status || matches!(status, "preview" | "confirmed") {
            self.rules[index].status = status;
            if self.history.len() >= 32 {
                self.history.pop_front();
            }
            self.history
                .push_back(json!({"at":now,"rule":rule.id,"status":status}));
        }
    }

    fn snapshot(&self, policy: &Policy, now: u64) -> Value {
        let rules=policy.rules.iter().zip(&self.rules).map(|(r,state)|
            json!({"id":r.id,"preset":r.preset,"graphTrigger":r.trigger.is_some(),"eventTrigger":r.signal.is_some(),
                "conditions":r.conditions.len(),"status":state.status,"manualUntil":state.hold_until})
        ).collect::<Vec<_>>();
        let presets = policy
            .presets
            .iter()
            .map(|p| {
                json!({
                    "id":p.id,"steps":p.steps.len(),"ready":prepared(p,&self.previous).is_some()
                })
            })
            .collect::<Vec<_>>();
        json!({"mode":policy.mode,"pollSeconds":policy.poll_seconds,"sampledAt":now,
            "blocked":self.blocked,"presets":presets,"rules":rules,"recent":self.history})
    }
}

const MAX_SAMPLE_MS: u64 = 12_000;

struct Frame {
    start: u64,
    ac: Value,
    sensors: Sensors,
    session: Option<Arc<Connected>>,
    markers: Vec<Option<u64>>,
}

fn same_session(a: &Option<Arc<Connected>>, b: &Option<Arc<Connected>>) -> bool {
    match (a, b) {
        (Some(left), Some(right)) => Arc::ptr_eq(left, right),
        (None, None) => true,
        _ => false,
    }
}
// An explicit preflight refusal is not a lost acknowledgement. A partial
// or ambiguous write still suspends the worker for review.
fn refused_before_dispatch(v: &Value) -> bool {
    v["transport"] == "native_miio"
        && v["complete"] == false
        && v["changes"].as_array().is_some_and(|rows| {
            rows.iter().any(|r| r["status"] == "denied")
                && rows
                    .iter()
                    .all(|r| matches!(r["status"].as_str(), Some("denied" | "skipped")))
        })
}
fn within(now: u64, start: u64, budget: u64) -> bool {
    now >= start && now - start <= budget
}

fn pause_requested(path: &std::path::Path) -> bool {
    // The companion path is supplied by the installer. Never read its contents.
    !matches!(path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
}

impl Operations {
    /// The installer may provide an isolated settings file. In that case never
    /// mix process variables with its pinned identity or policy path.
    pub fn with_automation(mut self, file: Option<String>, trusted: Option<String>) -> Self {
        self.automation.settings = Some((file, trusted));
        self
    }

    pub(super) fn manual_climate(&self, args: &Value) {
        if args["execute"] == true {
            self.automation
                .manual_at
                .fetch_max(self.clock.millis(), Ordering::SeqCst);
        }
    }

    pub(super) async fn automation_status(&self) -> Result<Value> {
        Ok(self
            .automation
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| json!({"mode":"off","rules":[],"presets":[],"recent":[]})))
    }

    fn publish_automation(&self, report: Value) {
        *self
            .automation
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(report);
    }

    pub async fn watch_automation(self: Arc<Self>) {
        let (file, trusted) = self.automation.settings.clone().unwrap_or_else(|| {
            (
                std::env::var("MIJIA_AUTOMATION_FILE").ok(),
                std::env::var("MIJIA_TRUSTED_HUB_DID").ok(),
            )
        });
        let Some(path) = file else {
            return;
        };
        if self.automation.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let pause = std::path::PathBuf::from(format!("{path}.paused"));
        let policy = tokio::task::spawn_blocking(move || {
            let trusted = trusted?;
            Policy::load(std::path::Path::new(&path), &trusted)
        })
        .await
        .ok()
        .flatten();
        let Some(policy) = policy else {
            self.publish_automation(json!({"mode":"off","error":"invalid_private_policy"}));
            return;
        };
        if self.reader.as_ref().and_then(|r| r.native_vrf()).is_none() {
            self.publish_automation(json!({"mode":"off","error":"native_vrf_required"}));
            return;
        }
        let mut state = Runtime::new(&policy);
        loop {
            let frame = if pause_requested(&pause) {
                None
            } else {
                let mut frame = self.observe(&policy).await;
                self.collect_signals(&policy, &mut state, &mut frame).await;
                Some(frame)
            };
            let paused = if let Some(frame) = frame
                && !pause_requested(&pause)
            {
                self.evaluate_frame(&policy, &mut state, frame).await;
                false
            } else {
                state.pause(&policy, self.clock.millis());
                true
            };
            let mut report = state.snapshot(&policy, self.clock.millis());
            report["paused"] = json!(paused);
            self.publish_automation(report);
            // Presets-only installations are a one-time read-only readiness check.
            if policy.rules.is_empty() && state.previous["complete"] == true {
                return;
            }
            sleep(Duration::from_secs(policy.poll_seconds)).await;
        }
    }

    fn verified_session(&self) -> Option<Arc<Connected>> {
        let active = self.connected().ok()?;
        let hub = &active.inventory.lease().hub;
        (hub.is_connected() && hub.identity() == Some(self.reader.as_ref()?.identity()))
            .then_some(active)
    }

    async fn marker(session: &Connected, t: &Trigger) -> Option<u64> {
        let result = session
            .inventory
            .lease()
            .hub
            .read(
                ReadMethod::GetVarValue,
                json!({"scope":t.graph.scope(),"id":t.variable}),
                Duration::from_secs(2),
            )
            .await
            .ok()?;
        timestamp(&result, t)
    }

    async fn observe(&self, policy: &Policy) -> Frame {
        let start = self.clock.millis();
        let mut frame = Frame {
            start,
            ac: Value::Null,
            sensors: Sensors::new(),
            session: None,
            markers: vec![None; policy.rules.len()],
        };
        let mut ports = Vec::<Address>::new();
        for c in policy.rules.iter().flat_map(|r| &r.conditions) {
            if let Some(a) = &c.sensor
                && !ports.contains(a)
            {
                ports.push(a.clone());
            }
        }
        let ac = async {
            self.device_control("mijia_climate", &json!({"execute":false}))
                .await
                .unwrap_or_default()
        };
        let sensors = async {
            if !ports.is_empty()
                && let Some(reader) = &self.reader
                && reader.native_hub()
                && self.native_allowed(reader.as_ref()).is_ok()
                && let Ok(reply) = reader
                    .fetch(json!({"op":"read","allowHa":false,"items":ports}))
                    .await
            {
                return sensor_values(&reply, &ports);
            }
            Sensors::new()
        };
        let markers = async {
            if policy.rules.iter().all(|r| r.trigger.is_none()) {
                return;
            }
            let Some(active) = self.verified_session() else {
                return;
            };
            let Ok(graphs) = graph_list(active.inventory.lease().hub.as_ref()).await else {
                return;
            };
            for (i, r) in policy.rules.iter().enumerate() {
                if let Some(t) = &r.trigger
                    && graphs
                        .iter()
                        .any(|g| g["id"] == t.graph.as_str() && g["enable"] == true)
                {
                    frame.markers[i] = Self::marker(&active, t).await;
                }
            }
            frame.session = Some(active);
        };
        // An unavailable Geek session should not prevent local-only rules.
        let (ac, sensors, _) = tokio::join!(
            timeout(Duration::from_secs(10), ac),
            timeout(Duration::from_secs(10), sensors),
            timeout(Duration::from_secs(8), markers)
        );
        frame.ac = ac.unwrap_or_default();
        frame.sensors = sensors.unwrap_or_default();
        if frame.session.is_none() || !same_session(&frame.session, &self.verified_session()) {
            frame.markers.fill(None);
            frame.session = None;
        }
        frame
    }

    async fn collect_signals(&self, policy: &Policy, state: &mut Runtime, frame: &mut Frame) {
        if policy.rules.iter().all(|r| r.signal.is_none()) {
            return;
        }
        let previous = std::mem::take(&mut state.signal_cursor);
        let Some(reader) = self
            .reader
            .as_deref()
            .filter(|r| r.native_hub() && self.native_allowed(*r).is_ok())
        else {
            return;
        };
        let Ok(Ok(page)) = timeout(
            Duration::from_secs(1),
            reader.fetch(json!({"op":"signals","cursor":previous})),
        )
        .await
        else {
            return;
        };
        let Some(cursor) = page["cursor"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 128)
        else {
            return;
        };
        state.signal_cursor = cursor.into();
        // Prime the first frame with zero instead of a historical button.
        // A discontinuity on any later page uses None and disarms the gate.
        let ok = continuous(&page, &previous);
        for (i, r) in policy.rules.iter().enumerate() {
            if let Some(signal) = &r.signal {
                frame.markers[i] = if previous.is_empty() {
                    Some(0)
                } else if ok {
                    signal_marker(&page, signal)
                } else {
                    None
                };
            }
        }
    }

    async fn evaluate_frame(&self, policy: &Policy, state: &mut Runtime, frame: Frame) {
        let switched = !same_session(&frame.session, &state.last_session);
        state.last_session = frame.session.clone();
        let mut sent = false;
        for (i, r) in policy.rules.iter().enumerate() {
            let Some(preset) = policy.presets.iter().find(|p| p.id == r.preset) else {
                continue;
            };
            let now = self.clock.millis();
            let record = &mut state.rules[i];
            if r.trigger.is_some() && switched {
                record.gate.reset()
            }
            if !state.previous.is_null() && changed(preset, &frame.ac, &state.previous) {
                record.hold_until = now.saturating_add(policy.manual_seconds * 1000)
            }
            let manual = self.automation.manual_at.load(Ordering::SeqCst);
            if manual > 0 {
                record.hold_until = record
                    .hold_until
                    .max(manual.saturating_add(policy.manual_seconds * 1000))
            }
            let plan = prepared(preset, &frame.ac);
            let matched = if plan.is_some() && within(now, frame.start, MAX_SAMPLE_MS) {
                conditions(r, &frame.ac, &frame.sensors)
            } else {
                None
            };
            let decision = record.gate.evaluate(
                r,
                now,
                policy.poll_seconds * 1000 + MAX_SAMPLE_MS,
                frame.markers[i],
                matched,
                now < record.hold_until,
            );
            let status = match (decision, plan) {
                _ if state.blocked => "review_required",
                (Decision::Wait(status), _) => status,
                (Decision::Fire, _) if sent => "other_rule_dispatched",
                (Decision::Fire, Some(steps)) => {
                    let execute = policy.mode == Mode::Execute;
                    let status = self.dispatch(&frame, i, r, steps, execute, manual).await;
                    if execute && matches!(status, "confirmed" | "unknown" | "feedback_unconfirmed")
                    {
                        sent = true;
                        // Every ambiguous outcome requires operator review.
                        state.blocked = status != "confirmed";
                    }
                    status
                }
                _ => "unavailable",
            };
            state.update(i, r, now, status);
        }
        state.previous = frame.ac;
    }

    async fn current_marker(&self, frame: &Frame, i: usize, t: &Trigger) -> bool {
        let Some(active) = &frame.session else {
            return false;
        };
        if !same_session(&frame.session, &self.verified_session()) {
            return false;
        }
        let Ok(graphs) = graph_list(active.inventory.lease().hub.as_ref()).await else {
            return false;
        };
        if !graphs
            .iter()
            .any(|g| g["id"] == t.graph.as_str() && g["enable"] == true)
        {
            return false;
        }
        let Some(stamp) = Self::marker(active, t).await else {
            return false;
        };
        Some(stamp) == frame.markers[i]
            && within(self.clock.millis(), stamp, t.max_age_seconds * 1000)
            && same_session(&frame.session, &self.verified_session())
    }

    async fn dispatch(
        &self,
        frame: &Frame,
        i: usize,
        r: &Rule,
        steps: Vec<Value>,
        execute: bool,
        manual: u64,
    ) -> &'static str {
        if let Some(t) = &r.trigger
            && !self.current_marker(frame, i, t).await
        {
            return "trigger_changed";
        }
        if manual != self.automation.manual_at.load(Ordering::SeqCst) {
            return "manual_hold";
        }
        if let Some(s) = &r.signal
            && !frame.markers[i]
                .is_some_and(|stamp| within(self.clock.millis(), stamp, s.max_age_seconds * 1000))
        {
            return "expired";
        }
        if !within(self.clock.millis(), frame.start, MAX_SAMPLE_MS) {
            return "expired";
        }
        let Some(reader) = self.reader.as_deref() else {
            return "no_reader";
        };
        let (ok, denied) = {
            // Queueing behind manual commands could turn an expired marker
            // into a delayed write. Drop this edge if the local bus is busy.
            let Ok(_bus) = self.native.climate.try_lock() else {
                return "bus_busy";
            };
            if self.native_allowed(reader).is_err() {
                return "paused";
            }
            if manual != self.automation.manual_at.load(Ordering::SeqCst) {
                return "manual_hold";
            }
            let reply = mijia_service::control::climate::native(
                reader,
                &json!({"steps":steps,"execute":execute}),
            )
            .await;
            if let Ok(v) = &reply {
                self.record_climate(reader, v).await;
            }
            let denied = reply.as_ref().is_ok_and(refused_before_dispatch);
            (
                reply.is_ok_and(|v| v["complete"] == true && v["transport"] == "native_miio"),
                denied,
            )
        };
        if !execute {
            return if ok { "preview" } else { "preview_denied" };
        }
        // Feedback never selects another variable and only targets the session
        // that supplied the marker. Do not overwrite a newer request's result.
        if let Some(t) = &r.trigger
            && let Some(id) = &t.feedback
            && let Some(active) = &frame.session
        {
            if !self.current_marker(frame, i, t).await {
                return "feedback_unconfirmed";
            }
            let scope = t.graph.scope();
            let intent = Intent::Variable(VariableEdit::Set {
                scope: scope.clone(),
                id: id.clone(),
                value: json!(if ok { 1 } else { -1 }),
            });
            if active
                .writer
                .execute(&intent, &Context::empty(scope), false)
                .await
                .is_err()
            {
                return "feedback_unconfirmed";
            }
        }
        if ok {
            "confirmed"
        } else if denied {
            "denied"
        } else {
            "unknown"
        }
    }
}
