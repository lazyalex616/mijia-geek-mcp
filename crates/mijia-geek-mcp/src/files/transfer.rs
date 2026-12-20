//! Transfer by the hardware capability and its value domain. User-visible
//! labels, device aliases and card positions never identify an endpoint.
use super::*;

#[path = "template.rs"]
mod template;
pub(super) use template::{copy, export};

const PORT: Error = Error::Invalid("no unique compatible capability on target device");
const DEVICE: Error = Error::Invalid("unresolved device or incomplete model");

async fn device(client: &dyn Tools, token: &str) -> Result<Value> {
    let mut reply = client
        .call(
            "mijia_get_device",
            json!({"dids":[token],"detail":"full","response_format":"json"}),
        )
        .await?;
    if reply["truncated"] == true || reply["devices"].as_array().is_none_or(|a| a.len() != 1) {
        return Err(DEVICE);
    }
    let d = reply["devices"][0].take();
    if !d["did"].is_string()
        || d["found"] != false && (!d["urn"].is_string() || !d["specError"].is_null())
    {
        return Err(DEVICE);
    }
    Ok(d)
}

fn address(props: &Value) -> Result<(&'static str, &'static str, String)> {
    let s = props["siid"].as_u64().ok_or(PORT)?;
    let mut addr = None;
    for (field, key, prefix) in [
        ("properties", "piid", ""),
        ("actions", "aiid", "a"),
        ("events", "eiid", "e"),
    ] {
        if let Some(i) = props[key].as_u64() {
            if addr.is_some() {
                return Err(PORT);
            }
            addr = Some((field, key, format!("{s}/{prefix}{i}")));
        }
    }
    addr.ok_or(PORT)
}

// A fingerprint includes enum semantics and the types and order of action
// arguments. Do not silently rescale temperatures or guess enum translations.
fn domain(port: &Value) -> Result<String> {
    if port.get("typeError").is_some() {
        return Err(PORT);
    }
    let mut signature = json!({});
    for key in ["serviceName", "name", "dtype", "unit", "range", "list"] {
        signature[key] = port[key].clone();
    }
    for key in ["arguments", "in"] {
        if let Some(args) = port[key].as_array() {
            let mut fields = vec![];
            for arg in args {
                fields.push(json!([arg["piid"], domain(arg)?]));
            }
            signature[key] = json!(fields);
        }
    }
    Ok(history::digest(signature.to_string().as_bytes()))
}

pub(super) async fn discover(client: &dyn Tools, from: &str) -> Result<Vec<String>> {
    let out = client
        .call(
            "mijia_find_device_usage",
            json!({"dids":[from],"response_format":"json"}),
        )
        .await?;
    let hit = &out["devices"][0];
    if out["truncated"] == true
        || out["unreadableGraphs"]
            .as_array()
            .is_none_or(|list| !list.is_empty())
        || out["devices"].as_array().is_none_or(|list| list.len() != 1)
        || hit["did"] != from
    {
        return Err(Error::Protocol(
            "incomplete device usage, supply reviewed rule IDs instead",
        ));
    }
    let mut ids = vec![];
    let mut nodes = 0;
    for g in hit["graphs"].as_array().ok_or(DEVICE)? {
        let id = g["graphId"].as_str().ok_or(DEVICE)?;
        check_id(id)?;
        ids.push(id.to_owned());
        nodes += g["nodes"].as_array().ok_or(DEVICE)?.len();
    }
    if nodes == 0 {
        return Err(Error::Invalid("no rules reference this device"));
    }
    if hit["nodeCount"] != nodes
        || out["scannedGraphs"]
            .as_u64()
            .is_none_or(|n| n < ids.len() as u64)
    {
        return Err(Error::Protocol("incomplete device usage"));
    }
    ids.sort();
    Ok(ids)
}

fn brightness(p: &Value) -> Option<[i64; 3]> {
    if p["name"] != "brightness"
        || p["serviceName"] != "light"
        || !p["list"].is_null()
        || p.get("typeError").is_some()
        || !matches!(p["unit"].as_str(), Some("percentage" | "percent" | "%"))
        || !matches!(
            p["dtype"].as_str(),
            Some("uint8" | "uint16" | "uint32" | "int8" | "int16" | "int32")
        )
    {
        return None;
    }
    let r = &p["range"];
    let (lo, hi, step) = (r["min"].as_i64()?, r["max"].as_i64()?, r["step"].as_i64()?);
    (lo >= 0 && hi > lo && hi <= 1_000_000 && step > 0 && (hi - lo) % step == 0)
        .then_some([lo, hi, step])
}

