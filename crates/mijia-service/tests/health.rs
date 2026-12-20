//! Synthetic hub with deliberately mixed health. Any write or unsupported RPC fails the test.
use mijia_service::{
    Error,
    health::{check, check_with_policy},
    inventory::Inventory,
    ports::*,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const NOW: u64 = 1767268800000;
const LIGHT: &str = "urn:miot-spec-v2:device:light:0000A001:fixture:1";
const BROKEN: &str = "urn:miot-spec-v2:device:light:0000A001:absent:1";

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    simple: bool,
    exceptions: bool,
    fail_devices: bool,
    fail_graphs: bool,
    missing_enable: bool,
    fail_logs: bool,
    bad_logs: bool,
    malformed: Option<ReadMethod>,
    fail_refresh: std::sync::atomic::AtomicBool,
}

fn inventory(f: &Arc<Fake>) -> Inventory {
    Inventory::new(
        Lease {
            generation: 1,
            hub: f.clone(),
        },
        f.clone(),
        f.clone(),
    )
}

impl Clock for Fake {
    fn millis(&self) -> u64 {
        NOW
    }
}
impl Hub for Fake {
    fn is_connected(&self) -> bool {
        true
    }
    fn close(&self) -> Operation<'_, ()> {
        panic!("must not disconnect")
    }
    fn write(&self, _: WriteMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        panic!("must not write")
    }
}
impl Models for Fake {
    fn definition(&self, urn: String) -> Operation<'_, Arc<Value>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(urn.clone());
            if urn == BROKEN {
                return Err(Error::Unavailable("private-spec-error"));
            }
            assert_eq!(urn, LIGHT);
            Ok(Arc::new(json!({"services":[{"iid":2,"properties":[
                {"iid":1,"description":"Power","access":["read","notify","write"],"format":"bool"}
            ]}]})))
        })
    }
}

fn card(id: &str, kind: &str, props: Value) -> Value {
    json!({"id":id,"type":kind,"props":props,"cfg":{"urn":LIGHT},"inputs":{},"outputs":{"output":[],"output2":[]}})
}

fn summary(id: &str, name: &str, enabled: bool) -> Value {
    json!({"id":id,"userData":{"name":name,"lastUpdateTime":12345},"enable":enabled})
}

