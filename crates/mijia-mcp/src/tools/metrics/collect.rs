//! Reduce validated receipts to typed counters before touching durable state.
use super::{
    Book, Counter, Device, HubIdentity, Index, MAX_DEVICES, MAX_PORTS, Value, accumulate, digest,
};
use mijia_rules::same_value;

pub(super) fn accepted(name: &str, args: &Value) -> bool {
    matches!(
        name,
        "mijia_get_devices"
            | "mijia_get_properties"
            | "mijia_get_data_sources"
            | "mijia_snapshot"
            | "mijia_control_capabilities"
            | "mijia_climate"
            | "mijia_control"
    ) && args.get("automation").is_none()
}
fn ac_port(s: &str) -> Option<&'static str> {
    Some(match s {
        "power" => "2/1",
        "mode" => "2/2",
        "fault" => "2/3",
        "temperature" => "2/4",
        "fan" => "3/2",
        "roomTemperature" => "4/2",
        _ => return None,
    })
}
fn numeric(v: &Value) -> Option<u32> {
    v.as_u64()?.try_into().ok().filter(|n| *n > 0)
}
fn port(p: &Value) -> Option<String> {
    let s = numeric(&p["siid"])?;
    match (numeric(&p["piid"]), numeric(&p["aiid"])) {
        (Some(n), None) => Some(format!("{s}/{n}")),
        (None, Some(n)) => Some(format!("{s}/a{n}")),
        _ => None,
    }
}
pub(super) fn valid_port(s: &str) -> bool {
    if matches!(s, "light" | "temperature") {
        return true;
    }
    let integer = |s: &str| s.parse::<u32>().is_ok_and(|v| v > 0 && v.to_string() == s);
    s.split_once('/')
        .is_some_and(|(a, b)| integer(a) && integer(b.strip_prefix('a').unwrap_or(b)))
}
fn timed_out(p: &Value) -> bool {
    matches!(
        p["error"].as_str(),
        Some("timeout" | "budget_exhausted" | "deadline_exceeded")
    ) || matches!(
        p["reason"].as_str(),
        Some("timeout" | "batch_deadline" | "budget_exhausted")
    )
}

#[derive(Default)]
struct Call {
    online: Option<bool>,
    fault: Option<bool>,
    devices_failed: bool,
    timeout: bool,
    ports: Index<Counter>,
}
impl Call {
    fn control(&mut self, label: String, item: &Value, execute: bool) {
        let v = self.ports.entry(label).or_default();
        if timed_out(item) {
            v.timeouts = 1;
            v.failures = 1;
        }
        match item["status"].as_str() {
            Some("preview") if !execute => v.previews += 1,
            Some("verified")
                if execute
                    && !item["actual"].is_null()
                    && same_value(&item["actual"], &item["value"])
                    && item["readbackTransport"] == item["transport"]
                    && matches!(
                        item["transport"].as_str(),
                        Some("native_miio" | "native_mips" | "geek_bridge" | "ha_adapter")
                    ) =>
            {
                v.verified_writes += 1
            }
            Some("accepted") if execute && item["aiid"].is_u64() => v.accepted_actions += 1,
            Some("unchanged") if execute => v.unchanged += 1,
            Some("sampled")
                if execute
                    && !item["actual"].is_null()
                    && item["readbackTransport"] == "geek_bridge" =>
            {
                v.read_samples += 1
            }
            Some("denied" | "rejected") => v.denied += 1,
            Some("uncertain" | "mismatch" | "verified") => {
                v.uncertain += 1;
                v.failures = 1
            }
            _ => {}
        }
    }
    fn read(&mut self, p: &Value) {
        let Some(label) = port(p) else { return };
        let v = self.ports.entry(label).or_default();
        if p["error"].is_string() || p["stale"] == true || p["value"].is_null() {
            v.failures = 1;
            v.timeouts = u64::from(timed_out(p));
        } else if p["cached"] == true || p["source"] == "hub_event" {
            v.cached_samples = 1;
        } else if p["source"] == "hub"
            && matches!(p["transport"].as_str(), Some("native_mips" | "ha_adapter"))
        {
            v.read_samples = 1;
            if p["name"] == "fault" {
                self.fault = p["faultActive"]
                    .as_bool()
                    .or_else(|| p["value"].as_bool())
                    .or_else(|| p["value"].as_u64().map(|x| x > 0));
            }
        }
    }
    fn ac(&mut self, d: &Value) {
        self.online = d["online"].as_bool();
        self.devices_failed =
            self.online == Some(false) || d["errors"].is_array() || d["error"].is_string();
        self.timeout = timed_out(d);
        for key in [
            "power",
            "mode",
            "fault",
            "temperature",
            "fan",
            "roomTemperature",
        ] {
            let name = ac_port(key).unwrap();
            let counter = self.ports.entry(name.into()).or_default();
            if d["allowed"]
                .as_array()
                .is_some_and(|p| p.iter().any(|a| a == key))
            {
                counter.eligible = 1
            }
            if d["online"] == true && (d[key].is_boolean() || d[key].is_number()) {
                counter.read_samples = 1;
                if key == "fault" {
                    self.fault = d[key].as_u64().map(|n| n != 0)
                }
            }
        }
    }
}

fn rows<'a>(v: &'a Value, field: &str) -> impl Iterator<Item = &'a Value> {
    v[field].as_array().into_iter().flatten()
}

