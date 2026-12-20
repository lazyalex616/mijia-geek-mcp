//! A scene is a strict sequence. Resolve and preview every target before the first
//! write. A fresh condition check can only stop the sequence, never select a new target.
use super::{Error, Result, Tools, Value, climate, control, json};
use serde::Deserialize;
use std::{
    path::Path,
    time::{Duration, Instant},
};

const BAD: Error = Error::Invalid("scene plan or unverified target");
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    steps: Vec<Step>,
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Step {
    Devices { devices: Vec<Value> },
    Ac { ac: Vec<Value> },
    Delay { wait_ms: u64 },
    Condition { require: Condition },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Condition {
    device: String,
    property: String,
    equals: Value,
}
enum Prepared {
    Devices(Value),
    Ac(Value),
    Delay(u64),
    Condition(String, String, Value),
}
fn parse(raw: &str) -> Result<Plan> {
    let p: Plan = serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|_| BAD)?;
    let mut commands = 0;
    let mut delay = 0;
    for step in &p.steps {
        match step {
            Step::Devices { devices } | Step::Ac { ac: devices } => {
                if devices.is_empty() || devices.len() > 32 {
                    return Err(BAD);
                }
                commands += devices.len();
            }
            Step::Delay { wait_ms } if (1..=30000).contains(wait_ms) => delay += wait_ms,
            Step::Condition { require }
                if !require.device.trim().is_empty()
                    && !require.property.trim().is_empty()
                    && (require.equals.is_boolean()
                        || require.equals.is_number()
                        || require.equals.is_string()) => {}
            _ => return Err(BAD),
        }
    }
    if p.steps.len() > 32 || delay > 60000 || !(1..=32).contains(&commands) {
        return Err(BAD);
    }
    Ok(p)
}
async fn condition(
    client: &dyn Tools,
    device: &str,
    property: &str,
    expected: &Value,
) -> Result<(String, String, bool)> {
    let d = client
        .call(
            "mijia_get_properties",
            json!({"device":device,"properties":[property],"maxAgeSeconds":0}),
        )
        .await?;
    let unit = &d["devices"][0];
    let p = &unit["properties"][0];
    if d["complete"] != true
        || d["count"] != 1
        || p["source"] != "hub"
        || p["transport"] != "native_mips"
        || p["cached"] == true
        || p["stale"] == true
        || p.get("error").is_some()
    {
        return Err(BAD);
    }
    let id = unit["did"].as_str().ok_or(BAD)?.to_owned();
    let addr = format!(
        "{}/{}",
        p["siid"].as_u64().ok_or(BAD)?,
        p["piid"].as_u64().ok_or(BAD)?
    );
    Ok((
        id,
        addr,
        p["value"] == *expected
            || (expected.is_number() && expected.as_f64() == p["value"].as_f64()),
    ))
}
async fn prepare(client: &dyn Tools, step: Step) -> Result<(Prepared, Value)> {
    match step {
        Step::Delay { wait_ms } => Ok((Prepared::Delay(wait_ms), json!({"delay":wait_ms}))),
        Step::Condition { require: c } => {
            let (id, port, ok) = condition(client, &c.device, &c.property, &c.equals).await?;
            Ok((
                Prepared::Condition(id, port, c.equals),
                json!({"condition":ok,"complete":ok}),
            ))
        }
        Step::Ac { ac } => {
            let raw = Value::Array(ac).to_string();
            let mut req = climate::parse(&["batch", &raw], Some(false)).map_err(Error::Invalid)?;
            let report = climate::call(client, req.clone()).await?;
            if report["complete"] == true {
                for (idx, entry) in req["steps"]
                    .as_array_mut()
                    .ok_or(BAD)?
                    .iter_mut()
                    .enumerate()
                {
                    let r = &report["changes"][idx];
                    entry["device"] = r["device"].clone();
                    entry["deviceKey"] = json!(r["deviceKey"].as_str().ok_or(BAD)?);
                    entry["before"] = r["before"].clone();
                }
            }
            Ok((Prepared::Ac(req), report))
        }
        Step::Devices { devices } => {
            let raw = Value::Array(devices).to_string();
            let (mut req, _) = control::parse("scene", &["localPlan", &raw], Some(false))
                .map_err(Error::Invalid)?;
            let report = client.call("mijia_control", req.clone()).await?;
            control::verify(&req, &report)?;
            if report["complete"] == true {
                for (idx, entry) in req["items"]
                    .as_array_mut()
                    .ok_or(BAD)?
                    .iter_mut()
                    .enumerate()
                {
                    let r = &report["items"][idx];
                    let (field, port) = if entry.get("action").is_some() {
                        ("action", "aiid")
                    } else {
                        ("property", "piid")
                    };
                    entry["device"] = json!(format!("did:{}", r["did"].as_str().ok_or(BAD)?));
                    entry[field] = json!(format!(
                        "{}/{}",
                        r["siid"].as_u64().ok_or(BAD)?,
                        r[port].as_u64().ok_or(BAD)?
                    ));
                }
            }
            Ok((Prepared::Devices(req), report))
        }
    }
}
async fn dispatch(client: &dyn Tools, step: Prepared) -> Result<Value> {
    match step {
        Prepared::Delay(ms) => {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Ok(json!({"complete":true,"waitMs":ms}))
        }
        Prepared::Condition(d, p, v) => {
            let (actual_id, actual_port, ok) = condition(client, &d, &p, &v).await?;
            Ok(json!({"condition":ok,"complete":ok&&d==actual_id&&p==actual_port}))
        }
        Prepared::Ac(mut req) => {
            req["execute"] = json!(true);
            climate::call(client, req).await
        }
        Prepared::Devices(mut req) => {
            req["execute"] = json!(true);
            let report = client.call("mijia_control", req.clone()).await?;
            control::verify(&req, &report)?;
            Ok(report)
        }
    }
}
pub(super) async fn run(client: &dyn Tools, args: &Value) -> Result<Value> {
    let raw = control::load(Path::new(args["file"].as_str().ok_or(BAD)?), false)
        .map_err(Error::Invalid)?;
    evaluate(client, &raw, args["execute"] == true).await
}
pub(super) async fn validate(client: &dyn Tools, plan: &Value) -> Result<Value> {
    evaluate(client, &plan.to_string(), false).await
}
async fn evaluate(client: &dyn Tools, raw: &str, execute: bool) -> Result<Value> {
    let plan = parse(raw)?;
    let start = Instant::now();
    let mut prepared = vec![];
    let mut previews = vec![];
    for step in plan.steps {
        let (cmd, report) = prepare(client, step).await?;
        prepared.push(cmd);
        previews.push(report);
    }
    let ready = previews.iter().all(|p| p["complete"] != false);
    let mut receipts = vec![];
    let mut complete = ready;
    if execute && ready {
        for step in prepared {
            if !complete || start.elapsed() > Duration::from_secs(150) {
                complete = false;
                receipts.push(json!({"status":"skipped"}));
                continue;
            }
            let reply = dispatch(client, step)
                .await
                .unwrap_or(json!({"complete":false,"status":"unconfirmed","doNotRetry":true}));
            complete = reply["complete"] == true;
            receipts.push(reply);
        }
    }
    Ok(
        json!({"execute":execute,"preflight":previews,"receipts":receipts,"complete":complete,"localOnly":true,"atomic":false}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_execution_from_file_and_bounded_waits() {
        assert!(parse(r#"{"steps":[{"ac":[{}]},{"wait_ms":500},{"devices":[{}]}]}"#).is_ok());
        for bad in [
            r#"{"steps":[{"ac":[{}]}],"execute":true}"#,
            r#"{"steps":[{"wait_ms":60000},{"ac":[{}]}]}"#,
            r#"{"steps":[{"ac":[]}]}"#,
            r#"{"steps":[{"devices":[{}],"execute":true}]}"#,
        ] {
            assert!(parse(bad).is_err())
        }
    }
}