impl HubReader for Fake {
    fn read(&self, m: ReadMethod, p: Value, _: Duration) -> Operation<'_, Value> {
        Box::pin(async move {
            use ReadMethod::*;
            self.calls.lock().unwrap().push(match m {
                GetVarList => format!("scope:{}", p["scope"].as_str().unwrap()),
                GetGraph => format!("graph:{}", p["id"].as_str().unwrap()),
                _ => format!("{m:?}"),
            });
            if self.malformed == Some(m) {
                match m {
                    GetGraphList => return Ok(json!([{"enable":true}])),
                    GetGraph if p["id"] == "a" => {
                        return Ok(json!({"nodes":[{"type":"onLoad","props":{}}]}));
                    }
                    GetVarList if p["scope"] == "global" => {
                        return Ok(json!([{"type":"number","value":"private-amount"}]));
                    }
                    GetDevList => return Ok(json!({"devList":{"":{"name":"invalid"}}})),
                    _ => {}
                }
            }
            match m {
                GetDevList
                    if self.fail_devices
                        || self.fail_refresh.load(std::sync::atomic::Ordering::SeqCst) =>
                {
                    Err(Error::Disconnected)
                }
                GetDevList if self.exceptions => Ok(json!({"devList":{
                    "off":{"urn":LIGHT,"online":false,"name":"Lamp","model":"test.light"},
                    "other":{"urn":LIGHT,"online":false,"name":"Other","model":"test.light"},
                    "unknown":{"urn":LIGHT,"online":false},
                    "active":{"urn":LIGHT,"online":true,"model":"test.light"},
                    "unreported":{"urn":LIGHT,"model":"test.light"},
                    "broken":{"urn":BROKEN,"online":false,"model":"test.broken"}
                }})),
                GetDevList if self.simple => {
                    Ok(json!({"devList":{"active":{"online":true,"urn":LIGHT}}}))
                }
                GetDevList => Ok(json!({"devList":{
                    "off":{"urn":LIGHT,"online":false,"name":"Lamp"},
                    "live":{"urn":LIGHT,"online":true},
                    "ok":{"urn":LIGHT,"online":true},
                    "no-status":{"urn":LIGHT},
                    "no-spec":{"urn":BROKEN,"online":true}
                }})),
                GetGraphList if self.fail_graphs => Err(Error::Unavailable("private-list-error")),
                GetGraphList if self.missing_enable => Ok(json!([{"id":"disabled"}])),
                GetGraphList if self.exceptions => Ok(json!([
                    summary("off", "One", true),
                    summary("broken", "Two", true)
                ])),
                GetGraphList if self.simple => Ok(json!([
                    summary("quiet", "Quiet", true),
                    summary("old", "old_BAK", true)
                ])),
                GetGraphList => Ok(json!([
                    summary("a", "Morning", true),
                    summary("b", "Evening", true),
                    summary("quiet", "Quiet", true),
                    summary("disabled", "Off", false),
                    summary("unreadable", "Broken", false),
                    summary("old", "Before_bAk ", false),
                    summary("copy", "CopyBAK", true),
                    summary("previous", "旧备份", true)
                ])),
                GetGraph => {
                    let nodes = match p["id"].as_str().unwrap() {
                        did @ ("off" | "broken") => vec![card(
                            "power",
                            "deviceOutput",
                            json!({"did":did,"siid":2,"piid":1,"value":true}),
                        )],
                        "a" => vec![
                            card("missing", "deviceInput", json!({"did":"gone"})),
                            card(
                                "output",
                                "deviceOutput",
                                json!({"did":"gone","value":"private-value"}),
                            ),
                            card(
                                "off.one",
                                "deviceGet",
                                json!({"did":"off","siid":2,"piid":1,"operator":"=","v1":true}),
                            ),
                            card("x", "varChange", json!({"scope":"global","id":"absent"})),
                            card(
                                "y",
                                "varChange",
                                json!({"scope":"bad","id":"neverAssumeMissing"}),
                            ),
                        ],
                        "b" => {
                            let mut stale = card(
                                "lamp",
                                "deviceOutput",
                                json!({"did":"live","siid":2,"piid":1,"value":true}),
                            );
                            stale["cfg"]["urn"] = json!("urn:old");
                            vec![
                                stale,
                                card("v", "varChange", json!({"scope":"global","id":"exists"})),
                                card("u", "deviceGet", json!({"did":"no-spec"})),
                                card("link", "condition", json!({})),
                            ]
                        }
                        "unreadable" => return Err(Error::Unavailable("private-graph-error")),
                        "disabled" => vec![card(
                            "unreported",
                            "deviceInput",
                            json!({"did":"no-status","siid":2,"piid":1,"operator":"=","v1":true}),
                        )],
                        "quiet" => vec![card("start", "onLoad", json!({}))],
                        "old" | "copy" | "previous" => {
                            vec![card("old", "deviceOutput", json!({"did":"backup-only"}))]
                        }
                        _ => panic!("unrecognized graph"),
                    };
                    Ok(json!({"nodes":nodes}))
                }
                GetVarList if p["scope"] == "global" => {
                    Ok(json!([{"id":"exists","value":"private-variable","type":"number"}]))
                }
                GetVarList if p["scope"] == "bad" => Err(Error::Unavailable("private-scope-error")),
                GetLog if self.fail_logs => Err(Error::Disconnected),
                GetLog if self.bad_logs => Ok(json!("garbage")),
                GetLog => Ok(json!(format!(
                    "3|{}|i|a|v|success\n3|{NOW}|l|b|lamp.output|link.trigger|private-log\n3|{}|i|quiet|q|private-log\n3|{}|i|quiet|q|private-future",
                    NOW - 60000,
                    NOW - 60001,
                    NOW + 1
                ))),
                _ => panic!("unexpected RPC"),
            }
        })
    }
}

fn finding<'a>(rows: &'a Value, field: &str, id: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|item| item[field] == id)
        .unwrap()
}

