//! Read-only preflight, local version history and explicit execution.
//! A write with an ambiguous result always terminates the batch.
use super::*;

type Parsed<T> = std::result::Result<T, &'static str>;

pub enum Task {
    Snapshot(archive::Command),
    Reconcile(PathBuf, Option<String>),
    Batch(PathBuf),
    Undo(PathBuf, Option<String>),
    Drift(PathBuf),
    Prune(PathBuf, u64, Option<u64>, Option<String>),
    Layout(String, PathBuf, Option<String>),
    History(String, PathBuf),
    Diff(PathBuf, PathBuf),
    RemoteDiff(PathBuf),
    Restore(PathBuf, Option<String>),
    Migrate {
        from: String,
        to: String,
        ids: Vec<String>,
        map: Option<PathBuf>,
        export: Option<PathBuf>,
        dir: PathBuf,
        plan: Option<String>,
    },
    Template(String, PathBuf),
    Copy(PathBuf, PathBuf, String, Option<String>, Option<PathBuf>),
}

impl Task {
    pub(super) fn parse(verb: &str, args: &[String]) -> Parsed<Option<Self>> {
        if let Some(cmd) = archive::Command::parse(verb, args)? {
            return Ok(Some(Self::Snapshot(cmd)));
        }
        if !matches!(
            verb,
            "batch"
                | "reconcile"
                | "undo"
                | "drift"
                | "prune"
                | "layout"
                | "history"
                | "diff"
                | "restore"
                | "migrate"
                | "template"
                | "copy"
        ) {
            return Ok(None);
        }
        let mut iter = args.iter();
        let (mut plan, mut map, mut dir) = (None, None, None);
        let mut execute = None;
        let mut export = None;
        let mut json_output = false;
        let mut values = vec![];
        let writable = matches!(
            verb,
            "layout" | "restore" | "migrate" | "copy" | "undo" | "prune" | "reconcile"
        );
        let (mut keep_days, mut max_mib) = (None, None);
        while let Some(arg) = iter.next() {
            let mut value = || {
                iter.next()
                    .filter(|x| !x.trim().is_empty() && !x.starts_with('-'))
                    .ok_or("missing rules argument")
            };
            match arg.as_str() {
                "--json" if !json_output => json_output = true,
                "--keep-days" if verb == "prune" && keep_days.is_none() => {
                    keep_days = Some(
                        value()?
                            .parse::<u64>()
                            .ok()
                            .filter(|n| (1..=3650).contains(n))
                            .ok_or("expected 1..3650 retention days")?,
                    )
                }
                "--max-mib" if verb == "prune" && max_mib.is_none() => {
                    max_mib = Some(
                        value()?
                            .parse::<u64>()
                            .ok()
                            .filter(|n| (1..=1_048_576).contains(n))
                            .ok_or("expected 1..1048576 MiB")?,
                    )
                }
                "--execute" | "--dry-run" if writable && execute.is_none() => {
                    execute = Some(arg == "--execute")
                }
                "--export" if matches!(verb, "migrate" | "copy") && export.is_none() => {
                    export = Some(PathBuf::from(value()?))
                }
                "--plan" if writable && plan.is_none() => plan = Some(value()?.clone()),
                "--map" if verb == "migrate" && map.is_none() => {
                    map = Some(PathBuf::from(value()?))
                }
                "--dir" if matches!(verb, "migrate" | "history" | "layout") && dir.is_none() => {
                    dir = Some(PathBuf::from(value()?))
                }
                token if !token.starts_with('-') && !token.trim().is_empty() => {
                    values.push(token.to_owned())
                }
                _ => return Err("unknown or repeated rules option"),
            }
        }
        if execute == Some(true) && export.is_some() {
            return Err("--export is for preview only");
        }
        if (execute == Some(true)) != plan.is_some()
            || plan.as_deref().is_some_and(|s| !history::valid_key(s))
        {
            return Err("preview first, then supply --execute --plan PREVIEW_DIGEST");
        }
        let dir = dir.unwrap_or_else(|| "rules".into());
        Ok(Some(match (verb, values.as_slice()) {
            ("layout", [id]) => Self::Layout(id.clone(), dir, plan),
            ("batch", [path]) => Self::Batch(path.into()),
            ("reconcile", [path]) => Self::Reconcile(path.into(), plan),
            ("undo", [path]) => Self::Undo(path.into(), plan),
            ("drift", [path]) => Self::Drift(path.into()),
            ("prune", [path]) => Self::Prune(
                path.into(),
                keep_days.ok_or("specify --keep-days N")?,
                max_mib,
                plan,
            ),
            ("history", [id]) => Self::History(id.clone(), dir),
            ("diff", [file]) => Self::RemoteDiff(file.into()),
            ("diff", [a, b]) => Self::Diff(a.into(), b.into()),
            ("restore", [file]) => Self::Restore(file.into(), plan),
            ("template", [id, file]) => Self::Template(id.clone(), file.into()),
            ("copy", [file, bindings, name]) => {
                Self::Copy(file.into(), bindings.into(), name.clone(), plan, export)
            }
            ("migrate", [from, to, ids @ ..]) if from != to => Self::Migrate {
                from: from.clone(),
                to: to.clone(),
                ids: ids.to_vec(),
                map,
                export,
                dir,
                plan,
            },
            _ => return Err("invalid rules arguments; see rules help"),
        }))
    }

