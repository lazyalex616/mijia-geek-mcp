//! Optional, bounded evidence. A success log on a writer is stronger than a
//! currently true predicate. It does not prove that the physical device moved.
use super::*;

const RULE_LIMIT: usize = 16;
const MINUTES: u64 = 60;
const PAIR_MS: u64 = 30_000;
type Receipts = BTreeMap<(String, String), Vec<u64>>;

fn nodes(item: &Value) -> impl Iterator<Item = (&str, &str)> {
    ["writers", "steps"]
        .into_iter()
        .flat_map(|field| item[field].as_array().into_iter().flatten())
        .filter_map(|w| Some((w["ruleId"].as_str()?, w["node"].as_str()?)))
}

fn ingest(trace: &Value, raw: &Value, id: &str, receipts: &mut Receipts) -> bool {
    let history = &trace["history"];
    if trace["id"] != id
        || trace["hash"] != raw[id]["hash"]
        || trace["enable"] != true
        || history["available"] != true
        || trace["truncated"] == true
    {
        return false;
    }
    let Some(events) = history["events"].as_array() else {
        return false;
    };
    for e in events {
        if e["kind"] == "receipt"
            && let (Some(at), Some(node)) = (e["at"].as_u64(), e["nodeId"].as_str())
        {
            receipts
                .entry((id.into(), node.into()))
                .or_default()
                .push(at);
        }
    }
    history["truncated"] != true && history["skipped"].as_u64().unwrap_or(0) == 0
}

fn score(item: &mut Value, receipts: &Receipts) {
    let mut times = BTreeSet::new();
    for (rule, node) in nodes(item) {
        if let Some(events) = receipts.get(&(rule.into(), node.into())) {
            times.extend(events.iter().map(|&at| (at, rule, node)));
        }
    }
    if times.is_empty() {
        return;
    }
    let mut last = None;
    let mut closest = None;
    for &(at, rule, _) in &times {
        if let Some((previous, other)) = last
            && rule != other
        {
            let gap = at - previous;
            if gap <= PAIR_MS && closest.is_none_or(|best| gap < best) {
                closest = Some(gap);
            }
        }
        last = Some((at, rule));
    }
    let base = item["rank"].as_u64().unwrap_or(0);
    let (bonus, why) = if closest.is_some() {
        (20, "不同规则的相关写入卡片在 30 秒内均有成功回执。")
    } else {
        (3, "相关写入卡片有成功回执。")
    };
    let count = times.len();
    let latest = times.last().map(|t| t.0);
    item["evidence"] = json!({"receipts":count,"latestAt":latest,"closestOtherRuleMs":closest,"bonus":bonus,"staticRank":base});
    item["rank"] = json!(base + bonus);
    item["severity"] = json!(match base + bonus {
        80.. => "high",
        40.. => "medium",
        _ => "low",
    });
    item["reason"] = json!(format!(
        "{}{}",
        item["reason"].as_str().unwrap_or_default(),
        why
    ));
}

pub(super) async fn annotate(client: &dyn Tools, raw: &Value, out: &mut Value) -> Result<()> {
    let candidates = out["candidates"].as_array_mut().ok_or(BAD)?;
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    for row in candidates.iter() {
        for (id, _) in nodes(row) {
            if seen.insert(id.to_string()) && ids.len() < RULE_LIMIT {
                ids.push(id.to_string())
            }
        }
    }
    let mut gaps = vec![];
    let mut receipts = Receipts::default();
    if !ids.is_empty() {
        let hub = verified_hub(client).await?;
        if ids.iter().any(|id| raw[id]["hubKey"] != hub) {
            return Err(Error::Replaced);
        }
        for id in &ids {
            let trace = client
                .call(
                    "mijia_trace",
                    json!({"id":id,"minutes":MINUTES,"limit":200,"allowHa":false}),
                )
                .await;
            if !trace.is_ok_and(|t| ingest(&t, raw, id, &mut receipts)) {
                gaps.push(id);
            }
        }
        if verified_hub(client).await? != hub {
            return Err(Error::Replaced);
        }
    }
    let mut boosted = 0;
    for row in candidates.iter_mut() {
        score(row, &receipts);
        if row.get("evidence").is_some() {
            boosted += 1;
        }
    }
    candidates.sort_by_key(|v| std::cmp::Reverse(v["rank"].as_u64()));
    out["staticOnly"] = json!(boosted == 0);
    out["evidence"] = json!({"minutes":MINUTES,"queriedRules":ids,"limitReached":seen.len()>ids.len(),
        "logsIncomplete":gaps,"boostedCandidates":boosted,"causalityProven":false,"pairWindowMs":PAIR_MS});
    out["note"] = json!(
        "已启用规则的静态候选按最近一小时的写入回执调整排序。日志不完整时保留已有线索。时间接近不能证明因果、执行时使用的规则版本或实际设备状态。"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rank_only_nearby_writer_receipts_from_distinct_rules() {
        let mut receipts = Receipts::default();
        let graph = json!({"a":{"hash":"current"},"b":{"hash":"current"}});
        let mut t = json!({"id":"a","hash":"current","enable":true,"history":{"available":true,
            "events":[{"kind":"receipt","at":1000,"nodeId":"x"},{"kind":"input","at":2000,"nodeId":"x"},
            {"kind":"receipt","at":2001,"nodeId":"not_a_writer"}]}});
        let row =
            json!({"rank":85,"writers":[{"ruleId":"a","node":"x"},{"ruleId":"b","node":"x"}]});
        assert!(ingest(&t, &graph, "a", &mut receipts));
        let mut one = row.clone();
        score(&mut one, &receipts);
        assert_eq!(one["rank"], 88);
        assert_eq!(one["evidence"]["receipts"], 1);
        assert!(one["evidence"]["closestOtherRuleMs"].is_null());
        t["id"] = json!("b");
        t["hash"] = json!("changed");
        assert!(!ingest(&t, &graph, "b", &mut receipts));
        assert!(!receipts.contains_key(&("b".into(), "x".into())));
        t["hash"] = json!("current");
        t["history"]["events"][0]["at"] = json!(9000);
        t["history"]["truncated"] = json!(true);
        assert!(!ingest(&t, &graph, "b", &mut receipts));
        let mut both = row.clone();
        score(&mut both, &receipts);
        assert_eq!(both["rank"], 105);
        assert_eq!(both["evidence"]["closestOtherRuleMs"], 8000);
        receipts.insert(("b".into(), "x".into()), vec![31001]);
        let mut far = row;
        score(&mut far, &receipts);
        assert_eq!(far["rank"], 88);
    }
}