#[tokio::test]
async fn health_links_distinct_evidence_to_roles_and_preserves_partial_results() {
    let fake = Arc::new(Fake::default());
    let inv = inventory(&fake);
    let report = check(&inv, &json!({"minutes":1}), NOW).await.unwrap();
    assert_eq!(report["complete"], false);
    let s = &report["summary"];
    assert_eq!(s["deviceCount"], 5);
    assert_eq!(s["graphCount"], 5);
    assert_eq!(s["missingDevices"], 1);
    assert_eq!(s["offlineDevices"], 1);
    assert_eq!(s["unreportedDevices"], 1);
    assert_eq!(s["specUnavailable"], 1);
    assert_eq!(s["unreadableGraphs"], 1);
    assert_eq!(s["variableScopeFailures"], 1);
    assert_eq!(s["quietGraphs"], 1);
    assert_eq!(s["missingVariableRefs"], 1);
    assert_eq!(s["urnMismatches"], 2);
    assert_eq!(s["structureErrors"], 2);
    let devices = &report["devices"];
    let gone = finding(devices, "did", "gone");
    assert_eq!(gone["status"], "missing");
    assert_eq!(gone["graphs"][0]["graphId"], "a");
    assert_eq!(
        gone["graphs"][0]["nodes"],
        json!([{"nodeId":"missing","role":"trigger"},{"nodeId":"output","role":"write"}])
    );
    assert_eq!(
        finding(devices, "did", "off")["graphs"][0]["nodes"][0]["role"],
        "read"
    );
    assert_eq!(
        finding(devices, "did", "live")["issues"],
        json!(["urn_mismatch"])
    );
    assert_eq!(finding(devices, "did", "no-status")["status"], "unreported");
    assert_eq!(
        finding(devices, "did", "no-spec")["issues"],
        json!(["spec_unavailable", "urn_mismatch"])
    );
    assert!(devices.as_array().unwrap().iter().all(|d| d["did"] != "ok"));
    let a = finding(&report["graphs"], "id", "a");
    assert_eq!(
        finding(&a["issues"], "nodeId", "x")["type"],
        "unknown_variable"
    );
    assert_eq!(
        finding(&a["issues"], "nodeId", "y")["type"],
        "variable_scope_unavailable"
    );
    assert_eq!(
        finding(&report["graphs"], "id", "quiet")["issues"][0]["type"],
        "no_recent_activity"
    );
    let raw = report.to_string();
    assert!(raw.contains("cond_no_trigger"));
    assert!(!raw.contains("backup-only"));
    assert!(!raw.contains("private-"));
    let calls = fake.calls.lock().unwrap();
    for key in [
        "GetDevList",
        "GetGraphList",
        "GetLog",
        "scope:global",
        "scope:bad",
        LIGHT,
        BROKEN,
        "graph:a",
        "graph:b",
        "graph:unreadable",
    ] {
        assert_eq!(calls.iter().filter(|v| *v == key).count(), 1, "{key}");
    }
    assert!(
        calls
            .iter()
            .all(|key| !matches!(key.as_str(), "graph:old" | "graph:copy" | "graph:previous"))
    );
}

#[tokio::test]
async fn filters_apply_before_graph_details_and_cached_reads_can_be_refreshed() {
    let fake = Arc::new(Fake::default());
    let inv = inventory(&fake);
    let opts = json!({"enabledOnly":true});
    for _ in 0..2 {
        let report = check(&inv, &opts, NOW).await.unwrap();
        assert_eq!(report["summary"]["graphCount"], 3);
        assert_eq!(report["summary"]["quietGraphs"], 0);
        assert_eq!(report["summary"]["unreadableGraphs"], 0);
        assert!(!report.to_string().contains("backup-only"));
    }
    {
        let calls = fake.calls.lock().unwrap();
        assert_eq!(calls.iter().filter(|v| *v == "graph:a").count(), 1);
        assert_eq!(calls.iter().filter(|v| *v == LIGHT).count(), 1);
        assert!(
            calls
                .iter()
                .all(|v| v != "GetLog" && v != "graph:disabled" && v != "graph:unreadable")
        );
    }
    let report = check(&inv, &json!({"includeBackups":true,"refresh":true}), NOW)
        .await
        .unwrap();
    assert_eq!(report["summary"]["graphCount"], 8);
    assert_eq!(
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|v| *v == "GetDevList")
            .count(),
        2
    );
    assert_eq!(
        finding(&report["devices"], "did", "backup-only")["graphs"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|v| *v == "graph:a")
            .count(),
        2
    );
}

