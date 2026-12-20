//! Validate the exact device and property, including each batch step. A
//! partially executed plan still returns its receipts for inspection.
use super::{Error, Result, Value, key_ok, label};
use std::collections::HashSet;

pub(super) fn resolve<'a>(rows: &'a [Value], name: &Value) -> Option<&'a Value> {
    let token = name.as_str()?;
    let mut matches = rows.iter().filter(|row| {
        row["name"]
            .as_str()
            .is_some_and(|s| s == token || s.strip_suffix("空调") == Some(token))
    });
    let d = matches.next()?;
    matches.next().is_none().then_some(d)
}

fn same(a: &Value, b: &Value) -> bool {
    a == b || (a.is_number() && b.is_number() && a.as_f64() == b.as_f64())
}

fn valid_step(request: &Value, receipt: &Value, rows: &[Value], reply: &Value) -> bool {
    let Some(unit) = resolve(rows, &request["device"]) else {
        return false;
    };
    if unit["name"] != receipt["device"]
        || receipt["transport"] != reply["transport"]
        || request["property"] != receipt["property"]
        || !same(&request["value"], &receipt["value"])
        || unit.get("deviceKey").is_some() != receipt.get("deviceKey").is_some()
        || unit["deviceKey"] != receipt["deviceKey"]
        || request
            .get("deviceKey")
            .is_some_and(|k| k != &receipt["deviceKey"])
    {
        return false;
    }
    let status = receipt["status"].as_str().unwrap_or("");
    let execute = reply["execute"] == true;
    if reply["complete"] != true
        && matches!(
            status,
            "denied" | "skipped" | "uncertain" | "rejected" | "mismatch"
        )
    {
        return true;
    }
    if unit["online"] != true
        || request
            .get("before")
            .is_some_and(|v| !same(v, &receipt["before"]))
    {
        return false;
    }
    if !execute {
        return status == "preview";
    }
    receipt["readbackTransport"] == receipt["transport"]
        && (reply["complete"] != true
            || request["property"]
                .as_str()
                .and_then(|key| unit.get(key))
                .is_none_or(|v| same(v, &request["value"])))
        && same(&receipt["actual"], &request["value"])
        && (status == "verified"
            || (status == "unchanged" && same(&receipt["actual"], &receipt["before"])))
}

pub(in crate::cli) fn verify(request: &Value, reply: &Value) -> Result<()> {
    let execute = request["execute"] == true;
    let invalid = || {
        if execute {
            Error::Unknown("local AC write".into())
        } else {
            Error::Protocol("invalid local AC response")
        }
    };
    let rows = reply["devices"].as_array().ok_or_else(invalid)?;
    let native = reply["transport"] == "native_miio";
    // 0.6.x single-property calls predate stable keys. Never save a plan
    // from that shape or allow an all-devices expansion without keys.
    let unkeyed = request.get("steps").is_none()
        && request.get("deviceKey").is_none()
        && rows.iter().all(|r| r.get("deviceKey").is_none())
        && reply["change"].get("deviceKey").is_none();
    let mut names = HashSet::new();
    let mut keys = HashSet::new();
    if reply["localOnly"] != true
        || reply["route"] != "vrf_lan"
        || reply["execute"] != execute
        || !reply["complete"].is_boolean()
        || reply["truncated"] == true
        || !(1..=16).contains(&rows.len())
        || reply["count"].as_u64() != Some(rows.len() as u64)
        || (!native && reply["transport"] != "ha_adapter")
        || rows.iter().any(|r| {
            r["transport"] != reply["transport"]
                || !r["name"]
                    .as_str()
                    .is_some_and(|s| label(s) && names.insert(s))
                || (!unkeyed
                    && !r["deviceKey"]
                        .as_str()
                        .is_some_and(|k| key_ok(k) && keys.insert(k)))
        })
    {
        return Err(invalid());
    }
    if let Some(steps) = request["steps"].as_array() {
        let changes = reply["changes"].as_array().ok_or_else(invalid)?;
        let mut devices = HashSet::new();
        if !native
            || reply.get("change").is_some()
            || steps.len() != changes.len()
            || !steps.iter().zip(changes).all(|(step, receipt)| {
                devices.insert(receipt["device"].as_str());
                valid_step(step, receipt, rows, reply)
            })
            || devices.len() != rows.len()
        {
            return Err(invalid());
        }
    } else {
        if reply.get("changes").is_some()
            || (request.get("device").is_some()
                && (rows.len() != 1 || resolve(rows, &request["device"]).is_none()))
        {
            return Err(invalid());
        }
        if request.get("property").is_some() {
            if !valid_step(request, &reply["change"], rows, reply) {
                return Err(invalid());
            }
        } else if reply.get("change").is_some()
            || (reply["complete"] == true
                && rows
                    .iter()
                    .any(|r| r["online"] != true || r.get("errors").is_some()))
        {
            return Err(invalid());
        }
    }
    Ok(())
}
