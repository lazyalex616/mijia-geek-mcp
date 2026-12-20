//! Before cutover, exercise only dedicated LAN transports without signing in to
//! Geek Edition or sending mutations. Do not run beside an active NAS identity.
use mijia_gateway::{local::Central, vrf::Vrf};
use mijia_service::{Error, Result, telemetry::Reader};
use serde_json::{Value, json};
use std::{path::Path, process::ExitCode, time::Duration};

async fn check() -> Result<Value> {
    let trusted = std::env::var("MIJIA_TRUSTED_HUB_DID")
        .map_err(|_| Error::Invalid("pinned hub required"))?;
    let mut report = json!({"readOnly":true});
    if let Some(path) = std::env::var_os("MIJIA_VRF_FILE") {
        if !Path::new(&path).is_absolute() {
            return Err(Error::Invalid("private VRF path"));
        }
        let cfg = crate::account::read_bounded(Path::new(&path), 131072)?;
        let v = Vrf::new(&cfg, &trusted)?;
        let resp = v.fetch(json!({"op":"vrf_read"})).await?;
        let units = resp["devices"]
            .as_array()
            .ok_or(Error::Protocol("VRF roster"))?;
        let complete = units
            .iter()
            .filter(|d| d["values"].as_object().is_some_and(|v| v.len() == 6))
            .count();
        report["vrf"] =
            json!({"transport":resp["transport"],"units":units.len(),"complete":complete});
    }
    if let Some(path) = std::env::var_os("MIJIA_MIPS_IDENTITY_DIR") {
        let dir = std::path::PathBuf::from(path);
        let raw = crate::account::read_bounded(&dir.join("hub.json"), 262144)?;
        let hub = Central::new(&raw, dir, &trusted)?;
        let mut r = Value::Null;
        for _ in 0..4 {
            r = hub.fetch(json!({"op":"routes"})).await?;
            if r["connected"] == true {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1250)).await;
        }
        let readable = r["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["hubRead"] == true)
            .count();
        report["hub"] = json!({"transport":"native_mips","status":r["nativeHub"],"connected":r["connected"],"readable":readable,"subscriptions":r["subscriptions"]});
        if r["connected"] == true {
            let cfg: Value =
                serde_json::from_slice(&raw).map_err(|_| Error::Invalid("configuration"))?;
            let items: Vec<_> = cfg["controls"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| c["siid"] == 2 && c["piid"] == 1)
                .take(3)
                .collect();
            if !items.is_empty() {
                let data = hub.fetch(json!({"op":"read","items":items})).await?;
                report["hub"]["samples"] = json!(
                    data["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|i| i["source"] == "hub" && i.get("value").is_some())
                        .count()
                );
            }
        }
    }
    if report.get("hub").is_none() && report.get("vrf").is_none() {
        return Err(Error::Invalid("no native endpoint"));
    }
    Ok(report)
}
pub(crate) fn run() -> ExitCode {
    let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    else {
        return ExitCode::FAILURE;
    };
    match rt.block_on(check()) {
        Ok(data) => {
            println!("{data}");
            if data
                .get("hub")
                .is_some_and(|h| h["connected"] != true || h["readable"] == 0 || h["samples"] == 0)
                || data.get("vrf").is_some_and(|v| v["complete"] != v["units"])
            {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
