//! Immutable manifests with single-purpose progress markers. An interrupted
//! network call is never treated as a success, even when the graph now matches.
use super::*;

const INVALID: Error = Error::Invalid("invalid or incomplete private batch history");
const DRIFT: Error =
    Error::Conflict("batch cannot be undone while a rule has changed or has an unresolved write");

pub(super) struct Batch {
    pub path: PathBuf,
    rows: Vec<Value>,
}
fn metadata(value: &Value) -> Value {
    let cfg = &value["graph"]["cfg"];
    json!({"name":cfg["userData"]["name"],"enable":cfg["enable"]})
}
fn rev(value: &Value) -> Value {
    json!([value["hash"], value["layoutHash"]])
}
fn name_of(path: &Path) -> Result<&str> {
    path.file_name().and_then(|v| v.to_str()).ok_or(INVALID)
}
impl Batch {
    pub fn create(hub: &str, op: &str, paths: &[PathBuf], previews: &[&Value]) -> Result<Self> {
        let dir = history::parent(paths.first().ok_or(INVALID)?);
        if paths.len() != previews.len() || paths.len() > 1024 {
            return Err(INVALID);
        }
        let mut rows = vec![];
        for (file, proposal) in paths.iter().zip(previews) {
            let v = history::load(file)?;
            if v["hubKey"] != hub || v["graph"]["id"] != proposal["graphId"] {
                return Err(INVALID);
            }
            hash(proposal["hash"].as_str())?;
            layout_receipt(proposal, true)?;
            let name = name_of(file)?;
            if history::parent(file) != dir {
                let copy = dir.join(name);
                history::persist(&copy, read(file)?.as_bytes(), false)?;
                history::load(&copy)?;
            }
            rows.push(json!({"id":proposal["graphId"],"file":name,"before":rev(&v),
                "after":rev(proposal),"metadata":metadata(&v),"createdDefinitions":proposal["wouldCreateVariables"]}));
        }
        let body =
            json!({"format":"mijia-batch-v1","hubKey":hub,"operation":op,"items":rows}).to_string();
        let path = dir.join(format!("batch-{}.json", history::digest(body.as_bytes())));
        history::persist(&path, body.as_bytes(), false)?;
        Ok(Self { path, rows })
    }
    fn open(path: &Path, hub: &str) -> Result<Self> {
        let raw = read(path)?;
        let value: Value = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        if value["format"] != "mijia-batch-v1"
            || value["hubKey"] != hub
            || name_of(path)? != format!("batch-{}.json", history::digest(raw.as_bytes()))
        {
            return Err(INVALID);
        }
        let rows = value["items"]
            .as_array()
            .filter(|a| (1..=1024).contains(&a.len()))
            .ok_or(INVALID)?
            .clone();
        let mut seen = HashSet::new();
        for item in &rows {
            let path = member(path, item)?;
            let before = history::load(&path)?;
            let id = item["id"].as_str().ok_or(INVALID)?;
            if !seen.insert(id)
                || before["hubKey"] != hub
                || before["graph"]["id"] != id
                || item["before"] != rev(&before)
                || item["metadata"] != metadata(&before)
            {
                return Err(INVALID);
            }
            hash(item["after"][0].as_str())?;
            hash(item["after"][1].as_str())?;
        }
        Ok(Self {
            path: path.into(),
            rows,
        })
    }
    fn marker(&self, i: usize, phase: &str) -> PathBuf {
        self.path.with_extension(format!("{i}.{phase}"))
    }
    pub fn dispatched(&self, i: usize) -> Result<()> {
        history::persist(&self.marker(i, "sent"), b"pending\n", false)
    }
    pub fn confirmed(&self, i: usize) -> Result<()> {
        history::persist(&self.marker(i, "verified"), b"readback\n", false)
    }
    fn marked(&self, i: usize, phase: &str) -> Result<bool> {
        let path = self.marker(i, phase);
        if !path.try_exists().map_err(|_| INVALID)? {
            return Ok(false);
        }
        if read(&path)?
            != if matches!(phase, "sent" | "undoing") {
                "pending\n"
            } else {
                "readback\n"
            }
        {
            return Err(INVALID);
        }
        Ok(true)
    }
}
fn member(path: &Path, item: &Value) -> Result<PathBuf> {
    let file = item["file"].as_str().ok_or(INVALID)?;
    if file.is_empty()
        || !file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        || !file.ends_with(".json")
    {
        return Err(INVALID);
    }
    Ok(history::parent(path).join(file))
}
async fn status(client: &dyn Tools, hub: &str, batch: &Batch) -> Result<Value> {
    let mut report = vec![];
    let mut can_undo = true;
    for (i, item) in batch.rows.iter().enumerate() {
        let id = item["id"].as_str().ok_or(INVALID)?;
        let sent = batch.marked(i, "sent")?;
        let confirmed = batch.marked(i, "verified")?;
        if !sent && confirmed {
            return Err(INVALID);
        }
        let current = history::fetch(client, id, hub).await?;
        let version = rev(&current);
        let before = version == item["before"];
        let after = version == item["after"];
        let same = metadata(&current) == item["metadata"];
        // Restoring a legacy note can add a measured height, so the
        // original layout hash may differ from the verified undo receipt.
        let undo_started = batch.marked(i, "undoing")?;
        let marker = batch.marker(i, "restored");
        let restored = if marker.try_exists().map_err(|_| INVALID)? {
            let saved = serde_json::from_str::<Value>(&read(&marker)?).map_err(|_| INVALID)?;
            if !undo_started || saved[0] != item["before"][0] {
                return Err(INVALID);
            }
            Some(saved)
        } else {
            None
        };
        let reviewed = batch.marker(i, "reviewed");
        let observed = if reviewed.try_exists().map_err(|_| INVALID)? {
            let v: Value = serde_json::from_str(&read(&reviewed)?).map_err(|_| INVALID)?;
            if !sent
                || confirmed
                || v["id"] != id
                || v["file"] != item["file"]
                || (v["revision"] != item["before"] && v["revision"] != item["after"])
            {
                return Err(INVALID);
            }
            Some(v)
        } else {
            None
        };
        let state = if undo_started && restored.is_none() {
            "inspect"
        } else if let Some(undo) = restored {
            if version == undo && same {
                "atOriginal"
            } else {
                "changed"
            }
        } else if !sent {
            "notSent"
        } else if !confirmed && observed.is_none() {
            "inspect"
        } else if !same || observed.as_ref().is_some_and(|v| v["revision"] != version) {
            "changed"
        } else if before {
            "atOriginal"
        } else if after {
            "verified"
        } else {
            "changed"
        };
        can_undo &= !matches!(state, "inspect" | "changed");
        report.push(json!({"id":id,"state":state,"matchesBefore":before,"matchesExpected":after,"metadataChanged":!same,
            "file":item["file"],"current":version,"createdDefinitions":item["createdDefinitions"],
            "receiptConfirmed":confirmed,"reviewedReadback":observed.is_some(),"undoStarted":undo_started}));
    }
    workflow::recheck(client, hub).await?;
    Ok(
        json!({"batch":batch.path,"canUndo":can_undo,"items":report,"restoresDefinitions":false,"replaysDeviceActions":false}),
    )
}
pub(super) async fn inspect(client: &dyn Tools, hub: &str, path: &Path) -> Result<Value> {
    status(client, hub, &Batch::open(path, hub)?).await
}

