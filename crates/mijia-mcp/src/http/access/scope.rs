use super::*;
use mijia_service::control::Address;
pub use mijia_service::control::DeviceGuard;

impl DeviceGuard for Policy {
    fn allows_device(&self, device: &Value, port: &Address) -> bool {
        match port {
            Address::Property { did, siid, piid } => {
                device["did"] == *did
                    && self.matches(device)
                    && self.property(&format!("{siid}/{piid}"))
            }
            Address::Action { .. } => false,
        }
    }
}

impl Policy {
    fn matches(&self, row: &Value) -> bool {
        row["did"]
            .as_str()
            .is_some_and(|did| self.devices.is_empty() || self.devices.iter().any(|d| d == did))
            && (self.rooms.is_empty() || self.rooms.iter().any(|r| row["roomName"] == *r))
    }
    fn property(&self, key: &str) -> bool {
        self.properties.is_empty() || self.properties.iter().any(|p| p == key)
    }
    pub(super) async fn preflight(&self, ops: &Operations, tool: &str, args: &mut Value) -> bool {
        match tool {
            "mijia_status" => {
                return args
                    .as_object()
                    .is_some_and(|o| o.keys().all(|k| k == "verify"));
            }
            "mijia_get_devices" => {
                if args["withReadings"] == true
                    || args["includeCapabilities"] == true
                    || args.get("group").is_some()
                    || args.get("capability").is_some()
                {
                    return false;
                }
                args["response_format"] = json!("json");
                args["refresh"] = json!(true);
                return true;
            }
            "mijia_get_properties" | "mijia_get_history" | "mijia_control" => {}
            _ => return false,
        }
        let roster = ops
            .invoke(
                "mijia_get_devices",
                json!({"refresh":true,"response_format":"json"}),
            )
            .await;
        let Some(v) = roster.structured_content.filter(|v| v["truncated"] != true) else {
            return false;
        };
        let Some(rows) = v["devices"].as_array() else {
            return false;
        };
        let allowed = |id: &str| rows.iter().any(|d| d["did"] == id && self.matches(d));
        match tool {
            "mijia_control" => {
                if args.get("scene").is_some()
                    || args.get("bridge").is_some()
                    || args.get("automation").is_some()
                {
                    return false;
                }
                let Some(items) = args["items"].as_array_mut() else {
                    return false;
                };
                for item in items {
                    let Some(token) = item["device"].as_str() else {
                        return false;
                    };
                    let id = token.strip_prefix("did:").unwrap_or(token);
                    if !allowed(id) || !item["property"].is_string() || item.get("action").is_some()
                    {
                        return false;
                    }
                    item["device"] = json!(format!("did:{id}"));
                }
                true
            }
            "mijia_get_properties" => {
                args["allowHa"] = json!(false);
                args["refresh"] = json!(true);
                args["device"].as_str().is_some_and(allowed)
                    && args.get("devices").is_none()
                    && args["allProperties"] != true
                    && args["properties"].as_array().is_some_and(|p| {
                        !p.is_empty()
                            && p.iter()
                                .all(|name| name.as_str().is_some_and(|key| self.property(key)))
                    })
            }
            "mijia_get_history" => {
                args["did"].as_str().is_some_and(allowed)
                    && (self.properties.is_empty()
                        || self.property(&format!("{}/{}", args["siid"], args["piid"])))
            }
            _ => false,
        }
    }
    fn valid_history(&self, data: &Value) -> bool {
        let (Some(did), Some(readings), Some(stats)) = (
            data["did"].as_str(),
            data["readings"].as_array(),
            data["properties"].as_array(),
        ) else {
            return false;
        };
        let allowed = |p: &Value| {
            p["siid"].is_u64()
                && p["piid"].is_u64()
                && self.property(&format!("{}/{}", p["siid"], p["piid"]))
        };
        if (!self.devices.is_empty() && !self.devices.iter().any(|d| d == did))
            || !readings.iter().all(|r| r["did"] == did && allowed(r))
            || !stats.iter().all(allowed)
            || data.get("buckets").is_some_and(|b| {
                b["truncated"] == true
                    || !b["items"].as_array().is_some_and(|a| a.iter().all(allowed))
            })
        {
            return false;
        }
        // A limit cuts the recent rows, but leaves the window statistics
        // intact. Never promote this page to a complete response.
        if data["truncated"] == true {
            let n = readings.len() as u64;
            let total = stats
                .iter()
                .try_fold(0u64, |sum, row| sum.checked_add(row["count"].as_u64()?));
            return n > 0
                && data["count"] == n
                && data["complete"] == false
                && data.get("buckets").is_none()
                && total.is_some_and(|t| t > n && data["total"] == t);
        }
        true
    }