    pub(super) fn offline(&self) -> Result<bool> {
        let value = match self {
            Self::Snapshot(cmd) => match cmd.offline()? {
                None => return Ok(false),
                Some(report) => report,
            },
            Self::History(id, path) => history::versions(path, id)?,
            Self::Prune(dir, days, limit, key) => {
                archive::prune(dir, *days, *limit, key.as_deref())?
            }
            Self::Diff(left, right) => history::compare(left, right)?,
            _ => return Ok(false),
        };
        println!("{value}");
        if matches!(self,Self::Snapshot(cmd) if cmd.verifying()) && value["complete"] != true {
            return Err(Error::Conflict(
                "archive missing, mixed or damaged; inspect verification results",
            ));
        }
        Ok(true)
    }

    pub(super) async fn request(&self, client: &dyn Tools) -> Result<()> {
        if self.offline()? {
            return Ok(());
        }
        let hub = identity(client).await?;
        let result = match self {
            Self::RemoteDiff(path) => history::remote_diff(client, &hub, path).await?,
            Self::Batch(path) => batch::inspect(client, &hub, path).await?,
            Self::Snapshot(cmd) => cmd.run(client, &hub).await?,
            Self::Reconcile(path, key) => {
                batch::reconcile(client, &hub, path, key.as_deref()).await?
            }
            Self::Undo(path, key) => batch::undo(client, &hub, path, key.as_deref()).await?,
            Self::Drift(path) => archive::drift(client, &hub, path).await?,
            Self::Layout(id, dir, plan) => {
                layout::run(client, &hub, id, dir, plan.as_deref()).await?
            }
            Self::Restore(path, plan) => restore(client, &hub, path, plan.as_deref()).await?,
            Self::Migrate {
                from,
                to,
                ids,
                map,
                export,
                dir,
                plan,
            } => {
                let mapping = map
                    .as_ref()
                    .map(|file| document(file))
                    .transpose()?
                    .unwrap_or_else(|| json!({}));
                let automatic = ids.is_empty();
                let ids = if automatic {
                    transfer::discover(client, from).await?
                } else {
                    ids.clone()
                };
                let req = transfer::Migration {
                    from,
                    to,
                    ids: &ids,
                    automatic,
                    export: export.as_deref(),
                    map: &mapping,
                    dir,
                };
                req.run(client, &hub, plan.as_deref()).await?
            }
            Self::Template(id, path) => transfer::export(client, &hub, id, path).await?,
            Self::Copy(path, bindings, name, plan, export) => {
                transfer::copy(
                    client,
                    &hub,
                    document(path)?,
                    document(bindings)?,
                    name,
                    plan.as_deref(),
                    export.as_deref(),
                )
                .await?
            }
            _ => return Err(Error::Invalid("local rule operation")),
        };
        println!("{result}");
        Ok(())
    }
}