fn hint(port: &Value, card: &Value) -> Result<Value> {
    let mut h =
        json!({"service":port["serviceName"],"feature":port["name"],"domain":domain(port)?});
    if let Some(urn) = card["cfg"]["urn"].as_str() {
        h["model"] = json!(history::digest(urn.as_bytes()));
        if let Some(kind) = device_class(urn) {
            h["deviceClass"] = json!(kind);
        }
    }
    if port["piid"].is_number() {
        let required = match card["type"].as_str() {
            Some("deviceInput" | "deviceInputSetVar") => "notify",
            Some("deviceGet" | "deviceGetSetVar") => "read",
            Some("deviceOutput") => "write",
            _ => return Err(PORT),
        };
        h["access"] = json!(required);
    }
    if brightness(port).is_some()
        && !card["props"]["scope"].is_string()
        && !card["props"]["id"].is_string()
    {
        h["brightness"] = json!({"name":"brightness","serviceName":"light","unit":port["unit"],"dtype":port["dtype"],"range":port["range"]});
    }
    Ok(h)
}

fn device_class(urn: &str) -> Option<&str> {
    let mut parts = urn.split(':');
    if parts.next()? != "urn"
        || !matches!(parts.next()?, "miot-spec-v2" | "miot-spec-v3")
        || parts.next()? != "device"
    {
        return None;
    }
    parts.next().filter(|s| {
        !s.is_empty() && s.len() <= 80 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}
fn same_class(device: &Value, hint: &Value) -> bool {
    let Some(urn) = device["urn"].as_str().filter(|s| !s.is_empty()) else {
        return false;
    };
    if let Some(kind) = hint.get("deviceClass") {
        return device_class(urn).is_some_and(|s| kind == s);
    }
    // v0.9 templates did not keep the device class. Their URN digest
    // still permits an exact-model match.
    hint["model"] == history::digest(urn.as_bytes())
}
fn channels(device: &Value, p: &Value) -> usize {
    let Some((field, key, _)) = address(p).ok() else {
        return 0;
    };
    device[field]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| {
            x[key].is_number() && x["name"] == p["name"] && x["serviceName"] == p["serviceName"]
        })
        .count()
}
pub(crate) fn compatible_port(device: &Value, port: &Value, hint: &Value) -> bool {
    same_class(device, hint)
        && hint["multipleChannels"] != true
        && channels(device, port) == 1
        && compatible(port, hint)
}

fn compatible(port: &Value, hint: &Value) -> bool {
    if let Some(access) = hint.get("access")
        && port["access"]
            .as_array()
            .is_none_or(|list| !list.contains(access))
    {
        return false;
    }
    if port["name"] != hint["feature"] || port["serviceName"] != hint["service"] {
        return false;
    }
    domain(port).is_ok_and(|s| hint["domain"] == s)
        || brightness(port).is_some()
            && brightness(&hint["brightness"]).is_some()
            && domain(&hint["brightness"]).is_ok_and(|s| hint["domain"] == s)
}

// Device and channel identity are independent of the numeric property
// domain. A wall switch and an outlet can expose identical switch/on ports.
const CLASS: Error = Error::Invalid(
    "device class mismatch or missing class; re-export old templates to change models",
);
const CHANNEL: Error =
    Error::Invalid("ambiguous device channel; supply an explicit one-to-one channel map");
fn select<'a>(
    model: &'a Value,
    source: &Value,
    h: &Value,
    explicit: Option<&Value>,
) -> Result<&'a Value> {
    if !same_class(model, h) {
        return Err(CLASS);
    }
    let (field, key, _) = address(source)?;
    let selected = if let Some(target) = explicit {
        if address(target)?.1 != key || target.as_object().is_none_or(|o| o.len() != 2) {
            return Err(CHANNEL);
        }
        by_address(model, target)?
    } else {
        if h["multipleChannels"] == true {
            return Err(CHANNEL);
        }
        if h["model"] == history::digest(model["urn"].as_str().ok_or(DEVICE)?.as_bytes()) {
            by_address(model, source)?
        } else {
            by_domain(model, field, key, h)?
        }
    };
    if explicit.is_none() && channels(model, selected) != 1 {
        return Err(CHANNEL);
    }
    if !compatible(selected, h) {
        return Err(PORT);
    }
    Ok(selected)
}
#[derive(Default)]
struct ChannelMap {
    forward: HashMap<String, String>,
    reverse: HashMap<String, String>,
}
impl ChannelMap {
    fn bind(&mut self, source: String, target: String) -> Result<()> {
        if self.forward.get(&source).is_some_and(|old| old != &target)
            || self.reverse.get(&target).is_some_and(|old| old != &source)
        {
            return Err(CHANNEL);
        }
        self.forward.insert(source.clone(), target.clone());
        self.reverse.insert(target, source);
        Ok(())
    }
}

