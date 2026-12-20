//! Dedicated VRF path. The Geek Edition roster contains only the parent.
//! A bounded child roster comes from the independently paired local adapter.
use super::{Address, Command, Inventory, Reader, paired, valid_text};
use crate::{Error, Result};
use serde_json::{Value, json};
use std::collections::HashSet;
use tokio::time::{Duration, sleep, timeout};

mod native;
pub use native::{VrfRoster, VrfUnit, native};

const MODEL: &str = "090615.aircondition.ktf";
const GATEWAY: &str = "090615.gateway.ktvrf";
const READ: Duration = Duration::from_secs(13);
const FIELDS: [(&str, u32, u32); 6] = [
    ("power", 2, 1),
    ("mode", 2, 2),
    ("fault", 2, 3),
    ("temperature", 2, 4),
    ("fan", 3, 2),
    ("roomTemperature", 4, 2),
];
const MODES: [&str; 4] = ["制冷", "制热", "送风", "除湿"];
const FANS: [&str; 4] = ["自动", "低风", "中风", "高风"];

fn normalize(key: &str, v: &Value) -> Option<Value> {
    if key == "power" {
        return v.as_bool().map(Value::Bool);
    }
    let n = v.as_f64()?;
    if n.fract() != 0.0 {
        return None;
    }
    let (min, max) = match key {
        "mode" | "fan" => (0., 3.),
        "temperature" => (16., 32.),
        "roomTemperature" => (-50., 100.),
        "fault" => (0., 255.),
        _ => return None,
    };
    (min..=max).contains(&n).then(|| json!(n as i32))
}

fn port(did: &str, key: &str) -> Option<Address> {
    if !matches!(key, "power" | "temperature" | "mode" | "fan") {
        return None;
    }
    let (_, siid, piid) = *FIELDS.iter().find(|(name, _, _)| *name == key)?;
    Some(Address::Property {
        did: did.into(),
        siid,
        piid,
    })
}

struct Unit {
    did: String,
    state: Value,
}

fn parse(reply: &Value, parent: &str, reader: &dyn Reader) -> Result<Vec<Unit>> {
    let invalid = || Error::Protocol("VRF route or child binding");
    if !parent.bytes().all(|b| b.is_ascii_digit())
        || parent.is_empty()
        || reply["route"] != "vrf_lan"
        || reply["parent"] != parent
    {
        return Err(invalid());
    }
    let list = reply["devices"]
        .as_array()
        .filter(|v| (1..=16).contains(&v.len()))
        .ok_or_else(invalid)?;
    let mut seen = HashSet::new();
    let mut names = HashSet::new();
    let mut units = Vec::new();
    for row in list {
        let did = row["did"].as_str().ok_or_else(invalid)?;
        let prefix = format!("proxy.{parent}.");
        let suffix = did.strip_prefix(&prefix).ok_or_else(invalid)?;
        let name = row["name"]
            .as_str()
            .filter(|s| valid_text(s, 128))
            .ok_or_else(invalid)?;
        let room = row["roomName"]
            .as_str()
            .filter(|s| valid_text(s, 128))
            .ok_or_else(invalid)?;
        if !(1..=20).contains(&suffix.len())
            || !suffix.bytes().all(|b| b.is_ascii_digit())
            || !seen.insert(did)
            || !names.insert(name)
            || row["model"] != MODEL
        {
            return Err(invalid());
        }
        let mut state =
            json!({"name":name,"roomName":room,"model":MODEL,"online":row["online"]==true});
        let mut errors = Vec::new();
        let mut allowed = Vec::new();
        for (key, s, p) in FIELDS {
            if row["online"] == true
                && let Some(v) = normalize(key, &row["values"][format!("{s}/{p}")])
            {
                if let Some(idx) = v.as_u64() {
                    match key {
                        "mode" => state["modeName"] = json!(MODES[idx as usize]),
                        "fan" => state["fanName"] = json!(FANS[idx as usize]),
                        _ => {}
                    }
                }
                state[key] = v;
                if port(did, key).is_some_and(|a| reader.allows(&a)) {
                    allowed.push(key);
                }
            } else {
                errors.push(key);
            }
        }
        state["transport"] = json!(if reply["transport"] == "native_miio" {
            "native_miio"
        } else {
            "ha_adapter"
        });
        state["allowed"] = json!(allowed);
        if !errors.is_empty() {
            state["errors"] = json!(errors);
        }
        if let Some(e) = row["error"].as_str().filter(|e| {
            matches!(
                *e,
                "local_read_failed"
                    | "invalid_reply"
                    | "no_local_route"
                    | "incomplete_properties"
                    | "budget_exhausted"
            )
        }) {
            state["error"] = json!(e);
        }
        units.push(Unit {
            did: did.into(),
            state,
        });
    }
    Ok(units)
}

async fn read(reader: &dyn Reader, parent: &str, did: Option<&str>) -> Result<Vec<Unit>> {
    let mut request = json!({"op":"vrf_read"});
    if let Some(expected) = did {
        request["did"] = json!(expected);
    }
    let result = timeout(READ, reader.fetch(request))
        .await
        .map_err(|_| Error::Timeout("VRF local read"))??;
    let mut units = parse(&result, parent, reader)?;
    if let Some(id) = did
        && (units.len() != 1 || units[0].did != id)
    {
        return Err(Error::Protocol("VRF readback device"));
    }
    if let Some(roster) = reader.native_vrf() {
        roster.verify(reader.identity(), parent, &mut units, did.is_some())?;
    }
    Ok(units)
}

