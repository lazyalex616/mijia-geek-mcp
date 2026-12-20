//! A template is rebuilt from supported native fields. No raw graph,
//! location, variable name, note, device ID or free text is serialized.
use super::*;
use mijia_rules::{
    nodes::{self, WireIndex},
    notes, validation,
};

const INVALID: Error = Error::Invalid("unsupported or incomplete room template");
const BINDING: Error = Error::Invalid("template binding is missing, unused or has the wrong type");
const FORMAT: &str = "mijia-room-v1";

fn string(v: &Value) -> Result<&str> {
    v.as_str().filter(|s| !s.is_empty()).ok_or(INVALID)
}

fn row<'a>(v: &'a Value, key: &str) -> Result<&'a [Value]> {
    Ok(v[key].as_array().ok_or(INVALID)?)
}

fn slot(s: &str, c: char) -> Result<&str> {
    if !s.starts_with(c) || s.len() < 2 || !s[1..].bytes().all(|b| b.is_ascii_digit()) {
        return Err(INVALID);
    }
    Ok(s)
}

struct Slots {
    devices: HashMap<String, String>,
    vars: HashMap<(String, String), String>,
    values: Value,
}

impl Slots {
    fn redact(&mut self, key: &str, v: &Value) -> Result<Value> {
        match v {
            Value::Array(items) => Ok(Value::Array(
                items
                    .iter()
                    .map(|v| self.redact(key, v))
                    .collect::<Result<_>>()?,
            )),
            Value::Object(fields) => {
                let mut out = json!({});
                if fields.contains_key("scope") || fields.contains_key("id") {
                    let var = (
                        string(&v["scope"])?.to_owned(),
                        string(&v["id"])?.to_owned(),
                    );
                    let next = self.vars.len() + 1;
                    out["id"] = json!(self.vars.entry(var).or_insert_with(|| format!("V{next}")));
                    out["scope"] = json!("rule");
                }
                for (k, v) in fields {
                    match k.as_str() {
                        "id" | "scope" => continue,
                        "did" if key == "props" => {
                            let next = self.devices.len() + 1;
                            out[k] = json!(
                                self.devices
                                    .entry(string(v)?.to_owned())
                                    .or_insert_with(|| format!("D{next}"))
                            );
                        }
                        "type" | "dtype" | "varType" | "operator" | "value" | "v1" | "v2"
                        | "elements" | "ins" | "arguments" | "siid" | "piid" | "eiid" | "aiid"
                        | "min" | "max" | "step" | "preload" | "timeout" | "interval" | "n"
                        | "start" | "end" | "hour" | "minute" | "second" | "filter" | "day"
                        | "inHoliday" | "isSunset" | "offset" | "latitude" | "longitude"
                        | "unit" | "happenType" | "tempOffset" => out[k] = self.redact(k, v)?,
                        _ => return Err(INVALID),
                    }
                }
                Ok(out)
            }
            Value::String(s)
                if matches!(
                    (key, s.as_str()),
                    (
                        "operator",
                        "=" | "!=" | "<" | "<=" | ">" | ">=" | "include" | "exclude" | "between"
                    ) | ("type", "var" | "const" | "sunset" | "periodicAlarm")
                        | (
                            "dtype" | "varType",
                            "boolean" | "bool" | "int" | "number" | "float" | "string"
                        )
                        | ("unit", "ms" | "s" | "min" | "h" | "m" | "d")
                        | ("happenType", "before" | "after" | "now")
                ) =>
            {
                Ok(v.clone())
            }
            _ if v.is_string() || matches!(key, "latitude" | "longitude") => {
                let id = format!("T{}", self.values.as_object().ok_or(INVALID)?.len() + 1);
                self.values[&id] =
                    json!({"field":key,"type":if v.is_string(){"string"}else{"number"}});
                Ok(json!({"slot":id}))
            }
            _ => Ok(v.clone()),
        }
    }
}

fn card(kind: &str, id: &str) -> Result<Value> {
    if kind == "modeSwitch" {
        return Err(INVALID);
    }
    Ok(nodes::lookup(kind).ok_or(INVALID)?.template(id))
}

