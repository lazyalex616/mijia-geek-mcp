use super::*;
use ring::digest::{SHA256, digest};

fn stamp(value: &Value) -> Result<String> {
    let bytes = mijia_rules::revision::canonical(value).map_err(|_| BAD)?;
    Ok(hex::encode(digest(&SHA256, bytes.as_bytes())))
}

/// The whole enabled set is part of a finding's identity. New writers,
/// manual edits and another hub must invalidate a prior review.
pub(super) fn label(rules: &Value, report: &mut Value) -> Result<()> {
    let mut scope = BTreeMap::new();
    for (id, r) in rules.as_object().ok_or(BAD)? {
        if r["graph"]["cfg"]["enable"] != true {
            continue;
        }
        let revision = mijia_rules::simulation::revision(&r["graph"]);
        if revision.is_null() {
            return Err(BAD);
        }
        scope.insert(id, json!([revision, r["hubKey"], r["name"]]));
    }
    let group = stamp(&json!(scope))?;
    for row in report["candidates"].as_array_mut().ok_or(BAD)? {
        row["reviewId"] = json!(stamp(&json!([group, row]))?);
    }
    report["scopeRevision"] = json!(group);
    Ok(())
}

pub(in crate::cli) fn reviewed(mut report: Value, ignore: Option<&Value>) -> Result<Value> {
    let Some(ignore) = ignore else {
        return Ok(report);
    };
    let bad = || Error::Invalid("expected ignored review IDs with reasons");
    let mut reasons = BTreeMap::new();
    for r in ignore["ignore"]
        .as_array()
        .filter(|v| v.len() <= 1024)
        .ok_or_else(bad)?
    {
        let key = r["reviewId"]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(bad)?;
        let reason = r["reason"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
            .ok_or_else(bad)?;
        if reasons.insert(key, reason).is_some() {
            return Err(bad());
        }
    }
    let mut recognized = vec![];
    let mut active = vec![];
    for mut row in std::mem::take(report["candidates"].as_array_mut().ok_or(BAD)?) {
        if let Some(reason) = reasons.remove(row["reviewId"].as_str().ok_or(BAD)?) {
            row["reviewReason"] = json!(reason);
            recognized.push(row);
        } else {
            active.push(row)
        }
    }
    report["originalCount"] = report["count"].clone();
    report["ignored"] = Value::Array(recognized);
    report["count"] = json!(active.len());
    report["candidates"] = Value::Array(active);
    report["unmatchedReviews"] = json!(reasons.into_keys().collect::<Vec<_>>());
    Ok(report)
}

#[test]
fn reviewing_a_pair_is_invalidated_by_external_edits() {
    let rule = |val: bool| json!({"hubKey":"testhub","graph":{"cfg":{"enable":true},"nodes":[{"id":"s","type":"onLoad","outputs":{"output":["l.trigger"]}},{"id":"l","type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"value":val}}]}});
    let mut raw = json!({"a":rule(true),"b":rule(false)});
    let out = offline_audit(&raw).unwrap();
    let ignore = json!({"ignore":[{"reviewId":out["candidates"][0]["reviewId"],"reason":"manual override"}]});
    let filtered = reviewed(out, Some(&ignore)).unwrap();
    assert_eq!(filtered["count"], 0);
    assert_eq!(filtered["ignored"][0]["reviewReason"], "manual override");
    raw["b"]["graph"]["nodes"][1]["props"]["value"] = json!(true);
    let changed = reviewed(offline_audit(&raw).unwrap(), Some(&ignore)).unwrap();
    assert_eq!(changed["count"], 1);
    assert_eq!(changed["unmatchedReviews"].as_array().unwrap().len(), 1);
}
