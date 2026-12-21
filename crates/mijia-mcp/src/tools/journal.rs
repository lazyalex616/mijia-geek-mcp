//! Observe only the local MIPS feed and the connected Geek hub log.
//! Drop arguments, strings, unknown fields and unverified devices before storage.
use super::*;
fn identifier(v: &str) -> bool {
    !v.is_empty() && v.len() <= 128 && !v.chars().any(char::is_control) && !v.contains("://")
}
fn log_events(raw: &str, now: u64, from: u64) -> Vec<Value> {
    let mut out = Vec::new();
    let mut oldest = now;
    for text in raw.lines().rev().take(6000) {
        let mut fields = text.splitn(7, '|');
        let (Some(_), Some(t), Some(kind), Some(rule), Some(node), Some(tail)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        let Ok(at) = t.parse::<u64>() else { continue };
        if at > now || !identifier(rule) || !identifier(node) || !matches!(kind, "i" | "l") {
            continue;
        }
        oldest = oldest.min(at);
        if at < from.saturating_sub(2000) {
            continue;
        }
        if kind == "l" {
            if identifier(tail) && node.contains('.') && tail.contains('.') {
                out.push(json!({"kind":"link","at":at,"rule":rule,"source":node,"target":tail}));
            }
        } else {
            let k = if tail == "success" && fields.next().is_none() {
                "receipt"
            } else {
                "input"
            };
            out.push(json!({"kind":k,"at":at,"rule":rule,"nodeId":node}));
        }
    }
    if oldest > from && out.len() >= 500 {
        out.push(json!({"kind":"gap","source":"logs","at":now,"from":from.min(now)}))
    }
    out.reverse();
    out
}
impl Operations {
    pub(super) async fn watch_journal(self: Arc<Self>) {
        let (Some(reader), Some(db)) = (self.reader.as_deref(), self.state.archive()) else {
            return;
        };
        let hub = reader.identity();
        let mut cursor = String::new();
        let mut since = 0;
        let mut interrupted = true;
        let mut last_signal_poll = self.clock.millis();
        let mut last_poll = 0;
        loop {
            tokio::time::sleep(Duration::from_secs(4)).await;
            if self.native_allowed(reader).is_err() {
                interrupted = true;
                continue;
            }
            let Ok(session) = self.device_session() else {
                interrupted = true;
                continue;
            };
            if session.inventory.lease().hub.identity() != Some(hub) {
                interrupted = true;
                continue;
            }
            let Ok(page) = reader.fetch(json!({"op":"signals","cursor":cursor})).await else {
                interrupted = true;
                continue;
            };
            let mut records = Vec::new();
            let now = self.clock.millis();
            if interrupted || page["gap"] == true {
                records.push(json!({"kind":"gap","source":if interrupted {"all"}else{"signals"},"at":now,"from":last_signal_poll.min(now)}))
            }
            if let Some(rows) = page["items"].as_array().filter(|v| !v.is_empty()) {
                let Ok(roster) = session.inventory.devices(&[]).await else {
                    interrupted = true;
                    continue;
                };
                for row in rows {
                    let Some(did) = row["did"]
                        .as_str()
                        .filter(|s| roster.contains_key(*s) && identifier(s))
                    else {
                        continue;
                    };
                    if row["source"] == "hub_signal"
                        && row["transport"] == "native_mips"
                        && row["observedAt"].as_u64().is_some_and(|at| at <= now)
                    {
                        records.push(json!({"kind":"signal","at":row["observedAt"],"did":did,"siid":row["siid"],"eiid":row["eiid"],"eventId":row["eventId"]}));
                    }
                }
            }
            let mut until = since;
            if now.saturating_sub(last_poll) >= 60_000 {
                last_poll = now;
                if let Some(lease) = self
                    .connections
                    .active()
                    .filter(|l| l.hub.identity() == Some(hub))
                {
                    if let Ok(Value::String(raw)) = lease
                        .hub
                        .read(ReadMethod::GetLog, json!({"num":0}), Duration::from_secs(5))
                        .await
                    {
                        records.extend(log_events(
                            &raw,
                            now,
                            since.max(now.saturating_sub(10 * 60_000)),
                        ));
                        until = now;
                    } else {
                        records.push(json!({"kind":"gap","source":"logs","at":now,"from":since.max(now.saturating_sub(600_000)).min(now)}))
                    }
                } else {
                    records.push(json!({"kind":"gap","source":"logs","at":now,"from":since.max(now.saturating_sub(600_000)).min(now)}))
                }
            }
            if !records.is_empty() {
                let db = db.clone();
                if !matches!(
                    tokio::task::spawn_blocking(move || db.record_events(hub, records, now)).await,
                    Ok(Ok(()))
                ) {
                    interrupted = true;
                    continue;
                }
            }
            last_signal_poll = now;
            interrupted = false;
            since = until;
            if let Some(next) = page["cursor"].as_str() {
                cursor = next.to_owned()
            }
        }
    }
}
#[test]
fn drops_private_log_payloads() {
    let log = "x|111|i|demo|test|hello world|secret\nx|120|i|demo|x|success\nx|125|l|demo|a.output|c.input\nx|900|i|bad|x|success";
    let rows = log_events(log, 130, 0);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1]["kind"], "receipt");
    assert!(!json!(rows).to_string().contains("hello"));
}