fn document(path: &Path) -> Result<Value> {
    let parsed = serde_json::from_str::<Value>(&read(path)?)
        .map_err(|_| Error::Invalid("invalid rule workflow document"))?;
    if !parsed.is_object() {
        return Err(Error::Invalid("expected JSON object"));
    }
    Ok(parsed)
}

pub(super) async fn identity(client: &dyn Tools) -> Result<String> {
    let v = client.call("mijia_status", json!({"verify":true})).await?;
    if v["connected"] != true || v["responsive"] != true || v["truncated"] == true {
        return Err(Error::Disconnected);
    }
    Ok(v["hubKey"]
        .as_str()
        .filter(|s| history::valid_key(s))
        .ok_or(Error::Invalid(
            "verify trusted hub binding on a 0.9+ server",
        ))?
        .to_owned())
}

pub(super) async fn recheck(client: &dyn Tools, key: &str) -> Result<()> {
    if identity(client).await? != key {
        return Err(Error::Replaced);
    }
    Ok(())
}

// Only the arguments and verified identity are hashed. A dry-run create may
// allocate a different graph ID on each preview, and is not a reservation.
pub(super) fn approval(
    hub: &str,
    op: &str,
    proposal: &Value,
    expected: Option<&str>,
) -> Result<String> {
    let digest = history::digest(json!([hub, op, proposal]).to_string().as_bytes());
    if expected.is_some_and(|s| s != digest) {
        return Err(Error::Conflict("plan changed; review a fresh preview"));
    }
    Ok(digest)
}

pub(super) fn preview_receipt(reply: &Value, id: Option<&str>) -> Result<()> {
    if reply["truncated"] == true
        || reply["dryRun"] != true
        || reply["valid"] == false
        || id.is_some_and(|id| reply["graphId"] != id)
        || hash(reply["hash"].as_str()).is_err()
        || layout_receipt(reply, true).is_err()
    {
        return Err(Error::Protocol("incomplete preview, expected 0.9+ server"));
    }
    Ok(())
}

pub(super) fn outcome(ids: &[String], index: usize, err: Error) -> Error {
    if ids.len() == 1 {
        return err;
    }
    let data = json!({"confirmed":ids[..index],"inspect":ids[index],"notSent":ids[index+1..]});
    Error::Partial(format!(
        "{data}: {err}. Read back before taking further action, never replay the batch"
    ))
}

pub(super) async fn verify_saved(
    client: &dyn Tools,
    id: &str,
    hub: &str,
    expected: &Value,
) -> Result<Value> {
    let saved = history::fetch(client, id, hub)
        .await
        .map_err(|_| Error::Unknown(format!("readback of {id}")))?;
    if saved["hash"] != expected["hash"] || saved["layoutHash"] != expected["layoutHash"] {
        return Err(Error::Unknown(format!("revision mismatch for {id}")));
    }
    Ok(saved)
}

pub(super) async fn restore(
    client: &dyn Tools,
    hub: &str,
    path: &Path,
    expected: Option<&str>,
) -> Result<Value> {
    restore_checked(client, hub, path, expected, None).await
}

