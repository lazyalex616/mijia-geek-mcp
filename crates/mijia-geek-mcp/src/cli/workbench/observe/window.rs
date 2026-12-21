//! Query fixed, bounded windows of the local journal. Keep only the input
//! channels needed by these graphs. Do not retain free text or graph logs.
use super::*;

const PROTOCOL: Error = Error::Protocol("invalid local observation page");
const PAGE: u64 = 500;
const MAX_PAGES: usize = 64;
const OVERLAP: u64 = 120_000;
const LAG: u64 = 60_000;

async fn page(c: &dyn Tools, hub: &str, args: Value) -> Result<Value> {
    let mut response = c.call("mijia_status", args).await?;
    let page = response["local"].take();
    if page["hubKey"] != hub {
        return Err(Error::Replaced);
    }
    if page["truncated"] == true
        || page["complete"] == false
        || page["archiveUnavailable"] == true
        || !page["items"].is_array()
    {
        return Err(PROTOCOL);
    }
    Ok(page)
}
pub(super) async fn now(c: &dyn Tools, hub: &str) -> Result<u64> {
    let p = page(
        c,
        hub,
        json!({"section":"journal","property":"samples","minutes":1,"limit":1}),
    )
    .await?;
    p["to"]
        .as_u64()
        .filter(|t| *t >= 31_536_000_000)
        .ok_or(PROTOCOL)
}
#[derive(Default)]
struct PageSet {
    readings: Vec<Value>,
    events: Vec<Value>,
    gaps: Vec<Value>,
    samples_limited: bool,
    events_limited: bool,
}
fn timestamp(v: &Value) -> Result<u64> {
    v["observedAt"]
        .as_u64()
        .or_else(|| v["at"].as_u64())
        .ok_or(PROTOCOL)
}
impl PageSet {
    fn collect(&mut self, props: &Interests, kind: &str, v: &Value) -> Result<()> {
        let at = timestamp(v)?;
        if kind == "events" {
            match v["kind"].as_str() {
                Some("gap") => {
                    let source = v["source"]
                        .as_str()
                        .filter(|s| matches!(*s, "logs" | "signals"))
                        .unwrap_or("all");
                    self.gaps.push(json!({"kind":"gap","at":at,"source":source,"from":v["from"].as_u64().unwrap_or(at)}));
                    return Ok(());
                }
                Some("link" | "receipt" | "input") => return Ok(()),
                Some("signal") => {}
                _ => return Err(PROTOCOL),
            }
        }
        let did = v["did"].as_str().ok_or(PROTOCOL)?;
        let s = v["siid"].as_u64().ok_or(PROTOCOL)?;
        if kind == "events" {
            let e = v["eiid"].as_u64().ok_or(PROTOCOL)?;
            if props.signals.contains(&(did.to_owned(), s, e)) {
                self.events
                    .push(json!({"at":at,"did":did,"siid":s,"eiid":e}));
            }
        } else {
            let p = v["piid"].as_u64().ok_or(PROTOCOL)?;
            if props.props.contains(&(did.to_owned(), s, p)) {
                if !(v["value"].is_boolean() || v["value"].is_number())
                    || v["cached"] == true
                    || v["stale"] == true
                    || !v["error"].is_null()
                {
                    return Err(PROTOCOL);
                }
                self.readings
                    .push(json!({"observedAt":at,"did":did,"siid":s,"piid":p,"value":v["value"]}));
            }
        }
        Ok(())
    }
    async fn fetch(
        &mut self,
        c: &dyn Tools,
        hub: &str,
        inputs: &Interests,
        kind: &str,
        from: u64,
        to: u64,
    ) -> Result<bool> {
        let minutes = (to - from).div_ceil(60_000).max(1);
        let mut cursor = format!("{to}.{to}.{}", i64::MAX);
        let mut previous = to;
        for _ in 0..MAX_PAGES {
            let p=page(c,hub,json!({"section":"journal","property":kind,"minutes":minutes,"limit":PAGE,"cursor":cursor})).await?;
            if p["to"] != to || p["from"] != to - minutes * 60_000 {
                return Err(PROTOCOL);
            }
            if p["retentionLimited"] != false {
                if kind == "samples" {
                    self.samples_limited = true
                } else {
                    self.events_limited = true
                }
            }
            let items = p["items"].as_array().ok_or(PROTOCOL)?;
            if items.len() > PAGE as usize {
                return Err(PROTOCOL);
            }
            for item in items {
                let at = timestamp(item)?;
                if at > previous {
                    return Err(PROTOCOL);
                }
                if at < from {
                    return Ok(true);
                }
                previous = at;
                self.collect(inputs, kind, item)?;
            }
            if p["cursor"].is_null() {
                return Ok(true);
            }
            let next = p["cursor"]
                .as_str()
                .filter(|s| !s.is_empty() && *s != cursor)
                .ok_or(PROTOCOL)?;
            if items.is_empty() {
                return Err(PROTOCOL);
            }
            cursor = next.to_owned();
        }
        Ok(false)
    }
    fn merge(self, record: &mut Value, from: u64, to: u64) -> Result<()> {
        let previous = record["to"].as_u64().unwrap_or(from);
        let (mut samples_lost, mut events_lost, mut unknown) = (false, false, false);
        for (key, batch) in [
            ("readings", self.readings),
            ("events", self.events),
            ("gapDetails", self.gaps),
        ] {
            let stream = record[key].as_array_mut().ok_or(STORE)?;
            // Replace only the overlapping suffix. Two identical events
            // within the same millisecond must remain distinct.
            let cut = stream.partition_point(|v| timestamp(v).is_ok_and(|t| t < from));
            // Losing already collected measurements in the overlap is a
            // discontinuity, even if the current archive claims no eviction.
            if cut < stream.len() {
                let mut available = std::collections::BTreeMap::<String, usize>::new();
                for v in batch
                    .iter()
                    .filter(|v| timestamp(v).is_ok_and(|t| t <= previous))
                {
                    *available.entry(v.to_string()).or_default() += 1;
                }
                for old in &stream[cut..] {
                    match available.get_mut(&old.to_string()) {
                        Some(n) if *n > 0 => *n -= 1,
                        _ if key == "readings" => samples_lost = true,
                        _ if key == "events" || old["source"] == "signals" => events_lost = true,
                        _ if old["source"] == "logs" => {}
                        _ => unknown = true,
                    }
                }
            }
            stream.truncate(cut);
            stream.extend(batch.into_iter().rev());
        }
        if unknown {
            record["historyIncomplete"] = json!(true);
        }
        record["gaps"] = json!(record["gapDetails"].as_array().ok_or(STORE)?.len());
        record["sampleRetentionLimited"] =
            json!(samples_lost || self.samples_limited || record["sampleRetentionLimited"] == true);
        record["eventRetentionLimited"] =
            json!(events_lost || self.events_limited || record["eventRetentionLimited"] == true);
        record["to"] = json!(to);
        Ok(())
    }
}
pub(super) enum Progress {
    Wait,
    Updated,
    Capacity,
}
pub(super) async fn extend(
    c: &dyn Tools,
    hub: &str,
    inputs: &Interests,
    until: u64,
    record: &mut Value,
) -> Result<Progress> {
    let start = record["from"].as_u64().ok_or(STORE)?;
    let prior = record["to"].as_u64().unwrap_or(start);
    let mut end = now(c, hub)
        .await?
        .saturating_sub(LAG)
        .min(until)
        .min(prior + 6 * HOUR);
    // Larger runs still poll the journal head on each tick, but do not
    // rewrite a growing month-long checkpoint every few minutes.
    let cadence = match until.saturating_sub(start) {
        n if n <= HOUR => 0,
        n if n <= 24 * HOUR => 15 * 60_000,
        _ => HOUR,
    };
    if end <= prior || (end < until && end - prior < cadence && record["to"].is_number()) {
        return Ok(Progress::Wait);
    }
    let mut from = start.max(prior.saturating_sub(OVERLAP));
    loop {
        let mut batch = PageSet::default();
        if (inputs.props.is_empty() || batch.fetch(c, hub, inputs, "samples", from, end).await?)
            && batch.fetch(c, hub, inputs, "events", from, end).await?
        {
            batch.merge(record, from, end)?;
            let count = ["readings", "events", "gapDetails"]
                .iter()
                .filter_map(|k| record[*k].as_array())
                .map(Vec::len)
                .sum::<usize>();
            if count > 100_000 || record.to_string().len() > 18 * 1024 * 1024 {
                return Ok(Progress::Capacity);
            }
            return Ok(Progress::Updated);
        }
        // Extremely noisy homes need smaller pages; never accept a hole.
        if end - prior > 60_000 {
            end = prior + (end - prior) / 2
        } else if from < prior {
            from = prior + 1
        } else {
            return Ok(Progress::Capacity);
        }
    }
}