#[tokio::test]
async fn failed_lists_and_logs_never_imply_missing_devices_or_inactivity() {
    for malformed in [true, false] {
        let f = Arc::new(Fake {
            fail_devices: true,
            bad_logs: malformed,
            fail_logs: !malformed,
            ..Fake::default()
        });
        let report = check(&inventory(&f), &json!({"minutes":60}), NOW)
            .await
            .unwrap();
        assert_eq!(report["complete"], false);
        assert_eq!(report["summary"]["missingDevices"], 0);
        assert_eq!(report["summary"]["quietGraphs"], 0);
        assert!(!report.to_string().contains("unknown_device"));
        assert_eq!(
            finding(&report["devices"], "did", "off")["status"],
            "unverified"
        );
        assert!(report.to_string().contains("unknown_variable"));
        assert!(report.to_string().contains("cond_no_condition"));
    }
    let f = Arc::new(Fake {
        fail_graphs: true,
        ..Fake::default()
    });
    let report = check(&inventory(&f), &json!({}), NOW).await.unwrap();
    assert_eq!(report["summary"]["offlineDevices"], 1);
    assert_eq!(report["summary"]["graphCount"], 0);
    assert_eq!(report["complete"], false);
    assert!(report["warnings"][0].as_str().unwrap().contains("规则列表"));
}

#[tokio::test]
async fn completed_read_is_independent_of_confirmed_issues() {
    let f = Arc::new(Fake {
        simple: true,
        ..Fake::default()
    });
    let inv = inventory(&f);
    let clean = check(&inv, &json!({}), NOW).await.unwrap();
    assert_eq!(clean["complete"], true);
    assert_eq!(clean["devices"], json!([]));
    assert_eq!(clean["graphs"], json!([]));
    assert_eq!(clean["warnings"], json!([]));
    let confirmed = check(&inv, &json!({"includeBackups":true}), NOW)
        .await
        .unwrap();
    assert_eq!(confirmed["complete"], true);
    assert_eq!(confirmed["summary"]["affectedGraphs"], 1);
    assert_eq!(confirmed["summary"]["missingDevices"], 1);
    assert_eq!(confirmed["graphs"][0]["id"], "old");
    assert_eq!(confirmed["devices"][0]["status"], "missing");
}

#[tokio::test]
async fn malformed_peer_ids_are_incomplete_not_proof_of_absence() {
    use ReadMethod::*;
    for method in [GetGraphList, GetGraph, GetDevList, GetVarList] {
        let f = Arc::new(Fake {
            malformed: Some(method),
            ..Fake::default()
        });
        let result = check(&inventory(&f), &json!({}), NOW).await.unwrap();
        let summary = &result["summary"];
        assert_eq!(result["complete"], false);
        assert!(!result.to_string().contains("private-"));
        match method {
            GetGraphList => assert_eq!(summary["graphCount"], 0),
            GetGraph => assert_eq!(summary["unreadableGraphs"], 2),
            GetDevList => assert_eq!(summary["missingDevices"], 0),
            GetVarList => {
                assert_eq!(summary["missingVariableRefs"], 0);
                assert_eq!(summary["variableScopeFailures"], 2);
            }
            _ => unreachable!(),
        }
    }
}

#[tokio::test]
async fn failed_explicit_refresh_does_not_reuse_a_stale_roster() {
    let f = Arc::new(Fake::default());
    let inv = inventory(&f);
    inv.devices(&[]).await.unwrap();
    f.fail_refresh
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let report = check(&inv, &json!({"refresh":true}), NOW).await.unwrap();
    assert_eq!(report["summary"]["missingDevices"], 0);
    assert_eq!(report["summary"]["offlineDevices"], 0);
    assert_eq!(report["summary"]["graphCount"], 5);
    assert_eq!(report["complete"], false);
    assert_eq!(
        f.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|v| *v == "GetDevList")
            .count(),
        2
    );
}

