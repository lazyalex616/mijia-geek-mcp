//! Repair congested cards without rearranging unrelated regions.
use super::*;
use mijia_rules::{
    layout::{self, Mode, Options, Report},
    nodes,
    revision::Revisions,
};

fn quality(r: &Report) -> [usize; 6] {
    [
        r.overlaps.len(),
        r.missing_positions.len(),
        r.edges_through_cards.len(),
        r.crossings,
        r.possible_overlaps.len(),
        r.back_edges,
    ]
}

fn summary(r: &Report) -> Value {
    json!({"overlaps":r.overlaps.len(),"possibleOverlaps":r.possible_overlaps.len(),"missingPositions":r.missing_positions.len(),"edgesThroughCards":r.edges_through_cards.len(),"crossings":r.crossings,"backEdges":r.back_edges})
}

fn movable(n: &Value) -> bool {
    n["type"]
        .as_str()
        .is_some_and(|kind| kind != "nop" && nodes::lookup(kind).is_some())
}

fn choose(source: &[Value], before: &Report) -> Result<Option<layout::Layout>> {
    let mut targets = HashSet::<String>::new();
    let mut candidates = vec![];
    if !before.missing_positions.is_empty() {
        candidates.push(targets.clone());
    }
    for pairs in [&before.overlaps, &before.possible_overlaps] {
        if !pairs.is_empty() {
            targets.extend(pairs.iter().flatten().cloned());
            candidates.push(targets.clone());
        }
    }
    if !before.edges_through_cards.is_empty() {
        for line in &before.edges_through_cards {
            for id in line["cards"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                targets.insert(id.to_owned());
            }
        }
        candidates.push(targets.clone());
        for line in &before.edges_through_cards {
            for k in ["from", "to"] {
                if let Some(id) = line[k].as_str() {
                    targets.insert(id.to_owned());
                }
            }
        }
        candidates.push(targets.clone());
    }
    // A crossing count alone has no edge identity. Only move an entire
    // component if a report for that component also shows a crossing.
    if before.crossings > 0 {
        let by_id: HashMap<_, _> = source
            .iter()
            .map(|n| (n["id"].as_str().unwrap(), n))
            .collect();
        for region in &before.regions {
            let ids: Vec<_> = region["ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if ids.len() >= 4 {
                let group: Vec<Value> = ids
                    .iter()
                    .filter_map(|id| by_id.get(*id).copied().cloned())
                    .collect();
                if layout::report(&group).crossings > 0 {
                    targets.extend(ids.into_iter().map(str::to_owned));
                }
            }
        }
        if !targets.is_empty() {
            candidates.push(targets);
        }
    }
    let baseline = quality(before);
    let mut best_key = (baseline, 0);
    let mut best = None;
    candidates.dedup();
    for affected in candidates {
        let pinned = source
            .iter()
            .filter(|n| !movable(n) || !affected.contains(n["id"].as_str().unwrap()))
            .map(|n| n["id"].as_str().unwrap().to_owned())
            .collect();
        let next = layout::arrange(
            source,
            &Options {
                mode: Mode::Full,
                pinned,
            },
        )?;
        let score = quality(&next.report);
        let key = (score, next.placed.len());
        if key >= best_key
            || score.iter().zip(baseline).any(|(new, old)| *new > old)
            || next
                .report
                .overlaps
                .iter()
                .flatten()
                .any(|id| next.placed.contains(id))
        {
            continue;
        }
        best_key = key;
        best = Some(next);
    }
    Ok(best)
}

pub(super) async fn run(
    client: &dyn Tools,
    hub: &str,
    id: &str,
    dir: &Path,
    expected: Option<&str>,
) -> Result<Value> {
    let image = history::fetch(client, id, hub).await?;
    let source = image["graph"]["nodes"]
        .as_array()
        .ok_or(Error::Invalid("layout nodes"))?;
    let before = layout::report(source);
    let mut result = json!({"id":id,"executed":false,"improved":false,"before":summary(&before),"model":before.model});
    let Some(next) = choose(source, &before)? else {
        if expected.is_some() {
            return Err(Error::Conflict("layout changed since preview"));
        }
        return Ok(result);
    };
    let rev = Revisions::of(&next.nodes)?;
    if image["hash"] != rev.hash.as_str() {
        return Err(Error::Conflict("layout would change rule logic"));
    }
    let mut positions = json!({});
    for (n, old) in next.nodes.iter().zip(source) {
        let p = &n["cfg"]["pos"];
        if p == &old["cfg"]["pos"] {
            continue;
        }
        let key = n["id"].as_str().ok_or(Error::Invalid("layout node ID"))?;
        for k in ["x", "y", "width", "height"] {
            positions[key][k] = p[k].clone();
        }
    }
    let mut args = json!({"id":id,"baseHash":image["hash"],"baseLayoutHash":image["layoutHash"],"positions":positions,"dryRun":true});
    let plan = workflow::approval(hub, "layout", &args, expected)?;
    let preview = client.call("mijia_patch_graph", args.clone()).await?;
    workflow::preview_receipt(&preview, Some(id))?;
    if preview["hash"] != image["hash"] || preview["layoutHash"] != rev.layout_hash.as_str() {
        return Err(Error::Conflict("server proposed a different layout"));
    }
    result["improved"] = json!(true);
    result["plan"] = json!(plan);
    result["positions"] = positions;
    result["after"] = summary(&next.report);
    result["preview"] = preview.clone();
    if expected.is_none() {
        return Ok(result);
    }
    workflow::recheck(client, hub).await?;
    fs::create_dir_all(dir).map_err(|_| Error::Storage("cannot create rules directory"))?;
    let backup = history::archive(
        dir,
        &image,
        "rules layout",
        "Repair card geometry while preserving logic",
    )?;
    args["dryRun"] = json!(false);
    let receipt = client.call("mijia_patch_graph", args).await?;
    if receipt["truncated"] == true
        || receipt["dryRun"] == true
        || receipt["graphId"] != id
        || receipt["hash"] != preview["hash"]
        || receipt["layoutHash"] != preview["layoutHash"]
    {
        return Err(Error::Unknown(format!("layout {id}")));
    }
    workflow::verify_saved(client, id, hub, &preview).await?;
    result["executed"] = json!(true);
    result["undo"] = json!(backup);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moves_only_congested_cards_without_altering_logic() {
        let mut nodes = vec![];
        for (kind, id, x, y) in [
            ("nop", "memo", 30, -600),
            ("onLoad", "a", 10, 20),
            ("delay", "b", 15, 22),
            ("onLoad", "elsewhere", 5000, 2000),
        ] {
            let mut n = nodes::lookup(kind).unwrap().template(id);
            n["cfg"]["pos"] = json!({"x":x,"y":y});
            nodes.push(n);
        }
        nodes[1]["outputs"]["output"] = json!(["b.input"]);
        let before = layout::report(&nodes);
        assert_eq!(before.overlaps.len(), 1);
        let next = choose(&nodes, &before).unwrap().unwrap();
        assert!(next.report.overlaps.is_empty());
        assert_eq!(next.nodes[0], nodes[0]);
        assert_eq!(next.nodes[3], nodes[3]);
        assert_eq!(
            Revisions::of(&nodes).unwrap().hash,
            Revisions::of(&next.nodes).unwrap().hash
        );
        assert!(choose(&next.nodes, &next.report).unwrap().is_none());
    }
}