pub(super) async fn restore_checked(
    client: &dyn Tools,
    hub: &str,
    path: &Path,
    expected: Option<&str>,
    captured: Option<&Path>,
) -> Result<Value> {
    let previous = history::load(path)?;
    if previous["hubKey"] != hub {
        return Err(Error::Conflict("restore targets a different hub"));
    }
    let id = previous["graph"]["id"]
        .as_str()
        .ok_or(Error::Invalid("rule ID"))?;
    let current = history::fetch(client, id, hub).await?;
    // Preserve the current name and enable state. Restoring card wiring
    // must not implicitly enable an automation or rewind live variables.
    let mut args = json!({"id":id,"baseHash":current["hash"],"baseLayoutHash":current["layoutHash"],"nodes":previous["graph"]["nodes"],"dryRun":true});
    // The native editor carries measured dimensions and recomputes the
    // height of edited notes. Reproduce that normalization locally and
    // reject any extra movement, content changes or revision surprises.
    let mut nodes = previous["graph"]["nodes"]
        .as_array()
        .ok_or(Error::Invalid("missing archived cards"))?
        .clone();
    let before = current["graph"]["nodes"]
        .as_array()
        .ok_or(Error::Invalid("missing current cards"))?;
    mijia_rules::diff::carry(before, &mut nodes)?;
    if mijia_rules::diff::Changes::between(before, &nodes)?.any() {
        nodes = mijia_rules::layout::arrange(&nodes, &Default::default())?.nodes;
    }
    let rev = mijia_rules::revision::Revisions::of(&nodes)?;
    let adjusted: Vec<_> = nodes
        .iter()
        .zip(previous["graph"]["nodes"].as_array().unwrap())
        .filter_map(|(next, old)| {
            let (a, b) = (&old["cfg"]["pos"], &next["cfg"]["pos"]);
            (a != b).then(|| json!({"id":old["id"],"before":a,"after":b}))
        })
        .collect();
    if rev.hash.as_str() != previous["hash"]
        || adjusted.iter().any(|d| {
            ["x", "y"]
                .iter()
                .any(|k| d["before"][*k].is_number() && d["before"][*k] != d["after"][*k])
        })
    {
        return Err(Error::Conflict(
            "restore would change a card or an explicit coordinate",
        ));
    }
    let metadata = json!({"name":current["graph"]["cfg"]["userData"]["name"],"enable":current["graph"]["cfg"]["enable"]});
    let plan = approval(hub, "restore", &json!([args, rev, metadata]), expected)?;
    let proposed = client.call("mijia_update_graph", args.clone()).await?;
    preview_receipt(&proposed, Some(id))?;
    if proposed["hash"] != previous["hash"] || proposed["layoutHash"] != rev.layout_hash.as_str() {
        return Err(Error::Conflict("server proposed different cards or layout"));
    }
    let mut result = json!({"id":id,"base":[current["hash"],current["layoutHash"]],"metadata":metadata,"plan":plan,"preview":proposed,"layoutAdjustments":adjusted,"restored":false,"preserved":["name","enable","variableValues"]});
    if expected.is_none() {
        return Ok(result);
    }
    if proposed["hash"] == current["hash"] && proposed["layoutHash"] == current["layoutHash"] {
        result["unchanged"] = json!(true);
        return Ok(result);
    }
    recheck(client, hub).await?;
    let root = history::parent(path);
    let dir = if root.file_name().is_some_and(|s| s == ".mijia-history") {
        history::parent(root)
    } else {
        root
    };
    // Restoring a version from a sealed archive must never add files to it.
    let dir = if dir.join("index.json").is_file() && dir.join("backup.json").is_file() {
        history::parent(dir)
    } else {
        dir
    };
    let backup = if let Some(captured) = captured {
        let saved = history::load(captured)?;
        if saved["graph"] != current["graph"] || saved["hubKey"] != hub {
            return Err(Error::Conflict("rule changed since recovery capture"));
        }
        captured.to_owned()
    } else {
        history::archive(
            dir,
            &current,
            "rules restore",
            &format!(
                "Restore saved content {} and layout {}",
                previous["hash"], previous["layoutHash"]
            ),
        )?
    };
    args["dryRun"] = json!(false);
    let receipt = client.call("mijia_update_graph", args).await?;
    if receipt["success"] != true || receipt["truncated"] == true || receipt["dryRun"] == true {
        return Err(Error::Unknown(format!("restore {id}")));
    }
    let saved = verify_saved(client, id, hub, &proposed).await?;
    if saved["graph"]["cfg"]["userData"]["name"] != metadata["name"]
        || saved["graph"]["cfg"]["enable"] != metadata["enable"]
    {
        return Err(Error::Unknown(format!("restore metadata changed for {id}")));
    }
    result["restored"] = json!(true);
    result["undo"] = json!(backup);
    Ok(result)
}