async fn execute(
    reader: &dyn Reader,
    inv: Option<&Inventory>,
    parent: &str,
    unit: &mut Unit,
    field: &str,
    address: Address,
    change: &mut Value,
) -> &'static str {
    let valid = || match inv {
        Some(inv) => paired(inv, reader),
        None => reader.native_vrf().is_some_and(|r| r.parent == parent),
    };
    if !valid() || !reader.allows(&address) {
        return "denied";
    }
    let cmd = Command {
        address,
        input: change["value"].clone(),
    };
    let request = if inv.is_some() {
        reader.control(cmd)
    } else {
        reader.control_vrf(cmd, change["before"].clone())
    };
    let result = timeout(Duration::from_secs(7), request).await;
    let accepted = match result {
        Ok(Ok(r)) if r["status"] == "rejected" && r["reason"] == "property_changed" => {
            change["reason"] = json!("property_changed");
            return "rejected";
        }
        Ok(Ok(r)) if r["status"] == "rejected" => return "rejected",
        Ok(Err(Error::NotSent(_))) => return "rejected",
        Ok(Ok(r)) => {
            r["status"] == "accepted" && (inv.is_some() || r["transport"] == "native_miio")
        }
        _ => false,
    };
    if !accepted {
        change["reason"] = json!("missing_ack_do_not_retry");
    }
    // One send only. Refresh state independently, including on loss of a receipt.
    for ms in [220, 600] {
        sleep(Duration::from_millis(ms)).await;
        if !valid() {
            break;
        }
        let Ok(mut new) = read(reader, parent, Some(&unit.did)).await else {
            break;
        };
        if !valid()
            || new[0].state["name"] != unit.state["name"]
            || new[0].state["deviceKey"] != unit.state["deviceKey"]
        {
            break;
        }
        *unit = new.remove(0);
        let Some(actual) = unit.state.get(field) else {
            break;
        };
        change["readbackTransport"] = unit.state["transport"].clone();
        if change["readbackTransport"] != change["transport"] {
            change["reason"] = json!("readback_transport_mismatch");
            return "uncertain";
        }
        change["actual"] = actual.clone();
        if !accepted {
            return "uncertain";
        }
        if actual == &change["value"] {
            return "verified";
        }
    }
    if accepted && change.get("actual").is_some() {
        "mismatch"
    } else {
        "uncertain"
    }
}

pub async fn run(inv: &Inventory, source: Option<&dyn Reader>, args: &Value) -> Result<Value> {
    let reader = source
        .filter(|r| paired(inv, *r))
        .ok_or(Error::Unavailable("paired local VRF reader"))?;
    if reader.native_vrf().is_some() {
        return native(reader, args).await;
    }
    if ["steps", "deviceKey", "before"]
        .iter()
        .any(|k| args.get(k).is_some())
    {
        return Err(Error::Unavailable("guarded control requires native VRF"));
    }
    let execute_now = args["execute"] == true;
    let field = args.get("property").and_then(Value::as_str);
    let device = args.get("device").and_then(Value::as_str).map(str::trim);
    if field.is_some() != args.get("value").is_some()
        || (field.is_some() && device.is_none())
        || (field.is_none() && execute_now)
        || device == Some("")
    {
        return Err(Error::Invalid("VRF device/property/value"));
    }
    let registry = if execute_now {
        inv.refresh_devices().await?
    } else {
        inv.devices(&[]).await?
    };
    let mut gateways = registry.iter().filter(|(_, d)| d["model"] == GATEWAY);
    let (parent, _) = gateways
        .next()
        .ok_or(Error::Unavailable("VRF gateway missing"))?;
    if gateways.next().is_some() {
        return Err(Error::Conflict("ambiguous VRF gateway"));
    }
    let mut units = read(reader, parent, None).await?;
    if !paired(inv, reader) {
        return Err(Error::Conflict("VRF session changed"));
    }
    if let Some(token) = device {
        units.retain(|u| {
            let name = u.state["name"].as_str().unwrap_or_default();
            name == token || name.strip_suffix("空调") == Some(token)
        });
        if units.len() != 1 {
            return Err(Error::Invalid("unknown or ambiguous VRF unit"));
        }
    }
    let mut report = json!({"localOnly":true,"route":"vrf_lan","transport":units[0].state["transport"],"execute":execute_now,"count":units.len()});
    let mut complete = units.iter().all(|u| u.state.get("errors").is_none());
    if let Some(key) = field {
        let unit = &mut units[0];
        let address = port(&unit.did, key).ok_or(Error::Invalid("VRF control property"))?;
        let value =
            normalize(key, &args["value"]).ok_or(Error::Invalid("VRF control value or step"))?;
        let mut change = json!({"transport":unit.state["transport"],"device":unit.state["name"],"property":key,"value":value,"before":unit.state[key]});
        let status = if !reader.allows(&address) {
            change["reason"] = json!("not_authorized");
            "denied"
        } else if unit.state.get(key).is_none() {
            change["reason"] = json!("unconfirmed_local_property");
            "denied"
        } else if execute_now {
            execute(reader, Some(inv), parent, unit, key, address, &mut change).await
        } else {
            "preview"
        };
        change["status"] = json!(status);
        complete = matches!(status, "verified" | "preview");
        report["change"] = change;
    }
    report["complete"] = json!(complete);
    report["devices"] = Value::Array(units.into_iter().map(|u| u.state).collect());
    Ok(report)
}