fn collect(hub: HubIdentity, name: &str, reply: &Value, execute: bool) -> Index<Call> {
    let mut items = Index::<Call>::new();
    for d in rows(reply, "devices").take(MAX_DEVICES + 1) {
        if name == "mijia_climate" {
            if let Some(k) = d["deviceKey"].as_str().filter(|k| super::key(k))
                && d["transport"] == "native_miio"
            {
                items.entry(digest(hub, "vrf", k)).or_default().ac(d);
            }
            continue;
        }
        let Some(did) = d["did"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
        else {
            continue;
        };
        let row = items.entry(digest(hub, "hub", did)).or_default();
        row.online = d["online"].as_bool();
        if name == "mijia_control_capabilities" {
            for p in rows(d, "properties")
                .chain(rows(d, "actions"))
                .take(MAX_PORTS + 1)
            {
                if let Some(label) = port(p) {
                    row.ports.entry(label).or_default().eligible = u64::from(p["allowed"] == true);
                }
            }
        } else if matches!(name, "mijia_get_properties" | "mijia_snapshot") {
            row.timeout = timed_out(d);
            row.devices_failed = row.timeout;
            for p in rows(d, "properties").take(MAX_PORTS + 1) {
                row.read(p)
            }
        }
    }
    if name == "mijia_control" && reply["localOnly"] == true {
        for item in rows(reply, "items").take(32) {
            if item["transport"] == "geek_bridge" {
                if let Some(k) = item["name"].as_str()
                    && let Some(kind @ ("light" | "temperature")) = item["kind"].as_str()
                {
                    items.entry(digest(hub, "bridge", k)).or_default().control(
                        kind.into(),
                        item,
                        execute,
                    )
                }
            } else if let Some(did) = item["did"].as_str()
                && let Some(addr) = port(item)
            {
                items
                    .entry(digest(hub, "hub", did))
                    .or_default()
                    .control(addr, item, execute)
            }
        }
    }
    if name == "mijia_climate" && reply["transport"] == "native_miio" && reply["localOnly"] == true
    {
        for item in rows(reply, "changes").chain(reply.get("change")) {
            if let Some(k) = item["deviceKey"].as_str()
                && let Some(d) = items.get_mut(&digest(hub, "vrf", k))
                && let Some(port) = item["property"].as_str().and_then(ac_port)
            {
                d.control(port.into(), item, execute)
            }
        }
    }
    items
}
fn complete(c: &mut Counter, latency: u64) {
    c.calls = 1;
    c.latency_ms = latency;
    c.max_latency_ms = latency;
    c.failures = c.failures.min(1);
    c.timeouts = c.timeouts.min(1);
}
impl Device {
    fn record(&mut self, call: Call, elapsed: u64, now: u64, limited: &mut bool) -> Counter {
        let mut c = Counter::default();
        for (id, mut delta) in call.ports {
            if self.ports.len() >= MAX_PORTS && !self.ports.contains_key(&id) {
                *limited = true;
                continue;
            }
            let p = self.ports.entry(id).or_default();
            complete(&mut delta, elapsed);
            p.last_seen = now;
            if delta.read_samples > 0 {
                p.last_read = now
            }
            if delta.verified_writes > 0 {
                p.last_verified = now
            }
            if delta.eligible > 0 {
                p.last_eligible = now
            }
            p.total.add(&delta);
            c.add(&delta);
        }
        self.last_seen = now;
        if let Some(online) = call.online
            && self
                .last_online
                .replace(online)
                .is_some_and(|v| v != online)
        {
            c.online_transitions = 1
        }
        match call.fault {
            Some(true) => {
                c.fault_incidents = u64::from(self.last_fault.is_none());
                self.last_fault = Some(now)
            }
            Some(false) => self.last_fault = None,
            None => {}
        }
        if call.timeout {
            c.timeouts = 1
        }
        if call.devices_failed || c.timeouts > 0 || c.failures > 0 {
            c.failures = 1;
        }
        // One unsupported/slow field in a broad snapshot is not a whole-device outage.
        if c.read_samples > 0 || c.verified_writes > 0 {
            self.consecutive_failures = 0;
            self.last_failure = None;
        } else if c.failures > 0 && (c.timeouts > 0 || call.devices_failed || c.uncertain > 0) {
            if self
                .last_failure
                .and_then(|at| now.checked_sub(at))
                .is_none_or(|gap| gap >= 3_600_000)
            {
                self.consecutive_failures = 0;
            }
            self.last_failure = Some(now);
            self.consecutive_failures = self.consecutive_failures.saturating_add(1)
        }
        complete(&mut c, elapsed);
        self.total.add(&c);
        accumulate(&mut self.daily, now, &c);
        c
    }
}

impl Book {
    pub(super) fn observe(
        &mut self,
        hub: HubIdentity,
        name: &str,
        args: &Value,
        reply: &Value,
        elapsed: u64,
        now: u64,
    ) -> bool {
        let mut global = Counter::default();
        let execute = args["execute"] == true && reply["execute"] == true;
        for (id, row) in collect(hub, name, reply, execute) {
            if self.devices.len() >= MAX_DEVICES && !self.devices.contains_key(&id) {
                self.limited = true;
                continue;
            }
            let device = self.devices.entry(id).or_default();
            global.add(&device.record(row, elapsed, now, &mut self.limited))
        }
        if reply["timeout"] == true {
            global.failures = 1;
            global.timeouts = 1
        }
        complete(&mut global, elapsed);
        self.total.add(&global);
        accumulate(&mut self.daily, now, &global);
        global.verified_writes + global.accepted_actions + global.uncertain > 0
    }
}