fn skeleton(source: &[Value], slots: &mut Slots) -> Result<Vec<Value>> {
    let wires = WireIndex::new(source);
    let mut ids = HashMap::new();
    for (i, n) in source.iter().enumerate() {
        if ids
            .insert(string(&n["id"])?, format!("n{}", i + 1))
            .is_some()
        {
            return Err(INVALID);
        }
    }
    let mut clean = vec![];
    for n in source {
        let kind = string(&n["type"])?;
        let mut node = card(kind, &ids[string(&n["id"])?])?;
        node["props"] = slots.redact("props", &n["props"])?;
        if !node["props"].is_object()
            || kind.starts_with("device") != node["props"]["did"].is_string()
        {
            return Err(INVALID);
        }
        for key in ["unit", "value", "happenType", "tempOffset"] {
            if let Some(v) = n["cfg"].get(key) {
                node["cfg"][key] = slots.redact(key, v)?;
            }
        }
        if matches!(
            nodes::lookup(kind).ok_or(INVALID)?.inputs,
            nodes::Inputs::Numbered
        ) {
            node["inputs"] = json!({});
            for key in n["inputs"].as_object().ok_or(INVALID)?.keys() {
                key.strip_prefix("input")
                    .and_then(|s| s.parse::<u32>().ok())
                    .ok_or(INVALID)?;
                node["inputs"][key] = Value::Null;
            }
        }
        if n["inputs"] != node["inputs"] {
            return Err(INVALID);
        }
        for (out, targets) in n["outputs"].as_object().ok_or(INVALID)? {
            let dest = node["outputs"]
                .get_mut(out)
                .and_then(Value::as_array_mut)
                .ok_or(INVALID)?;
            for target in targets.as_array().ok_or(INVALID)? {
                let wire = string(target)?;
                let old = wires.destination(wire).ok_or(INVALID)?;
                let new = ids.get(old).ok_or(INVALID)?;
                let suffix = &wire[old.len()..];
                if !suffix.is_empty() {
                    let port = suffix.strip_prefix('.').ok_or(INVALID)?;
                    let receiver = source.iter().find(|n| n["id"] == old).ok_or(INVALID)?;
                    if receiver["inputs"].get(port).is_none() {
                        return Err(INVALID);
                    }
                }
                dest.push(json!(format!("{new}{suffix}")));
            }
        }
        clean.push(node);
    }
    Ok(clean)
}

pub(in crate::files) async fn export(
    client: &dyn Tools,
    hub: &str,
    id: &str,
    path: &Path,
) -> Result<Value> {
    let snapshot = history::fetch(client, id, hub).await?;
    let source = row(&snapshot["graph"], "nodes")?;
    let mut slots = Slots {
        devices: HashMap::new(),
        vars: HashMap::new(),
        values: json!({}),
    };
    let nodes = skeleton(source, &mut slots)?;
    let mut caps = json!({});
    let mut devices = json!({});
    for (did, slot) in &slots.devices {
        let model = device(client, did).await?;
        if model["found"] == false || model["did"] != *did {
            return Err(DEVICE);
        }
        devices[slot] = Value::Null;
        for (i, n) in source
            .iter()
            .enumerate()
            .filter(|(_, n)| n["props"]["did"] == *did)
        {
            if n["cfg"]["urn"] != model["urn"] {
                return Err(DEVICE);
            }
            let p = by_address(&model, &n["props"])?;
            let node = string(&nodes[i]["id"])?;
            caps[node] = hint(p, n)?;
            caps[node]["device"] = json!(slot);
            caps[node]["multipleChannels"] = json!(channels(&model, p) > 1);
            caps[node]["model"] = json!(history::digest(string(&model["urn"])?.as_bytes()));
        }
    }
    let mut variables = json!({});
    let mut scopes = HashMap::new();
    for ((scope, id), slot) in &slots.vars {
        if !scopes.contains_key(scope) {
            let list = client
                .call(
                    "mijia_get_variables",
                    json!({"scope":scope,"response_format":"json"}),
                )
                .await?;
            if list["truncated"] == true
                || list["scope"] != *scope
                || list["count"] != row(&list, "variables")?.len()
            {
                return Err(INVALID);
            }
            scopes.insert(scope.clone(), list);
        }
        let var = row(&scopes[scope], "variables")?
            .iter()
            .find(|v| v["id"] == *id && v["scope"] == *scope)
            .ok_or(INVALID)?;
        if !matches!(var["type"].as_str(), Some("number" | "string")) {
            return Err(INVALID);
        }
        variables[slot] = var["type"].clone();
    }
    let data = json!({"format":FORMAT,"nodes":nodes,"capabilities":caps,"variables":variables,"values":slots.values});
    workflow::recheck(client, hub).await?;
    history::persist(
        path,
        serde_json::to_string_pretty(&data)
            .map_err(|_| INVALID)?
            .as_bytes(),
        false,
    )?;
    Ok(
        json!({"file":path,"devices":devices,"capabilities":caps,"variables":variables,"values":slots.values}),
    )
}

fn matches_type(v: &Value, kind: &Value) -> bool {
    kind == "number" && v.as_f64().is_some_and(f64::is_finite) || kind == "string" && v.is_string()
}

fn bound(t: &Value, b: &Value, group: &str) -> Result<Vec<String>> {
    let required = t[group].as_object().ok_or(INVALID)?;
    if b.get(group).is_some_and(|v| !v.is_object())
        || b[group].as_object().map_or(0, |o| o.len()) != required.len()
    {
        return Err(BINDING);
    }
    for (id, kind) in required {
        let k = if group == "values" {
            &kind["type"]
        } else {
            kind
        };
        if !matches_type(&b[group][id], k) {
            return Err(BINDING);
        }
    }
    Ok(required.keys().cloned().collect())
}

