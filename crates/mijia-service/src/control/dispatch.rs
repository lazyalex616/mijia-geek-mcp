//! Exactly one send attempt per authorized address. Never retry a mutation,
//! including when a readback matches the desired value after a lost reply.

use super::{Address, Command, Inventory, Reader, paired, same_value};
use crate::{Error, samples::hub_transport};
use serde_json::{Value, json};
use tokio::time::{Duration, Instant, sleep, timeout_at};

async fn readback(
    inv: &Inventory,
    source: &dyn Reader,
    address: &Address,
    deadline: Instant,
) -> Option<(Value, Option<&'static str>)> {
    if !paired(inv, source) || Instant::now() >= deadline {
        return None;
    }
    let read = json!({"op":"read","allowHa":false,"items":[address]});
    let reply = timeout_at(deadline, source.fetch(read)).await.ok()?.ok()?;
    let [item] = reply["items"].as_array()?.as_slice() else {
        return None;
    };
    if !paired(inv, source)
        || item["source"] != "hub"
        || item.get("error").is_some()
        || item["stale"] == true
        || Address::from_port(item["did"].as_str()?, item).as_ref() != Some(address)
    {
        return None;
    }
    let value = item.get("value")?;
    (value.is_boolean() || value.is_number())
        .then(|| (value.clone(), hub_transport(&item["transport"])))
}

async fn attempt(
    inv: &Inventory,
    source: &dyn Reader,
    command: Command,
    row: &mut Value,
    end: Instant,
) -> &'static str {
    let address = command.address.clone();
    if !paired(inv, source) || !source.allows(&address) {
        row["reason"] = json!("no_local_route");
        return "skipped";
    }
    let deadline = end.min(Instant::now() + Duration::from_secs(8));
    let accepted = match timeout_at(deadline, source.control(command)).await {
        Ok(Err(Error::NotSent(_))) => return "rejected",
        Ok(Ok(reply)) => {
            if let Some(via) = hub_transport(&reply["transport"]) {
                if hub_transport(&row["transport"]).is_some_and(|t| t != via) {
                    row["reason"] = json!("receipt_transport_mismatch");
                    return "uncertain";
                }
                row["transport"] = json!(via);
            }
            if reply["rpcIdRewritten"] == true && reply["transport"] == "native_mips" {
                row["rpcIdRewritten"] = json!(true);
            }
            if let Some(code) = reply["code"].as_i64() {
                row["code"] = json!(code);
            }
            if reply["status"] == "rejected" {
                return "rejected";
            }
            reply["status"] == "accepted"
                && paired(inv, source)
                && reply
                    .get("code")
                    .is_none_or(|code| matches!(code.as_i64(), Some(0 | 1)))
        }
        _ => false,
    };
    if !accepted {
        row["reason"] = json!("missing_ack_do_not_retry");
    }
    if matches!(address, Address::Action { .. }) {
        return if accepted { "accepted" } else { "uncertain" };
    }
    let deadline = end.min(Instant::now() + Duration::from_secs(4));
    // Some gateways acknowledge before the actuator's state propagates.
    for delay in [100, 350] {
        let wait = Duration::from_millis(delay);
        if Instant::now() + wait >= deadline {
            break;
        }
        sleep(wait).await;
        let Some((value, via)) = readback(inv, source, &address, deadline).await else {
            break;
        };
        if let Some(actual) = via {
            row["readbackTransport"] = json!(actual);
            if hub_transport(&row["transport"]).is_some_and(|t| t != actual) {
                row["reason"] = json!("readback_transport_mismatch");
                return "uncertain";
            }
        }
        let matches = same_value(&value, &row["value"]);
        row["actual"] = value;
        if !accepted {
            break;
        }
        if matches {
            return "verified";
        }
    }
    if !accepted {
        "uncertain"
    } else if row.get("actual").is_some() {
        "mismatch"
    } else {
        row["reason"] = json!("readback_unavailable");
        "uncertain"
    }
}

pub(super) async fn run(
    inv: &Inventory,
    source: &dyn Reader,
    commands: Vec<(usize, Command)>,
    rows: &mut [Value],
) {
    // Preserve scene order. Do not dispatch later steps if any dependency
    // fails or the response budget can no longer accommodate a full attempt.
    let end = Instant::now() + Duration::from_secs(55);
    let mut stop = None;
    for (idx, command) in commands {
        let row = &mut rows[idx];
        if Instant::now() + Duration::from_secs(12) > end {
            stop.get_or_insert("batch_deadline");
        }
        if let Some(reason) = stop {
            row["status"] = json!("skipped");
            row["reason"] = json!(reason);
            continue;
        }
        let status = attempt(inv, source, command, row, end).await;
        row["status"] = json!(status);
        if !matches!(status, "verified" | "accepted") {
            stop = Some("previous_step_failed");
        }
    }
}
