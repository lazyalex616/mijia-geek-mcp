//! Compare explicit expectations against read-back rules and the verified
//! pre-batch revisions. No recovery action is taken inside the guard.
use super::*;
const INCOMPLETE: Error = Error::Invalid("expected one assertion suite per verified batch item");

fn evaluate(previous: &Value, current: &Value, suite: &Value) -> Result<Value> {
    let baseline = simulation::test_suite(previous, None, suite).map_err(|_| INCOMPLETE)?;
    let candidate = simulation::test_suite(current, None, suite).map_err(|_| INCOMPLETE)?;
    let summary = &candidate["summary"];
    let decision = if candidate["passed"] == true {
        "passed"
    } else if baseline["passed"] != true
        || candidate["truncated"] == true
        || ["inconclusive", "exploratory", "disabled"]
            .iter()
            .any(|k| summary.get(*k).is_some())
    {
        "inconclusive"
    } else if summary["failed"].as_u64().is_some_and(|v| v > 0) {
        "regression"
    } else {
        "inconclusive"
    };
    Ok(
        json!({"decision":decision,"baselinePassed":baseline["passed"],"before":baseline["summary"],"current":summary,
        "failures":candidate["cases"].as_array().ok_or(INCOMPLETE)?.iter().filter(|case|case["status"]=="failed").map(|case|json!({"index":case["index"],"assertions":case["failedAssertions"]})).collect::<Vec<_>>() }),
    )
}

pub(super) async fn check(client: &dyn Tools, path: &Path, suite: &Value) -> Result<Value> {
    let tests = suite["rules"]
        .as_object()
        .filter(|r| (1..=64).contains(&r.len()))
        .ok_or(INCOMPLETE)?;
    let identity = analyze::verified_hub(client).await?;
    let proposal = crate::files::guard_preview(client, path).await?;
    if proposal["executed"] != false || proposal["canUndo"] != true {
        return Err(INCOMPLETE);
    }
    let mut results = vec![];
    let mut complete = true;
    let mut baseline_passed = true;
    let mut regression = false;
    let mut count = 0usize;
    for item in proposal["items"].as_array().ok_or(INCOMPLETE)? {
        if item["state"] != "verified" {
            complete = false;
            continue;
        }
        let id = item["id"].as_str().ok_or(INCOMPLETE)?;
        let cases = tests.get(id).ok_or(INCOMPLETE)?;
        count += cases["cases"].as_array().ok_or(INCOMPLETE)?.len();
        if count > 128 {
            return Err(INCOMPLETE);
        }
        let file = item["file"].as_str().ok_or(INCOMPLETE)?;
        if !file
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b"-json.".contains(&b))
            || !file.ends_with(".json")
        {
            return Err(INCOMPLETE);
        }
        let old = crate::files::guard_graph(&path.with_file_name(file))?;
        let current = client
            .call(
                "mijia_get_graph",
                json!({"id":id,"detail":"full","format":"json"}),
            )
            .await?;
        if current["hubKey"] != identity
            || old["hubKey"] != identity
            || current["graph"]["id"] != id
            || old["graph"]["id"] != id
            || current["truncated"] == true
            || current["hash"] != item["current"][0]
            || current["layoutHash"] != item["current"][1]
            || simulation::revision(&current["graph"]) != current["hash"]
            || old["graph"]["cfg"]["enable"] != current["graph"]["cfg"]["enable"]
        {
            return Err(Error::Conflict("batch graph changed while testing"));
        }
        let mut report = evaluate(&old["graph"], &current["graph"], cases)?;
        complete &= report["decision"] != "inconclusive";
        baseline_passed &= report["baselinePassed"] == true;
        regression |= report["decision"] == "regression";
        report["id"] = json!(id);
        report["version"] = item["current"].clone();
        results.push(report);
    }
    if results.len() != tests.len() {
        return Err(INCOMPLETE);
    }
    let check = crate::files::guard_preview(client, path).await?;
    if check["plan"] != proposal["plan"]
        || !check["plan"].is_string()
        || analyze::verified_hub(client).await? != identity
    {
        return Err(Error::Conflict("batch changed while testing"));
    }
    complete &= !regression || baseline_passed;
    let undo = if complete && regression {
        json!({"command":["mijia","rules","undo",path,"--execute","--plan",proposal["plan"]],"plan":proposal["plan"],"requiresReview":true})
    } else {
        Value::Null
    };
    Ok(
        json!({"execute":false,"complete":complete,"rules":results,"cases":count,"recommendUndo":complete&&regression,
        "decision":if !complete{"inconclusive"}else if regression{"regression"}else{"passed"},
        "undo":undo,"scope":"Rule logic and layout only. Does not reverse device actions or restore variable values."}),
    )
}
#[test]
fn requires_explicit_failed_postcondition_and_successful_baseline() {
    let graph = |value: bool| json!({"nodes":[{"id":"init","type":"onLoad","outputs":{"output":["target.trigger"]}},{"id":"target","type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"value":value}}]});
    let a = graph(true);
    let b = graph(false);
    let suite = json!({"cases":[{"scenario":{"expect":[{"action":{"value":true},"count":1}]}}]});
    assert_eq!(evaluate(&a, &b, &suite).unwrap()["decision"], "regression");
    assert_eq!(
        evaluate(&b, &b, &suite).unwrap()["decision"],
        "inconclusive"
    );
    assert_eq!(evaluate(&b, &a, &suite).unwrap()["decision"], "passed");
    assert_eq!(
        evaluate(&a, &b, &json!({"cases":[{"scenario":{}}]})).unwrap()["decision"],
        "inconclusive"
    );
}
