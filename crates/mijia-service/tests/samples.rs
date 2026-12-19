use mijia_service::samples::Samples;
use serde_json::{Value, json};

const MIN: u64 = 60_000;
fn point(t: u64, value: Value) -> Value {
    json!({"did":"lamp","siid":2,"piid":1,"name":"on","source":"hub_event","readAt":t,"value":value})
}
fn history(db: &Samples, now: u64) -> Value {
    db.history(&json!({"did":"lamp"}), now).unwrap()
}

#[test]
fn preserves_false_zero_and_empty_while_rejecting_old_replayed_and_cached_values() {
    let db = Samples::default();
    let mut reading = point(10, json!(false));
    reading["observedAt"] = json!(5);
    db.observe(&reading);
    reading["readAt"] = json!(11);
    db.observe(&reading);
    reading["observedAt"] = json!(4);
    reading["value"] = json!(true);
    db.observe(&reading);
    let latest = db.latest("lamp", 2, 1).unwrap();
    assert_eq!(latest["value"], false);
    assert_eq!(latest["readAt"], 10);
    assert_eq!(latest["observedAt"], 5);
    let mut cached = point(12, json!(1));
    cached["cached"] = json!(true);
    db.observe(&cached);
    let mut other = point(13, json!(0));
    other["piid"] = json!(2);
    db.observe(&other);
    assert_eq!(db.latest("lamp", 2, 2).unwrap()["value"], 0);
    other["siid"] = json!(3);
    other["value"] = json!("");
    db.observe(&other);
    assert_eq!(db.latest("lamp", 3, 2).unwrap()["value"], "");
    assert_eq!(history(&db, 13)["count"], 3);
    assert!(db.latest("different", 2, 1).is_none());
    db.observe(&point(14, Value::Null));
    assert!(db.latest("lamp", 2, 1).is_none());
    assert_eq!(history(&db, 14)["readings"][3]["error"], "missing");
}

#[test]
fn on_off_time_uses_only_consecutive_valid_pairs_and_never_extrapolates() {
    let db = Samples::default();
    for (minute, on) in [(1, true), (3, false), (6, true), (15, false), (17, true)] {
        db.observe(&point(minute * MIN, json!(on)));
    }
    let mut late = point(18 * MIN, json!(true));
    late["stale"] = json!(true);
    db.observe(&late);
    db.observe(&point(20 * MIN, json!(true)));
    let report = history(&db, 24 * MIN);
    let p = &report["properties"][0];
    assert_eq!(p["estimatedDurationsMs"], json!({"on":2*MIN,"off":5*MIN}));
    assert_eq!(p["coveredMs"], 7 * MIN);
    assert_eq!(p["gapMs"], 12 * MIN);
    assert_eq!(p["stale"], 1);
    assert_eq!(p["eventCount"], 7);
    assert_eq!(p["changes"], 4);
    assert_eq!(p["lastChangeObservedAt"], 17 * MIN);
    assert_eq!(p["unobservedMs"], 17 * MIN);
    assert!(!report["complete"].as_bool().unwrap());
    assert!(p.get("min").is_none());
}

#[test]
fn history_is_chronological_and_limits_rows_without_changing_statistics() {
    let db = Samples::default();
    for (t, tv) in [(1, 10.), (2, 0.), (3, 20.), (4, 16.), (5, 100.)] {
        let mut sample = point(MIN * t, json!(tv));
        sample["name"] = json!("temperature");
        sample["unit"] = json!("celsius");
        db.observe(&sample);
    }
    let result = db
        .history(&json!({"did":"lamp","minutes":2,"limit":2}), 4 * MIN)
        .unwrap();
    assert_eq!(result["count"], 2);
    assert_eq!(result["total"], 3);
    assert_eq!(result["truncated"], true);
    assert_eq!(result["readings"][0]["readAt"], 3 * MIN);
    assert_eq!(result["readings"][1]["readAt"], 4 * MIN);
    let p = &result["properties"][0];
    assert_eq!(p["min"], json!(0.));
    assert_eq!(p["max"], json!(20.));
    assert_eq!(p["mean"].as_f64().unwrap(), 12.);
    assert!(p.get("estimatedDurationsMs").is_none());
    let wrong_port = db
        .history(&json!({"did":"lamp","siid":4,"piid":1}), 4 * MIN)
        .unwrap();
    assert_eq!(wrong_port["count"], 0);
    assert_eq!(wrong_port["complete"], false);
    for bad in [
        json!({}),
        json!({"did":"lamp","minutes":0}),
        json!({"did":"lamp","piid":-1}),
        json!({"did":"lamp","limit":501}),
        json!({"did":"lamp","minutes":525601}),
    ] {
        assert!(db.history(&bad, 0).is_err());
    }
}

