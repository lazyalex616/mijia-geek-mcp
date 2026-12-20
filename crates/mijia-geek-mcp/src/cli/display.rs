//! Compact projections keep uncertainty and origins visible. Full structured
//! responses remain available to scripts with --json.
use super::{Error, Result, Task, Value, json};
use serde_json::Map;

fn fields(data: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|k| data.get(*k).map(|v| ((*k).to_owned(), v.clone())))
            .collect::<Map<_, _>>(),
    )
}

fn rows<F: Fn(&Value) -> Value>(list: &Value, f: F) -> Value {
    Value::Array(list.as_array().into_iter().flatten().map(f).collect())
}

pub(super) const DEVICE_FIELDS: &[&str] = &[
    "did",
    "name",
    "roomName",
    "online",
    "category",
    "categoryName",
    "categoryGroup",
    "model",
    "modelName",
    "aliases",
    "favorite",
    "urn",
];

pub(super) fn device_fields(raw: &str) -> super::Parsed<Vec<String>> {
    let mut keys = Vec::new();
    for field in raw.split(',').map(str::trim) {
        if !DEVICE_FIELDS.contains(&field) || keys.iter().any(|v| v == field) {
            return Err("unknown or duplicate device field, see mijia help devices");
        }
        keys.push(field.to_owned());
    }
    Ok(keys)
}

pub(super) fn project_devices(data: &Value, keys: &[String]) -> Result<Value> {
    let mut out = data.clone();
    for device in out["devices"]
        .as_array_mut()
        .ok_or(Error::Protocol("missing devices"))?
    {
        let obj = device
            .as_object_mut()
            .ok_or(Error::Protocol("invalid device"))?;
        obj.retain(|key, _| {
            keys.contains(key)
                || matches!(
                    key.as_str(),
                    "error" | "warnings" | "specError" | "diagnostics" | "reason"
                )
        });
    }
    Ok(out)
}