fn convert_literal(v: &Value, src: &Value, target: &Value) -> Result<Value> {
    let [lo, hi, _] = brightness(src).ok_or(PORT)?;
    let [min, max, step] = brightness(target).ok_or(PORT)?;
    let original = v.as_i64().ok_or(PORT)?;
    if !mijia_rules::validation::accepts_literal(src, v) {
        return Err(PORT);
    }
    // Round to the nearest target step. All factors above are bounded.
    let value = min + ((original - lo) * ((max - min) / step) + (hi - lo) / 2) / (hi - lo) * step;
    let out = json!(value);
    if !mijia_rules::validation::accepts_literal(target, &out) {
        return Err(PORT);
    }
    Ok(out)
}

fn scaled(props: &Value, hint: &Value, target: &Value) -> Result<Value> {
    let mut changes = json!({});
    if !compatible(target, hint) {
        return Err(PORT);
    }
    if domain(target)? == hint["domain"] {
        return Ok(changes);
    }
    if props.get("scope").is_some() || props.get("id").is_some() || !target["piid"].is_number() {
        return Err(Error::Invalid(
            "brightness variables need an explicit conversion rule",
        ));
    }
    for key in ["value", "v1", "v2"] {
        if let Some(v) = props.get(key) {
            changes[key] = convert_literal(v, &hint["brightness"], target)?;
        }
    }
    if changes.as_object().is_none_or(|o| o.is_empty())
        || changes["v1"].is_number()
            && changes["v2"].is_number()
            && props["v1"] != props["v2"]
            && changes["v1"] == changes["v2"]
    {
        return Err(Error::Invalid(
            "cannot map this brightness comparison without changing its meaning",
        ));
    }
    Ok(changes)
}

pub(super) fn export_candidates(dir: &Path, graphs: Vec<(Value, &Value)>) -> Result<Vec<PathBuf>> {
    let mut files = vec![];
    for (graph, preview) in graphs {
        let id = graph["id"].as_str().ok_or(PORT)?;
        check_id(id)?;
        let rev = mijia_rules::revision::Revisions::of(graph["nodes"].as_array().ok_or(PORT)?)?;
        if preview["graphId"] != id
            || preview["hash"] != rev.hash.as_str()
            || preview["layoutHash"] != rev.layout_hash.as_str()
        {
            return Err(Error::Conflict("candidate differs from the hub preview"));
        }
        files.push((dir.join(format!("candidate-{id}.json")), graph));
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(false)
        .create(dir)
        .map_err(|_| Error::Storage("choose a new private export directory"))?;
    history::persist(&dir.join(".gitignore"), b"*\n", false)?;
    for (path, value) in &files {
        history::persist(path, value.to_string().as_bytes(), false)?;
    }
    Ok(files.into_iter().map(|(path, _)| path).collect())
}

fn candidate(image: &Value, args: &Value) -> Result<Value> {
    let mut graph = image["graph"].clone();
    let before = graph["nodes"].as_array().ok_or(PORT)?;
    let mut nodes =
        mijia_rules::diff::patch(before, vec![], args["merge"].as_array().ok_or(PORT)?, &[])?;
    mijia_rules::diff::note(
        &mut nodes,
        args["noteId"].as_str(),
        args["note"].as_array().ok_or(PORT)?,
    )?;
    mijia_rules::diff::carry(before, &mut nodes)?;
    graph["nodes"] = json!(mijia_rules::layout::arrange(&nodes, &Default::default())?.nodes);
    Ok(graph)
}

fn by_address<'a>(device: &'a Value, props: &Value) -> Result<&'a Value> {
    let (field, key, _) = address(props)?;
    let mut it = device[field]
        .as_array()
        .ok_or(DEVICE)?
        .iter()
        .filter(|p| p["siid"] == props["siid"] && p[key] == props[key]);
    let p = it.next().ok_or(PORT)?;
    if it.next().is_some() {
        return Err(PORT);
    }
    Ok(p)
}