#[tokio::test]
async fn absent_enable_flag_is_not_a_disabled_rule_or_a_quiet_period() {
    let f = Arc::new(Fake {
        missing_enable: true,
        ..Fake::default()
    });
    let inv = inventory(&f);
    let report = check(&inv, &json!({"minutes":1}), NOW).await.unwrap();
    assert_eq!(report["summary"]["quietGraphs"], 0);
    let row = &report["graphs"][0];
    assert_eq!(row["issues"][0]["type"], "enable_unreported");
    assert!(row.get("enable").is_none());
    let device = finding(&report["devices"], "did", "no-status");
    assert!(device["graphs"][0].get("enable").is_none());
}

#[tokio::test]
async fn bad_time_window_never_queries_the_hub() {
    let f = Arc::new(Fake::default());
    let inv = inventory(&f);
    for n in [json!(0), json!(-1), json!(1.5), json!(10081), json!("1")] {
        assert!(check(&inv, &json!({"minutes":n}), NOW).await.is_err());
    }
    assert!(f.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn policy_only_exempts_matching_offline_evidence_and_its_rule_impact() {
    let f = Arc::new(Fake {
        exceptions: true,
        ..Fake::default()
    });
    let inv = inventory(&f);
    let args = json!({});
    let baseline = check(&inv, &args, NOW).await.unwrap();
    assert_eq!(baseline["summary"]["hubOfflineDevices"], 4);
    assert_eq!(baseline["summary"]["offlineDevices"], 4);
    assert_eq!(baseline["summary"]["affectedGraphs"], 2);
    assert_eq!(baseline["exceptions"], json!([]));
    for kind in [
        "local_unreachable",
        "removable",
        "event_only",
        "metered_plug",
    ] {
        let policy = BTreeMap::from([
            ("off".into(), ("test.light".into(), kind.into())),
            ("broken".into(), ("test.broken".into(), kind.into())),
            ("active".into(), ("test.light".into(), kind.into())),
            ("unreported".into(), ("test.light".into(), kind.into())),
            ("unknown".into(), ("test.light".into(), kind.into())),
            ("absent".into(), ("test.light".into(), kind.into())),
        ]);
        let result = check_with_policy(&inv, &args, NOW, &policy).await.unwrap();
        assert_eq!(result["summary"]["hubOfflineDevices"], 4);
        assert_eq!(result["summary"]["offlineDevices"], 2);
        assert_eq!(result["summary"]["unreportedDevices"], 1);
        assert_eq!(result["summary"]["affectedGraphs"], 1);
        assert_eq!(result["graphs"][0]["id"], "broken");
        assert_eq!(
            result["exceptions"],
            json!([
                {"did":"broken","name":"broken","model":"test.broken","kind":kind},
                {"did":"off","name":"Lamp","model":"test.light","kind":kind}
            ])
        );
        assert!(
            result["devices"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["did"] != "off")
        );
        let broken = finding(&result["devices"], "did", "broken");
        assert_eq!(broken["status"], "hub_offline_exception");
        assert_eq!(
            broken["issues"],
            json!(["spec_unavailable", "urn_mismatch"])
        );
        assert_eq!(broken["graphs"][0]["graphId"], "broken");
        assert_eq!(
            finding(&result["devices"], "did", "other")["status"],
            "offline"
        );
        assert_eq!(
            finding(&result["devices"], "did", "unknown")["status"],
            "offline"
        );
        assert_eq!(result["complete"], false);
    }
    assert_eq!(check(&inv, &args, NOW).await.unwrap(), baseline);
}

#[tokio::test]
async fn stale_models_and_unrecognized_policy_kinds_do_not_hide_devices() {
    let f = Arc::new(Fake {
        exceptions: true,
        ..Fake::default()
    });
    let inv = inventory(&f);
    let baseline = check(&inv, &json!({}), NOW).await.unwrap();
    for (model, kind) in [
        ("test.Light", "removable"),
        ("", "event_only"),
        ("test.light", "skip"),
    ] {
        let policy = BTreeMap::from([("off".into(), (model.into(), kind.into()))]);
        let result = check_with_policy(&inv, &json!({}), NOW, &policy)
            .await
            .unwrap();
        assert_eq!(result, baseline);
    }
}