    pub(super) fn filter(&self, name: &str, reply: CallToolResult) -> CallToolResult {
        // Rebuild display and structured data together. Never forward a broad
        // original text result, ambiguous target names or unfiltered warnings.
        let denied = || result::error("Error: restricted request refused or incomplete");
        let Some(mut data) = reply.structured_content else {
            return denied();
        };
        if reply.is_error == Some(true)
            || (name != "mijia_get_history" && data["truncated"] == true)
        {
            return denied();
        }
        match name {
            "mijia_get_devices" => {
                let Some(devices) = data["devices"].as_array_mut() else {
                    return denied();
                };
                devices.retain(|d| self.matches(d));
                for d in devices.iter_mut() {
                    if let Some(map) = d.as_object_mut() {
                        map.retain(|k, _| {
                            matches!(
                                k.as_str(),
                                "did"
                                    | "roomName"
                                    | "name"
                                    | "online"
                                    | "model"
                                    | "category"
                                    | "categoryName"
                                    | "modelName"
                            )
                        })
                    }
                }
                data = json!({"devices":devices,"count":devices.len()});
            }
            "mijia_get_properties" => {
                let Some(devices) = data["devices"].as_array() else {
                    return denied();
                };
                if devices.len() != 1
                    || !self.matches(&devices[0])
                    || devices[0]["properties"].as_array().is_none_or(|a| {
                        a.iter().any(|p| {
                            !self.property(&format!("{}/{}", p["siid"], p["piid"]))
                                || p["did"] != devices[0]["did"]
                        })
                    })
                {
                    return denied();
                }
            }
            "mijia_get_history" => {
                if !self.valid_history(&data) {
                    return denied();
                }
            }
            "mijia_control" | "mijia_status" => {}
            _ => return denied(),
        }
        result::reply(data, false, None, result::DISPLAY_LIMIT)
    }
}

#[test]
fn limited_history_preserves_pagination_and_rechecks_each_port() {
    let policy: Policy = serde_json::from_value(json!({"permissions":["read"],"expiresInDays":1,
        "devices":["sensor"], "properties":["2/1"]}))
    .unwrap();
    let samples = mijia_service::samples::Samples::default();
    for t in 1..=101 {
        samples.observe(&json!({"did":"sensor","siid":2,"piid":1,"readAt":t,
            "source":"hub","value":t,"name":"temperature"}));
    }
    let call = |v| policy.filter("mijia_get_history", result::read(v));
    for query in [json!({"did":"sensor"}), json!({"did":"sensor","limit":1})] {
        let page = samples.history(&query, 102).unwrap();
        assert_eq!(page["truncated"], true);
        assert_eq!(call(page.clone()).structured_content, Some(page.clone()));
        for key in [
            "/readings/0/did",
            "/readings/0/piid",
            "/properties/0/siid",
            "/properties/0/count",
        ] {
            let mut invalid = page.clone();
            *invalid.pointer_mut(key).unwrap() = json!(7);
            assert_eq!(call(invalid).is_error, Some(true));
        }
    }
    let mut bucket = samples
        .history(&json!({"did":"sensor","bucket":"hour"}), 102)
        .unwrap();
    assert_eq!(
        call(bucket.clone()).structured_content,
        Some(bucket.clone())
    );
    bucket["buckets"]["items"][0]["piid"] = json!(2);
    assert_eq!(call(bucket).is_error, Some(true));
}