pub(super) async fn undo(
    client: &dyn Tools,
    hub: &str,
    path: &Path,
    expected: Option<&str>,
) -> Result<Value> {
    let batch = Batch::open(path, hub)?;
    let mut result = status(client, hub, &batch).await?;
    if result["canUndo"] != true {
        return Err(DRIFT);
    }
    let mut pending = vec![];
    let mut previews = vec![];
    let mut ids = vec![];
    for (i, item) in batch.rows.iter().enumerate().rev() {
        if result["items"][i]["state"] != "verified" {
            continue;
        }
        let id = item["id"].as_str().ok_or(INVALID)?;
        let snapshot = member(path, item)?;
        let proposed = workflow::restore(client, hub, &snapshot, None).await?;
        if proposed["base"] != item["after"] || proposed["metadata"] != item["metadata"] {
            return Err(DRIFT);
        }
        let key = proposed["plan"].as_str().ok_or(INVALID)?.to_owned();
        ids.push(id.to_owned());
        previews.push(proposed);
        pending.push((snapshot, key, i));
    }
    let plan = workflow::approval(
        hub,
        "undo",
        &json!([
            name_of(path)?,
            result["items"],
            pending.iter().map(|p| &p.1).collect::<Vec<_>>()
        ]),
        expected,
    )?;
    result["plan"] = json!(plan);
    result["previews"] = json!(previews);
    result["executed"] = json!(false);
    if expected.is_some() {
        let mut receipts = vec![];
        for (index, (snapshot, key, i)) in pending.iter().enumerate() {
            history::persist(&batch.marker(*i, "undoing"), b"pending\n", false)
                .map_err(|err| workflow::outcome(&ids, index, err))?;
            let receipt = workflow::restore(client, hub, snapshot, Some(key))
                .await
                .map_err(|err| workflow::outcome(&ids, index, err))?;
            history::persist(
                &batch.marker(*i, "restored"),
                rev(&receipt["preview"]).to_string().as_bytes(),
                false,
            )
            .map_err(|err| workflow::outcome(&ids, index, err))?;
            receipts.push(receipt);
        }
        result["receipts"] = json!(receipts);
        result["executed"] = json!(true);
    }
    Ok(result)
}