#[test]
fn no_statistics_across_unit_changes_and_no_arbitrary_payloads_retained() {
    let db = Samples::default();
    let mut sample = point(5, json!(12));
    sample["unit"] = json!("W");
    sample["name"] = json!("electric-power");
    db.observe(&sample);
    sample["unit"] = json!("Wh");
    sample["readAt"] = json!(6);
    db.observe(&sample);
    sample["readAt"] = json!(7);
    sample["error"] = json!("synthetic timeout: must_not_leak");
    db.observe(&sample);
    sample["readAt"] = json!(8);
    sample["name"] = json!("access_token");
    sample["value"] = json!("must_not_leak");
    sample["extra"] = json!("must_not_leak");
    db.observe(&sample);
    let result = history(&db, 8);
    assert_eq!(result["properties"][0]["mixedUnits"], true);
    assert!(result["properties"][0].get("mean").is_none());
    assert_eq!(result["errors"], 2);
    assert_eq!(result["readings"][2]["error"], "timeout");
    assert_eq!(result["readings"][3]["error"], "redacted");
    assert!(!result.to_string().contains("must_not_leak"));
}

fn snapshot(points: Vec<Value>) -> Value {
    json!({"devices":[{"did":"lamp","online":true,"properties":points}],
        "variables":[{"scope":"global","id":"demo","value":0}]})
}