pub(super) fn lights(data: &Value, filter: Option<bool>, verbose: bool) -> Result<Value> {
    let devices = data["devices"]
        .as_array()
        .ok_or(Error::Protocol("missing lights"))?;
    let mut summary = json!({"matched":devices.len(),"unknown":[],"complete":data["complete"]});
    if filter != Some(false) {
        summary["on"] = json!([])
    }
    if filter != Some(true) {
        summary["off"] = json!([])
    }
    for d in devices {
        let fields = d["properties"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let state = match fields {
            [p] if d["online"] != false
                && d.get("error").is_none()
                && p.get("error").is_none()
                && p["serviceName"] == "light"
                && p["name"] == "on"
                && p["stale"] == false
                && (p["source"] == "hub" || p["source"] == "hub_event") =>
            {
                p["value"].as_bool()
            }
            _ => None,
        };
        match state {
            None => summary["complete"] = json!(false),
            Some(v) if filter.is_some_and(|f| v != f) => continue,
            _ => {}
        }
        let key = match state {
            Some(true) => "on",
            Some(false) => "off",
            None => "unknown",
        };
        let item = if verbose {
            d.clone()
        } else if state.is_none() {
            let mut item = fields_for_failure(d);
            if let [p] = fields {
                item["reading"] = fields_for_failure(p)
            }
            item
        } else {
            d.get("name").unwrap_or(&d["did"]).clone()
        };
        summary[key].as_array_mut().unwrap().push(item);
    }
    if data["truncated"] == true || data["count"].as_u64() != Some(devices.len() as u64) {
        summary["complete"] = json!(false);
        summary["truncated"] = json!(true);
    }
    if data["warnings"].as_array().is_some_and(|v| !v.is_empty()) {
        summary["warnings"] = data["warnings"].clone()
    }
    Ok(summary)
}

fn fields_for_failure(v: &Value) -> Value {
    fields(v, &["name", "online", "error", "source", "stale"])
}

fn sources(v: &Value) -> Value {
    fields(
        v,
        &[
            "count",
            "providerConfigured",
            "providerAvailable",
            "hubConnected",
            "hubTransport",
            "vrfTransport",
            "haAdapterConfigured",
            "nativeHub",
            "localReadDevices",
            "localPushDevices",
            "haMappedDevices",
            "subscriptions",
            "cloudReads",
            "strictLocalDefault",
            "historyArchive",
            "diagnostics",
            "complete",
            "warnings",
            "error",
        ],
    )
}

fn signals(d: &Value) -> Value {
    let mut out = fields(d, &["name", "roomName", "online", "error"]);
    out["properties"] = rows(&d["properties"], |p| {
        fields(
            p,
            &[
                "serviceName",
                "name",
                "siid",
                "piid",
                "value",
                "unit",
                "source",
                "transport",
                "ageMs",
                "stale",
                "error",
                "mappedFromLabel",
                "mappedFromFalse",
                "dtype",
                "declaredDtype",
                "faultActive",
                "faultCodeKnown",
                "label",
            ],
        )
    });
    out
}

fn capabilities(d: &Value) -> Value {
    let mut out = fields(
        d,
        &[
            "name",
            "roomName",
            "hubRead",
            "transport",
            "allowed",
            "online",
            "error",
            "specError",
            "reason",
            "model",
        ],
    );
    for (key, port) in [("properties", "piid"), ("actions", "aiid")] {
        out[key] = rows(&d[key], |p| {
            fields(
                p,
                &[
                    "name",
                    "serviceName",
                    "siid",
                    port,
                    "allowed",
                    "reason",
                    "dtype",
                    "range",
                    "list",
                    "unit",
                    "in",
                    "limits",
                ],
            )
        });
    }
    out
}

pub(super) fn compact(data: &Value, task: &Task) -> Value {
    let mut out = fields(
        data,
        &[
            "complete",
            "warnings",
            "truncated",
            "error",
            "count",
            "transport",
        ],
    );
    match task {
        Task::Tool("mijia_get_devices") => {
            out["devices"] = rows(&data["devices"], |d| {
                fields(
                    d,
                    &[
                        "roomName",
                        "name",
                        "online",
                        "category",
                        "aliases",
                        "error",
                        "specError",
                    ],
                )
            });
        }
        Task::Tool("mijia_get_data_sources") => {
            out = sources(data);
            out["unavailable"] = Value::Array(
                data["devices"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|d| d["hubRead"] != true)
                    .map(fields_for_failure)
                    .collect(),
            );
        }
        Task::Tool("mijia_get_properties" | "mijia_snapshot") => {
            out = fields(
                data,
                &[
                    "complete",
                    "warnings",
                    "truncated",
                    "count",
                    "summary",
                    "scope",
                    "omittedProperties",
                    "snapshotId",
                    "historyArchive",
                    "archiveUnavailable",
                    "error",
                ],
            );
            out["devices"] = rows(&data["devices"], signals);
            out["diagnostics"] = fields(
                &data["diagnostics"],
                &["complete", "truncated", "issues", "lowBattery"],
            );
        }
        Task::Tool("mijia_control_capabilities") => {
            out = fields(
                data,
                &[
                    "count",
                    "allowedDevices",
                    "transport",
                    "note",
                    "localOnly",
                    "truncated",
                    "complete",
                    "error",
                    "warnings",
                    "diagnostics",
                ],
            );
            out["devices"] = rows(&data["devices"], capabilities);
        }
        Task::Climate => {
            out = data.clone();
            if let Some(devices) = out["devices"].as_array_mut() {
                for d in devices {
                    if let Some(fields) = d.as_object_mut() {
                        fields.shift_remove("did");
                        fields.shift_remove("model");
                    }
                }
            }
        }
        Task::History(_) => {
            if data.get("buckets").is_some() {
                return data.clone();
            }
            out = fields(
                data,
                &[
                    "complete",
                    "warnings",
                    "truncated",
                    "total",
                    "errors",
                    "historyArchive",
                    "archiveUnavailable",
                    "historySource",
                    "retention",
                    "retentionLimited",
                    "minutes",
                    "sampledFrom",
                    "sampledTo",
                    "observationsOnly",
                ],
            );
            out["properties"] = rows(&data["properties"], |p| {
                fields(
                    p,
                    &[
                        "name",
                        "siid",
                        "piid",
                        "unit",
                        "count",
                        "valid",
                        "stale",
                        "errors",
                        "changes",
                        "min",
                        "max",
                        "mean",
                        "sourceCounts",
                        "lastChangeObservedAt",
                        "unobservedMs",
                    ],
                )
            });
        }
        Task::Trace(_) => {
            out = fields(data, &["id", "name", "enable", "complete", "warnings"]);
            out["history"] = fields(
                &data["history"],
                &[
                    "available",
                    "minutes",
                    "total",
                    "truncated",
                    "skipped",
                    "branchEvidence",
                    "branchEvidenceTruncated",
                ],
            );
            if let Some(events) = data["history"]["events"].as_array() {
                out["history"]["recent"] = json!(&events[events.len().saturating_sub(8)..]);
            }
            out["current"] = fields(
                &data["current"],
                &["evaluatedAt", "blockingCards", "unknownCards"],
            );
        }
        Task::Doctor => {
            out = fields(data, &["status", "catalog"]);
            if let Some(v) = data.get("sources") {
                out["sources"] = sources(v)
            }
            if let Some(health) = data.get("health") {
                let mut report = fields(
                    health,
                    &["complete", "summary", "warnings", "error", "readings"],
                );
                for key in ["devices", "graphs"] {
                    report[key] = rows(&health[key], |d| fields(d, &["name", "status", "issues"]));
                }
                out["health"] = report;
            }
        }
        _ => return data.clone(),
    }
    out
}