/// Classify a lost receipt only by explicit review of two fresh matching
/// observations. No gateway writes, no claim about who produced the current
/// contents and no retries of either the original operation or an undo.
pub(super) async fn reconcile(
    client: &dyn Tools,
    hub: &str,
    path: &Path,
    expected: Option<&str>,
) -> Result<Value> {
    let batch = Batch::open(path, hub)?;
    let mut result = status(client, hub, &batch).await?;
    result["gatewayWrites"] = json!(0);
    result["executed"] = json!(false);
    result["evidence"] =
        json!("current graph only; delivery and variable effects are not inferred");
    let mut actions = vec![];
    let mut markers = vec![];
    let mut blocked = vec![];
    for (i, item) in batch.rows.iter().enumerate() {
        let current = &result["items"][i];
        if current["state"] == "changed" {
            blocked.push(item["id"].clone());
            continue;
        }
        if current["state"] != "inspect" {
            continue;
        }
        let before = current["matchesBefore"] == true;
        let undo = current["undoStarted"] == true;
        if current["metadataChanged"] == true
            || (!before && (undo || current["matchesExpected"] != true))
            || (!undo
                && item["createdDefinitions"]
                    .as_array()
                    .is_none_or(|v| !v.is_empty()))
        {
            blocked.push(item["id"].clone());
            continue;
        }
        let (target, evidence) = if undo {
            (batch.marker(i, "restored"), item["before"].clone())
        } else {
            (
                batch.marker(i, "reviewed"),
                json!({"id":item["id"],"file":item["file"],"revision":current["current"]}),
            )
        };
        actions.push(json!({"id":item["id"],"observed":if before {"atOriginal"}else{"atExpected"},"isUndo":undo}));
        markers.push((target, evidence));
    }
    result["blocked"] = json!(blocked);
    result["observations"] = json!(actions);
    if markers.is_empty() || !blocked.is_empty() {
        if expected.is_some() {
            return Err(DRIFT);
        }
        return Ok(result);
    }
    let digest = workflow::approval(
        hub,
        "reconcile",
        &json!([
            path.canonicalize().map_err(|_| INVALID)?,
            name_of(path)?,
            result["items"],
            actions
        ]),
        expected,
    )?;
    result["plan"] = json!(digest);
    if expected.is_some() {
        let again = Batch::open(path, hub)?;
        if again.rows != batch.rows
            || status(client, hub, &again).await?["items"] != result["items"]
        {
            return Err(DRIFT);
        }
        for (target, evidence) in markers {
            history::persist(&target, evidence.to_string().as_bytes(), false)?;
        }
        let after = status(client, hub, &batch).await?;
        result["items"] = after["items"].clone();
        result["canUndo"] = after["canUndo"].clone();
        result["executed"] = json!(true);
    }
    Ok(result)
}