fn by_domain<'a>(
    device: &'a Value,
    field: &str,
    key: &str,
    signature: &Value,
) -> Result<&'a Value> {
    let mut it = device[field].as_array().ok_or(DEVICE)?.iter().filter(|p| {
        p[key].is_number()
            && p["name"].is_string()
            && p["serviceName"].is_string()
            && compatible(p, signature)
    });
    let p = it.next().ok_or(PORT)?;
    if it.next().is_some() {
        return Err(PORT);
    }
    Ok(p)
}

pub(super) struct Migration<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub ids: &'a [String],
    pub automatic: bool,
    pub map: &'a Value,
    pub dir: &'a Path,
    pub export: Option<&'a Path>,
}

impl Migration<'_> {
    fn changes(
        &self,
        current: &Value,
        old: &Value,
        new: &Value,
        used: &mut HashSet<String>,
        assignments: &mut ChannelMap,
        conversions: &mut Vec<Value>,
    ) -> Result<Vec<Value>> {
        let mut edits = vec![];
        for card in current["graph"]["nodes"].as_array().ok_or(PORT)? {
            let props = &card["props"];
            if props["did"] != self.from {
                continue;
            }
            if !matches!(
                card["type"].as_str(),
                Some(
                    "deviceInput"
                        | "deviceOutput"
                        | "deviceGet"
                        | "deviceInputSetVar"
                        | "deviceGetSetVar"
                )
            ) {
                return Err(PORT);
            }
            let (_, key, source) = address(props)?;
            let previous = if old["found"] == false {
                if card["cfg"]["urn"] != new["urn"] {
                    return Err(Error::Invalid(
                        "missing original model, require a replacement with the same URN",
                    ));
                }
                by_address(new, props)?
            } else {
                if old["urn"] != card["cfg"]["urn"] {
                    return Err(DEVICE);
                }
                by_address(old, props)?
            };
            let mut sig = hint(previous, card)?;
            sig["multipleChannels"] =
                json!(channels(if old["found"] == false { new } else { old }, previous) > 1);
            let mapping = self.map.get(&source);
            if mapping.is_some() {
                used.insert(source.clone());
            }
            let next = select(new, props, &sig, mapping)?;
            assignments.bind(source, address(next)?.2)?;
            if !compatible(next, &sig)
                || (card["cfg"]["urn"] != new["urn"]
                    || props["siid"] != next["siid"]
                    || props[key] != next[key])
                    && (!next["name"].is_string() || !next["serviceName"].is_string())
            {
                return Err(PORT);
            }
            let mut changed = scaled(props, &sig, next)?;
            if changed.as_object().is_some_and(|m| !m.is_empty()) {
                let mut old_values = json!({});
                for k in changed.as_object().ok_or(PORT)?.keys() {
                    old_values[k] = props[k].clone();
                }
                conversions.push(json!({"rule":current["graph"]["id"],"card":card["id"],"from":previous["range"],"to":next["range"],"before":old_values,"after":changed,"warning":"亮度按原量程比例折算，已对齐新设备步长，请核对。"}));
            }
            changed["did"] = new["did"].clone();
            changed["siid"] = next["siid"].clone();
            changed[key] = next[key].clone();
            edits.push(json!({"id":card["id"],"cfg":{"urn":new["urn"]},"props":changed}));
        }
        if edits.is_empty() {
            return Err(Error::Invalid("rule does not reference the source device"));
        }
        Ok(edits)
    }

    pub(super) async fn run(
        &self,
        client: &dyn Tools,
        hub: &str,
        expected: Option<&str>,
    ) -> Result<Value> {
        if self.ids.is_empty() || self.ids.iter().collect::<HashSet<_>>().len() != self.ids.len() {
            return Err(Error::Invalid("expected unique rule IDs"));
        }
        let old = device(client, self.from).await?;
        let new = device(client, self.to).await?;
        if old["did"] != self.from || new["found"] == false || new["did"] == self.from {
            return Err(DEVICE);
        }
        let mut ids = vec![];
        let mut skipped = vec![];
        let mut used = HashSet::new();
        let mut assignments = ChannelMap::default();
        let mut conversions = vec![];
        let (mut images, mut requests, mut previews) = (vec![], vec![], vec![]);
        for id in self.ids {
            let image = history::fetch(client, id, hub).await?;
            let name = image["graph"]["cfg"]["userData"]["name"]
                .as_str()
                .ok_or(DEVICE)?
                .trim();
            if self.automatic
                && (name.to_ascii_uppercase().ends_with("BAK") || name.ends_with("备份"))
            {
                skipped.push(id);
                continue;
            }
            ids.push(id.clone());
            let edits = self.changes(
                &image,
                &old,
                &new,
                &mut used,
                &mut assignments,
                &mut conversions,
            )?;
            let mut args = json!({"id":id,"baseHash":image["hash"],"baseLayoutHash":image["layoutHash"],"merge":edits,
                "note":[{"changelog":"迁移设备绑定，保留原有连线和条件。"}],"dryRun":true});
            let cards = image["graph"]["nodes"].as_array().ok_or(PORT)?;
            // A native rich-text note can carry styles outside the compact
            // editor's Markdown subset. Preserve it verbatim in that case.
            if cards
                .iter()
                .find(|n| n["type"] == "nop")
                .is_none_or(|n| mijia_rules::notes::markdown(&n["cfg"]["contents"]).is_none())
            {
                let note = (1..=cards.len() + 1)
                    .map(|i| format!("migrationLog{i}"))
                    .find(|id| cards.iter().all(|n| n["id"] != *id))
                    .ok_or(PORT)?;
                args["noteId"] = json!(note);
            }
            let preview = client.call("mijia_patch_graph", args.clone()).await?;
            workflow::preview_receipt(&preview, Some(id))?;
            images.push(image);
            requests.push(args);
            previews.push(preview);
        }
        if ids.is_empty() {
            if expected.is_some() {
                return Err(Error::Conflict("no active migration targets remain"));
            }
            return Ok(json!({"executed":false,"previews":[],"skippedBackups":skipped}));
        }
        if self.map.as_object().is_none_or(|m| m.len() != used.len()) {
            return Err(Error::Invalid("unused port mapping"));
        }
        let plan = workflow::approval(
            hub,
            "migrate",
            &json!([self.from, requests, conversions]),
            expected,
        )?;
        let mut result = json!({"plan":plan,"from":self.from,"to":new["did"],"requests":requests,"previews":previews,"executed":false});
        result["brightnessConversions"] = json!(conversions);
        result["skippedBackups"] = json!(skipped);
        if expected.is_none() {
            if let Some(dir) = self.export {
                let candidates = images
                    .iter()
                    .zip(&requests)
                    .zip(&previews)
                    .map(|((image, args), preview)| Ok((candidate(image, args)?, preview)))
                    .collect::<Result<Vec<_>>>()?;
                result["exported"] = json!(export_candidates(dir, candidates)?);
            }
            return Ok(result);
        }
        fs::create_dir_all(self.dir)
            .map_err(|_| Error::Storage("cannot create rules directory"))?;
        let paths = images
            .iter()
            .map(|v| {
                history::archive(
                    self.dir,
                    v,
                    "rules migrate",
                    &format!("Replace {} with {}", self.from, new["did"]),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let batch =
            batch::Batch::create(hub, "migrate", &paths, &previews.iter().collect::<Vec<_>>())?;
        result["batch"] = json!(batch.path);
        eprintln!("Private batch {}", batch.path.display());
        for (index, (id, mut args)) in ids.iter().zip(requests).enumerate() {
            let apply = async {
                workflow::recheck(client, hub).await?;
                args["dryRun"] = json!(false);
                batch.dispatched(index)?;
                let saved = client.call("mijia_patch_graph", args).await?;
                if saved["truncated"] == true
                    || saved["dryRun"] == true
                    || saved["graphId"] != *id
                    || saved["hash"] != previews[index]["hash"]
                    || saved["layoutHash"] != previews[index]["layoutHash"]
                {
                    return Err(Error::Unknown(format!("migration {id}")));
                }
                workflow::verify_saved(client, id, hub, &saved).await?;
                batch.confirmed(index).map_err(|_| {
                    Error::Partial(format!("migration {id} read back but not recorded"))
                })?;
                Ok(())
            };
            apply
                .await
                .map_err(|e| workflow::batch_error(&batch.path, &ids, index, e))?;
        }
        result["undo"] = json!(paths);
        result["executed"] = json!(true);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_rescales_compatible_literal_light_levels() {
        let source = json!({"serviceName":"light","name":"brightness","dtype":"uint8","unit":"percentage","range":{"min":1,"max":101,"step":1}});
        let target = json!({"serviceName":"light","name":"brightness","dtype":"uint8","unit":"%","piid":2,"range":{"min":0,"max":250,"step":5}});
        let mut source = source;
        source["piid"] = json!(2);
        let mut target = target;
        target["access"] = json!(["write"]);
        let spec = hint(&source, &json!({"type":"deviceOutput"})).unwrap();
        let read = hint(&source, &json!({"type":"deviceGet"})).unwrap();
        assert!(!compatible(&target, &read));
        let dynamic = hint(
            &source,
            &json!({"type":"deviceOutput","props":{"scope":"rule","id":"x"}}),
        )
        .unwrap();
        assert!(!compatible(&target, &dynamic));
        assert_eq!(
            scaled(&json!({"value":51}), &spec, &target).unwrap(),
            json!({"value":125})
        );
        assert_eq!(
            scaled(&json!({"v1":1,"v2":101}), &spec, &target).unwrap(),
            json!({"v1":0,"v2":250})
        );
        for invalid in [
            json!({"value":0}),
            json!({"value":102}),
            json!({"scope":"global","id":"x"}),
            json!({"v1":[5,9]}),
        ] {
            assert!(scaled(&invalid, &spec, &target).is_err());
        }
        for (k, v) in [
            ("unit", json!("lux")),
            ("name", json!("temperature")),
            ("range", Value::Null),
            ("dtype", json!("bool")),
        ] {
            let mut other = target.clone();
            other[k] = v;
            assert!(!compatible(&other, &spec));
        }
    }
}
#[cfg(test)]
mod channel_tests {
    use super::*;
    fn model(kind: &str, channels: u32) -> Value {
        let ports=(2..channels+2).map(|n|json!({"serviceName":"switch","name":"on","siid":n,"piid":1,"dtype":"bool","access":["read","write"]})).collect::<Vec<_>>();
        json!({"urn":format!("urn:miot-spec-v2:device:{kind}:fixture"),"properties":ports})
    }
    #[test]
    fn never_confuse_a_wall_switch_with_an_outlet() {
        let source = model("switch", 1);
        let socket = model("outlet", 1);
        let p = &source["properties"][0];
        let card = json!({"type":"deviceOutput","cfg":{"urn":source["urn"]}});
        let h = hint(p, &card).unwrap();
        assert!(compatible(&socket["properties"][0], &h));
        assert!(compatible_port(&source, p, &h));
        assert!(!compatible_port(&socket, &socket["properties"][0], &h));
        assert!(select(&socket, p, &h, Some(&json!({"siid":2,"piid":1}))).is_err());
        let mut old = h.clone();
        old.as_object_mut().unwrap().shift_remove("deviceClass");
        assert!(select(&socket, p, &old, None).is_err());
        assert!(select(&source, p, &old, None).is_ok());
    }
    #[test]
    fn repeated_channels_require_an_explicit_bijection() {
        let multi = model("switch", 3);
        let p = &multi["properties"][0];
        let mut h = hint(
            p,
            &json!({"type":"deviceOutput","cfg":{"urn":multi["urn"]}}),
        )
        .unwrap();
        assert!(select(&multi, p, &h, None).is_err());
        assert!(!compatible_port(&multi, p, &h));
        h["multipleChannels"] = json!(true);
        assert!(select(&model("switch", 1), p, &h, None).is_err());
        let target = select(&multi, p, &h, Some(&json!({"siid":3,"piid":1}))).unwrap();
        assert_eq!(target["siid"], 3);
        let mut assignments = ChannelMap::default();
        assignments.bind("a".into(), "c".into()).unwrap();
        assignments.bind("a".into(), "c".into()).unwrap();
        assert!(assignments.bind("a".into(), "d".into()).is_err());
        assert!(assignments.bind("b".into(), "c".into()).is_err());
    }
}