struct Proposed<'a> {
    path: &'a Path,
    source: String,
    rule: Rule,
    preview: Value,
}

pub(super) async fn push(client: &dyn Tools, paths: &[PathBuf], preview: bool) -> Result<()> {
    reviewed(client, paths, preview, None, None)
        .await
        .map(|_| ())
}

pub(super) async fn reviewed(
    client: &dyn Tools,
    paths: &[PathBuf],
    preview: bool,
    dir: Option<&Path>,
    expected: Option<&str>,
) -> Result<Value> {
    let guarded = dir.is_some() || expected.is_some();
    if guarded && (preview != dir.is_some() || preview == expected.is_some()) {
        return Err(Error::Invalid("review mode"));
    }
    if paths.is_empty() || paths.len() > 1024 {
        return Err(Error::Invalid("missing rules"));
    }
    let mut pending = vec![];
    let mut ids = vec![];
    let mut seen = HashSet::new();
    for path in paths {
        let source = read(path)?;
        let rule = Rule::parse(&source)?;
        if !seen.insert(rule.id.clone()) {
            return Err(Error::Invalid("duplicate rule ID in batch"));
        }
        ids.push(rule.id.clone());
        pending.push(Proposed {
            path,
            source,
            rule,
            preview: Value::Null,
        });
    }
    // Validate the entire batch before sending its first mutation.
    for p in &mut pending {
        let mut args = p.rule.arguments(true);
        if guarded {
            args["includeCandidate"] = json!(true)
        }
        let data = client.call("mijia_put_graph_text", args).await?;
        if data["truncated"] == true
            || data["valid"] == false
            || data.get("id").is_some_and(|id| id != p.rule.id.as_str())
            || data["graphId"] != p.rule.id
            || hash(data["hash"].as_str()).is_err()
            || layout_receipt(&data, p.rule.layout.is_some()).is_err()
        {
            return Err(Error::Protocol("incomplete or mismatched preview"));
        }
        if preview && !guarded {
            println!("{data}");
        }
        p.preview = data;
    }
    if preview && !guarded {
        return Ok(Value::Null);
    }
    let hub = identity(client).await?;
    let mut result = json!({"executed":false});
    if guarded {
        let mut proposals = vec![];
        let mut candidates = vec![];
        for p in &pending {
            preview_receipt(&p.preview, Some(&p.rule.id))?;
            history::check_origin(p.path, &p.rule, &hub)?;
            if p.preview["hubKey"] != hub
                || !p.preview["candidateKey"]
                    .as_str()
                    .is_some_and(history::valid_key)
            {
                return Err(Error::Protocol("expected a 1.0+ service candidate"));
            }
            let mut image = p.preview.clone();
            image["graph"] = image["candidate"].take();
            history::check_graph(&image, &p.rule.id, &hub)?;
            if read(p.path)? != p.source {
                return Err(Error::Conflict("file changed during review"));
            }
            proposals.push(json!({"id":p.rule.id,"body":history::digest(p.source.as_bytes()),"candidateKey":p.preview["candidateKey"]}));
            candidates.push((image["graph"].take(), &p.preview));
        }
        result["plan"] = json!(approval(&hub, "push", &json!(proposals), expected)?);
        recheck(client, &hub).await?;
        if let Some(export) = dir {
            result["exported"] = json!(transfer::export_candidates(export, candidates)?);
            for item in &mut pending {
                if let Some(map) = item.preview.as_object_mut() {
                    map.shift_remove("candidate");
                }
            }
            result["previews"] = json!(pending.iter().map(|p| &p.preview).collect::<Vec<_>>());
            return Ok(result);
        }
    }
    let mut snapshots = vec![];
    // Persist every pre-image before committing anything. Failure here is
    // safe: the hub has not received a write, and no local edit is overwritten.
    for p in &mut pending {
        history::check_origin(p.path, &p.rule, &hub)?;
        let snapshot = history::fetch(client, &p.rule.id, &hub).await?;
        if snapshot["hash"] != p.rule.base
            || p.rule
                .layout
                .as_ref()
                .is_some_and(|h| snapshot["layoutHash"] != *h)
        {
            return Err(Error::Conflict("rule changed after preview"));
        }
        if read(p.path)? != p.source {
            return Err(Error::Conflict("file changed during preflight"));
        }
        if p.preview.get("hubKey").is_some_and(|key| key != &hub) {
            return Err(Error::Replaced);
        }
        if p.rule.layout.is_none() {
            // Legacy files have no layout header. Bind the write to what was
            // actually archived so concurrent moves still cause a conflict.
            p.rule.layout = layout_receipt(&snapshot, true)?;
        }
        snapshots.push(history::archive(
            history::parent(p.path),
            &snapshot,
            "rules push",
            "Apply local text edits",
        )?);
    }
    let batch = batch::Batch::create(
        &hub,
        "push",
        &snapshots,
        &pending.iter().map(|p| &p.preview).collect::<Vec<_>>(),
    )?;
    result["batch"] = json!(batch.path);
    if !guarded {
        eprintln!("Private batch {}", batch.path.display());
    }
    let mut receipts = vec![];
    for (index, p) in pending.iter().enumerate() {
        let apply = async {
            recheck(client, &hub).await?;
            if read(p.path)? != p.source {
                return Err(Error::NotSent("rule file changed during preflight"));
            }
            let mut args = p.rule.arguments(false);
            if guarded {
                args["expectedCandidate"] = p.preview["candidateKey"].clone();
            }
            batch.dispatched(index)?;
            let receipt = client.call("mijia_put_graph_text", args).await?;
            let partial = || {
                Error::Partial(format!(
                    "{}: verify the hub before retrying; keep the local file",
                    p.rule.id
                ))
            };
            let updated =
                Rule::receipt(&receipt, &p.rule.id, Some(&p.rule)).map_err(|_| partial())?;
            if receipt["dryRun"] == true
                || receipt["hash"] != p.preview["hash"]
                || receipt["layoutHash"] != p.preview["layoutHash"]
                || receipt.get("hubKey").is_some_and(|h| h != &hub)
            {
                return Err(partial());
            }
            verify_saved(client, &p.rule.id, &hub, &p.preview).await?;
            batch.confirmed(index).map_err(|_| partial())?;
            save(&updated, p.path, Some(&p.source)).map_err(|_| partial())?;
            history::record_head(p.path, &updated, Some(&hub)).map_err(|_| partial())?;
            if guarded {
                receipts.push(receipt)
            } else {
                let mut receipt = receipt;
                receipt["batch"] = json!(batch.path);
                println!("{receipt}");
            }
            Ok(())
        };
        apply
            .await
            .map_err(|e| batch_error(&batch.path, &ids, index, e))?;
    }
    result["executed"] = json!(true);
    result["receipts"] = json!(receipts);
    Ok(result)
}
pub(super) fn batch_error(path: &Path, ids: &[String], index: usize, error: Error) -> Error {
    let error = outcome(ids, index, error);
    match error {
        Error::Partial(msg) => Error::Partial(format!("{msg}. Review batch {}", path.display())),
        Error::Unknown(msg) => Error::Unknown(format!("{msg}. Review batch {}", path.display())),
        _ => error,
    }
}
