//! Aggregate fresh local VRF data without issuing commands.
use super::*;
fn rates(stats: &Value) -> Vec<Value> {
    stats["segments"].as_array().into_iter().flatten().filter_map(|s|{
        let duration=s["lastObservation"].as_u64()?.checked_sub(s["firstObservation"].as_u64()?)?;
        if duration<900000 || s["temperatureCoverageLimited"]!=false {return None}
        let delta=match s["mode"].as_str()?{"cool"=>s["dropC"].as_f64()?,"heat"=>s["riseC"].as_f64()?,_=>return None};
        Some(json!({"mode":s["mode"],"from":s["firstObservation"],"to":s["lastObservation"],"effectiveCPerHour":(36000000.*delta/duration as f64).round()/10.}))
    }).collect()
}
pub(super) async fn review(c: &dyn Tools, tail: &[&str]) -> Result<Value> {
    let days = match tail {
        [] => 1,
        ["--days", d] => d
            .parse::<u64>()
            .ok()
            .filter(|i| (1..=90).contains(i))
            .ok_or(BAD)?,
        _ => return Err(BAD),
    };
    let h = home::status(c, json!({"section":"health"})).await?;
    let mut units = vec![];
    let mut modes = std::collections::BTreeSet::new();
    let state = home::run(c, &json!({"verb":"room","words":["status"]}))
        .await
        .unwrap_or_default();
    let roster = h["vrf"].as_array().ok_or(BAD)?;
    let mut complete = !roster.is_empty();
    for u in roster {
        let name = u["name"].as_str().ok_or(BAD)?;
        let r = &u["reading"];
        let current = u["stale"] == false && r["transport"] == "native_miio" && r["online"] == true;
        complete &= current
            && r["power"].is_boolean()
            && (r["power"] == false || r["mode"].as_u64().is_some_and(|n| n <= 3));
        if current
            && r["power"] == true
            && let Some(m) = r["mode"].as_u64().filter(|m| *m <= 1)
        {
            modes.insert(m);
        }
        let data = home::status(
            c,
            json!({"section":"acHistory","device":name,"minutes":days*1440,"limit":500}),
        )
        .await
        .unwrap_or_default();
        let stats = &data["stats"];
        let presence = state["rooms"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|v| v["room"] == r["roomName"])
            .and_then(|v| v["presence"]["state"].as_str());
        let mut flags = vec![];
        if !current {
            flags.push("内机状态未确认，暂停自动调整建议")
        }
        if !u["sensorPinned"].as_bool().unwrap_or(false) {
            flags.push("未绑定独立温度计，请核对安装位置")
        }
        if current && u["coolingWeak"] == true {
            flags.push("长时间制冷温降偏弱")
        }
        if current && r["power"] == true && presence == Some("sustained_no_presence") {
            flags.push("持续未检测到人，建议核对是否需要节能模式")
        }
        let mut changes = data["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["property"] == "power")
            .filter_map(|v| Some((v["at"].as_u64()?, v["value"].as_bool()?)))
            .collect::<Vec<_>>();
        changes.sort_unstable();
        let mut last = None;
        let mut intervals = vec![];
        for pair in changes.windows(2) {
            if pair[1].0 - pair[0].0 > 600000 {
                last = None;
                continue;
            }
            if pair[0].1 != pair[1].1 {
                if let Some(t) = last
                    && pair[1].0 - t < 300000
                {
                    intervals.push(pair[1].0)
                }
                last = Some(pair[1].0)
            }
        }
        if !intervals.is_empty() {
            flags.push("五分钟内出现连续启停，核对手动操作与最短启停间隔")
        }
        let last_known=(!current && r.is_object()).then(||json!({"ageMs":u["ageMs"],"power":r["power"],"mode":r["modeName"],"inletC":r["roomTemperature"]}));
        units.push(json!({"device":name,"room":r["roomName"],"fresh":current,"power":current.then_some(&r["power"]),"mode":current.then_some(&r["modeName"]),
          "externalC":current.then_some(&u["externalTemperature"]),"inletC":current.then_some(&r["roomTemperature"]),"differenceC":current.then_some(&u["differenceC"]),"presence":presence,"lastKnown":last_known,
          "overview":stats["overview"],"thermalResponse":rates(stats),"shortCycles":intervals,"advice":flags,
          "historyAvailable":stats.is_object(),"coverageLimited":data["retentionLimited"]==true || stats["coverageLimited"]!=false,
          "detailLimited":data["truncated"]!=false||stats["segmentsTruncated"]==true}));
    }
    Ok(
        json!({"days":days,"units":units,"opposingActiveModes":(complete||modes.len()>1).then_some(modes.len()>1),"execute":false,"energyMeasured":false,"note":"温度变化率只描述观测区间，不代表能效或耗电。无人提示不自动关机。"}),
    )
}
#[test]
fn rates_require_observed_time() {
    let mut s = json!({"segments":[{"mode":"cool","dropC":1.5,"temperatureCoverageLimited":false,"firstObservation":0,"lastObservation":1800000}]});
    assert_eq!(rates(&s)[0]["effectiveCPerHour"], 3.);
    s["segments"][0]["temperatureCoverageLimited"] = json!(true);
    assert!(rates(&s).is_empty());
}

#[tokio::test]
async fn stale_readings_cannot_exclude_conflict_or_prompt_adjustments() {
    struct Peer(Value);
    impl Tools for Peer {
        fn call<'a>(
            &'a self,
            name: &'a str,
            args: Value,
        ) -> mijia_service::ports::Operation<'a, Value> {
            Box::pin(async move {
                if name == "mijia_status" && args["section"] == "health" {
                    Ok(json!({"local":{"vrf":self.0}}))
                } else {
                    Err(Error::Unavailable("fixture"))
                }
            })
        }
    }
    let unit = |mode: u32, stale: bool| json!({"name":format!("AC-{mode}"),"ageMs":if stale{400000}else{1000},"sensorPinned":true,"coolingWeak":stale,"stale":stale,"externalTemperature":20,"differenceC":-2,"reading":{"transport":"native_miio","online":true,"power":true,"mode":mode,"modeName":if mode==0{"cool"}else{"heat"},"roomTemperature":22}});
    let report = review(&Peer(json!([unit(0, false), unit(1, true)])), &[])
        .await
        .unwrap();
    let old = &report["units"][1];
    for field in ["mode", "power", "inletC", "externalC", "differenceC"] {
        assert!(old[field].is_null());
    }
    assert_eq!(old["advice"].as_array().unwrap().len(), 1);
    assert_eq!(old["lastKnown"]["inletC"], 22);
    assert!(report["opposingActiveModes"].is_null());
    assert_eq!(
        review(&Peer(json!([unit(0, false), unit(1, false)])), &[])
            .await
            .unwrap()["opposingActiveModes"],
        true
    );
    assert_eq!(
        review(&Peer(json!([unit(0, false)])), &[]).await.unwrap()["opposingActiveModes"],
        false
    );
}