#[test]
fn diff_uses_addresses_and_variables_not_names_positions_or_fetch_time() {
    let db = Samples::default();
    let mut old = point(1, json!(7));
    old["piid"] = json!(2);
    let mut new = point(2, json!(7.0));
    new["piid"] = json!(2);
    new["name"] = json!("changed display name");
    let before = db
        .save(&snapshot(vec![old, point(1, json!(true))]), 1)
        .unwrap();
    let mut after = snapshot(vec![point(2, json!(false)), new]);
    after["variables"][0]["value"] = json!(4);
    let after = db.save(&after, 2).unwrap();
    let args = json!({"before":before,"after":after});
    let d = db.compare(&args).unwrap();
    assert_eq!(d["compared"], 4);
    assert_eq!(d["changed"], 2);
    assert_eq!(d["unchanged"], 2);
    assert_eq!(d["complete"], true);
    let changes = d["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0]["kind"], "property");
    assert_eq!(changes[0]["before"]["value"], true);
    assert_eq!(changes[0]["after"]["value"], false);
    assert_eq!(changes[1]["kind"], "variable");
    assert_eq!(changes[1]["after"]["value"], 4);
    assert!(Samples::default().compare(&args).is_err());
    let all = db
        .compare(&json!({"before":after,"after":after,"onlyChanges":false}))
        .unwrap();
    assert_eq!(all["changes"].as_array().unwrap().len(), 4);
}

#[test]
fn missing_and_failed_reads_do_not_become_changes_or_zeroes() {
    let db = Samples::default();
    let before = db.save(&snapshot(vec![point(1, json!(0))]), 1).unwrap();
    let mut other = point(2, json!(11));
    other["piid"] = json!(2);
    let mut missing = point(2, json!(0));
    missing["error"] = json!("timeout");
    let after = db.save(&snapshot(vec![other, missing]), 2).unwrap();
    let r = db.compare(&json!({"before":before,"after":after})).unwrap();
    assert_eq!(r["changed"], 0);
    assert_eq!(r["unavailable"], 2);
    assert_eq!(r["complete"], false);
    assert_eq!(r["changes"], json!([]));
    assert_eq!(r["unavailableFields"][0]["status"], "unavailable");
    assert_eq!(r["unavailableFields"][0]["after"]["error"], "timeout");
    assert!(r["unavailableFields"][0]["after"].get("value").is_none());
    assert_eq!(r["unavailableFields"][1]["status"], "missing_before");
}

#[test]
fn diagnostics_rank_batteries_and_report_stale_range_timeout_and_reconnects() {
    let db = Samples::default();
    let mut devices = vec![];
    for (id, level) in [
        ("one", 18),
        ("two", 5),
        ("three", 99),
        ("four", -1),
        ("five", 20),
    ] {
        devices.push(
            json!({"did":id,"properties":[{"siid":3,"piid":1,"name":"battery-level",
            "source":"hub","unit":"percentage","value":level,"readAt":8*MIN}]}),
        )
    }
    let mut sensor = point(0, json!(21.5));
    sensor["name"] = json!("temperature");
    for i in [1, 2, 3, 6, 8] {
        db.online("lamp", i % 2 == 0, i * MIN);
        sensor["readAt"] = json!(i * MIN);
        db.observe(&sensor);
    }
    db.online("lamp", false, 9 * MIN);
    let mut old = point(9 * MIN, json!(0));
    old["piid"] = json!(3);
    old["observedAt"] = json!(MIN);
    let mut failed = point(9 * MIN, json!(0));
    failed["piid"] = json!(4);
    failed["error"] = json!("timeout");
    db.observe(&failed);
    let mut step = point(9 * MIN, json!(7));
    step["piid"] = json!(6);
    step["range"] = json!({"min":0,"max":10,"step":2});
    devices.push(json!({"did":"lamp","properties":[sensor,old,failed,step]}));
    let d = db.diagnostics(
        &json!({"devices":devices}),
        &json!({"batteryBelow":20,"staleMinutes":4,"unchangedMinutes":5}),
        10 * MIN,
    );
    assert_eq!(d["summary"]["lowBatteryCount"], 2);
    assert_eq!(d["lowBattery"][0]["did"], "two");
    assert_eq!(d["lowBattery"][1]["did"], "one");
    assert_eq!(d["sourceCounts"]["hub"], 5);
    assert_eq!(d["summary"]["timeouts24h"], 1);
    assert_eq!(d["summary"]["issueCounts"]["frequent_reconnect"], 1);
    assert_eq!(d["summary"]["issueCounts"]["out_of_range"], 2);
    assert_eq!(d["summary"]["issueCounts"]["stale"], 1);
    assert_eq!(d["summary"]["issueCounts"]["unchanged_sensor"], 1);
    assert_eq!(d["complete"], false);
}

#[test]
fn bounded_storage_evicts_oldest_entries() {
    let db = Samples::default();
    let old = db.save(&snapshot(vec![]), 0).unwrap();
    for n in 1..=12 {
        db.save(&snapshot(vec![]), n).unwrap();
    }
    assert!(db.compare(&json!({"before":old,"after":old})).is_err());
    let mut sample = point(0, json!(true));
    for i in 0..=16_384 {
        sample["readAt"] = json!(i);
        db.observe(&sample);
    }
    let report = db
        .history(&json!({"did":"lamp","limit":1}), 17_000)
        .unwrap();
    assert_eq!(report["total"], 16_384);
    assert_eq!(report["retentionLimited"], true);
    assert_eq!(report["count"], 1);
}

#[test]
fn empty_and_partial_snapshots_do_not_hide_unresolved_or_conflicting_fields() {
    let db = Samples::default();
    let a = db.save(&json!({"devices":[]}), 1).unwrap();
    let repeated = point(1, json!(1));
    let b = db
        .save(
            &snapshot(vec![
                repeated.clone(),
                repeated.clone(),
                json!({"name":"missing","error":"unavailable"}),
            ]),
            1,
        )
        .unwrap();
    let c = db
        .save(&snapshot(vec![repeated, point(1, json!(2))]), 1)
        .unwrap();
    let d = db.compare(&json!({"before":a,"after":b})).unwrap();
    assert_eq!(d["complete"], false);
    assert_eq!(d["unresolvedAfter"], 1);
    assert_eq!(d["unavailable"], 3);
    let d = db.compare(&json!({"before":b,"after":c})).unwrap();
    assert_eq!(d["unavailable"], 1);
    assert_eq!(
        d["unavailableFields"][0]["after"]["error"],
        "conflicting_samples"
    );
}

#[test]
fn event_batches_use_sample_timestamps_not_poll_time() {
    let db = Samples::default();
    for (time, value) in [
        (MIN, true),
        (MIN * 2, true),
        (MIN * 3, false),
        (MIN * 3, false),
        (MIN, true),
    ] {
        let mut p = point(5 * MIN, json!(value));
        p["observedAt"] = json!(time);
        db.observe(&p);
    }
    let stats = history(&db, 5 * MIN);
    let p = &stats["properties"][0];
    assert_eq!(p["eventCount"], 3);
    assert_eq!(p["estimatedDurationsMs"]["on"], 2 * MIN);
    assert_eq!(p["changes"], 1);
    assert_eq!(p["lastAt"], MIN * 3);
    assert_eq!(db.latest("lamp", 2, 1).unwrap()["value"], false);
    assert_eq!(
        db.history(&json!({"did":"lamp","minutes":1}), 5 * MIN)
            .unwrap()["count"],
        0
    );
}