fn fill(v: &mut Value, b: &Value, depth: usize) -> Result<()> {
    match v {
        Value::Array(items) => {
            for v in items {
                fill(v, b, depth + 1)?;
            }
        }
        Value::Object(fields) => {
            if let Some(id) = fields.get("slot") {
                let name = slot(string(id)?, 'T')?;
                if fields.len() != 1 || b["values"].get(name).is_none() {
                    return Err(BINDING);
                }
                *v = b["values"][name].clone();
                return Ok(());
            }
            if fields.contains_key("scope") || fields.contains_key("id") {
                if fields.get("scope").is_none_or(|s| s != "rule") {
                    return Err(BINDING);
                }
                let id = slot(string(fields.get("id").ok_or(INVALID)?)?, 'V')?;
                if b["variables"].get(id).is_none() {
                    return Err(BINDING);
                }
            }
            if fields.contains_key("did") && depth != 0 {
                return Err(INVALID);
            }
            for child in fields.values_mut() {
                fill(child, b, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

async fn materialize(
    client: &dyn Tools,
    t: &Value,
    b: &Value,
    name: &str,
    conversions: &mut Vec<Value>,
) -> Result<Value> {
    if t["format"] != FORMAT || name.trim().is_empty() || !t["capabilities"].is_object() {
        return Err(INVALID);
    }
    if b.as_object().is_none_or(|o| {
        o.keys().any(|k| {
            !matches!(
                k.as_str(),
                "devices" | "variables" | "values" | "note" | "channels"
            )
        })
    }) {
        return Err(BINDING);
    }
    bound(t, b, "values")?;
    let mut variables = vec![];
    for id in bound(t, b, "variables")? {
        slot(&id, 'V')?;
        variables.push(json!({"id":id,"type":t["variables"][&id],"value":b["variables"][&id]}));
    }
    let mut nodes = vec![];
    let mut devices = HashMap::new();
    let mut caps = 0;
    let mut assigned = ChannelMap::default();
    let mut mapped = 0;
    if b.get("channels").is_some_and(|m| !m.is_object()) {
        return Err(BINDING);
    }
    let mut note = false;
    let text = match b.get("note") {
        Some(s) => string(s)?,
        None => "由房间模板创建，启用前请核对设备、条件和动作。",
    };
    for original in row(t, "nodes")? {
        let id = slot(string(&original["id"])?, 'n')?;
        let kind = string(&original["type"])?;
        let mut node = card(kind, id)?;
        for k in ["props", "inputs", "outputs"] {
            if !original[k].is_object() {
                return Err(INVALID);
            }
            node[k] = original[k].clone();
        }
        for key in ["unit", "value", "happenType", "tempOffset"] {
            if let Some(v) = original["cfg"].get(key) {
                node["cfg"][key] = v.clone();
                fill(&mut node["cfg"][key], b, 1)?;
            }
        }
        fill(&mut node["props"], b, 0)?;
        if kind == "nop" {
            node["cfg"]["contents"] =
                notes::from_markdown(if note { "模板备注" } else { text })
                    .map_err(Error::Invalid)?;
            note = true;
        }
        if kind.starts_with("device") {
            caps += 1;
            let p = &mut node["props"];
            let s = slot(string(&p["did"])?, 'D')?.to_owned();
            let hint = &t["capabilities"][id];
            if hint["device"] != s {
                return Err(INVALID);
            }
            if !devices.contains_key(&s) {
                let token = string(&b["devices"][&s]).map_err(|_| BINDING)?;
                let d = device(client, token).await?;
                if d["found"] == false {
                    return Err(DEVICE);
                }
                devices.insert(s.clone(), d);
            }
            let d = &devices[&s];
            let (_, key, src) = address(p)?;
            string(&hint["domain"])?;
            let explicit = b["channels"].get(id);
            if explicit.is_some() {
                mapped += 1
            }
            let target = select(d, p, hint, explicit)?;
            assigned.bind(
                format!("{s}/{src}"),
                format!("{}/{}", string(&d["did"])?, address(target)?.2),
            )?;
            let changed = scaled(p, hint, target)?;
            if changed.as_object().is_some_and(|m| !m.is_empty()) {
                let mut old_values = json!({});
                for (k, v) in changed.as_object().ok_or(PORT)? {
                    old_values[k] = p[k].clone();
                    p[k] = v.clone();
                }
                conversions.push(json!({"card":id,"from":hint["brightness"]["range"],"to":target["range"],"before":old_values,"after":changed,"warning":"亮度按原量程比例折算，已对齐新设备步长，请核对。"}));
            }
            p["did"] = d["did"].clone();
            p["siid"] = target["siid"].clone();
            p[key] = target[key].clone();
            node["cfg"]["urn"] = d["urn"].clone();
        } else if node["props"].get("did").is_some() {
            return Err(INVALID);
        }
        nodes.push(node);
    }
    if nodes.is_empty()
        || b["channels"].as_object().map_or(0, |v| v.len()) != mapped
        || t["capabilities"].as_object().ok_or(INVALID)?.len() != caps
        || b.get("devices").is_some_and(|v| !v.is_object())
        || devices.len() != b["devices"].as_object().map_or(0, |m| m.len())
    {
        return Err(BINDING);
    }
    if !note {
        let mut n = card("nop", "memo")?;
        n["cfg"]["contents"] = notes::from_markdown(text).map_err(Error::Invalid)?;
        nodes.push(n);
    }
    let refs = validation::references(&nodes);
    if variables
        .iter()
        .any(|v| !refs.iter().any(|r| r.id == v["id"]))
    {
        return Err(BINDING);
    }
    Ok(json!({"name":name,"enable":false,"nodes":nodes,"variables":variables,"dryRun":true}))
}

fn localize(v: &mut Value, scope: &str) {
    match v {
        Value::Object(map) => {
            for (k, v) in map {
                if k == "scope" && *v == "rule" {
                    *v = json!(scope);
                } else {
                    localize(v, scope);
                }
            }
        }
        Value::Array(items) => {
            for v in items {
                localize(v, scope);
            }
        }
        _ => {}
    }
}

pub(in crate::files) async fn copy(
    client: &dyn Tools,
    hub: &str,
    template: Value,
    bindings: Value,
    name: &str,
    expected: Option<&str>,
    export: Option<&Path>,
) -> Result<Value> {
    let mut conversions = vec![];
    let mut args = materialize(client, &template, &bindings, name, &mut conversions).await?;
    let plan = workflow::approval(hub, "copy", &json!([args, conversions]), expected)?;
    let preview = client.call("mijia_create_graph", args.clone()).await?;
    workflow::preview_receipt(&preview, None)?;
    if preview["name"] != name
        || preview["enable"] != false
        || preview["nodeCount"] != row(&args, "nodes")?.len()
    {
        return Err(INVALID);
    }
    let mut result = json!({"plan":plan,"preview":preview,"executed":false,"enable":false});
    result["brightnessConversions"] = json!(conversions);
    if expected.is_none() {
        if let Some(dir) = export {
            let id = string(&preview["graphId"])?;
            let mut nodes = row(&args, "nodes")?.to_vec();
            for node in &mut nodes {
                localize(&mut node["props"], &format!("R{id}"));
            }
            let graph = json!({"id":id,"cfg":{"id":id,"userData":{"name":name},"enable":false,"uiType":"graph"},"nodes":mijia_rules::layout::arrange(&nodes,&Default::default())?.nodes});
            result["exported"] = json!(export_candidates(dir, vec![(graph, &preview)])?);
        }
        return Ok(result);
    }
    workflow::recheck(client, hub).await?;
    args["dryRun"] = json!(false);
    let receipt = client.call("mijia_create_graph", args.clone()).await?;
    let unknown = || Error::Unknown("created rule, verify before retrying".into());
    let id = receipt["graphId"]
        .as_str()
        .filter(|id| {
            id.parse::<mijia_rules::GraphId>()
                .is_ok_and(|id| id.is_reservation())
        })
        .ok_or_else(unknown)?;
    if receipt["truncated"] == true || receipt["dryRun"] == true {
        return Err(unknown());
    }
    let saved = history::fetch(client, id, hub)
        .await
        .map_err(|_| unknown())?;
    let graph = &saved["graph"];
    let nodes = row(graph, "nodes").map_err(|_| unknown())?;
    let wanted = args["nodes"].as_array_mut().ok_or_else(unknown)?;
    if graph["cfg"]["enable"] != false
        || graph["cfg"]["userData"]["name"] != name
        || nodes.len() != wanted.len()
    {
        return Err(unknown());
    }
    for (before, after) in wanted.iter_mut().zip(nodes) {
        localize(&mut before["props"], &format!("R{id}"));
        if ["id", "type", "props", "inputs", "outputs"]
            .iter()
            .any(|k| !mijia_rules::same_value(&before[*k], &after[*k]))
            || before["cfg"]["urn"] != after["cfg"]["urn"]
            || before["cfg"]["contents"] != after["cfg"]["contents"]
        {
            return Err(unknown());
        }
    }
    result["graphId"] = json!(id);
    result["hash"] = saved["hash"].clone();
    result["layoutHash"] = saved["layoutHash"].clone();
    result["executed"] = json!(true);
    Ok(result)
}
