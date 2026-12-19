use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use futures_util::{StreamExt, stream};
use mijia_rules::GraphId;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, OnceCell};

use crate::{
    Error, Result,
    ports::{Clock, HubReader, Lease, Models, ReadMethod},
};

pub const READ_TIMEOUT: Duration = Duration::from_secs(10);
const DEVICE_TTL: u64 = 30_000;
const GRAPH_TTL: u64 = 300_000;
const SCAN_LIMIT: usize = 12;
const MODEL_LIMIT: usize = 512;
type ModelSlot = Arc<OnceCell<Arc<Value>>>;

#[derive(Default)]
struct Devices {
    loaded: Option<(u64, Arc<Map<String, Value>>)>,
    forced: Option<u64>,
}

struct CachedGraph {
    version: u64,
    read_at: u64,
    nodes: Arc<Vec<Value>>,
}

#[derive(Default)]
struct GraphCache {
    revision: u64,
    entries: HashMap<String, CachedGraph>,
}

pub struct ScannedGraph {
    pub summary: Value,
    pub nodes: Option<Arc<Vec<Value>>>,
}

/// Each instance holds exactly one connection lease. A new generation gets
/// fresh caches. Old RPCs can only fill their own generation's cache.
pub struct Inventory {
    connection: Lease,
    clock: Arc<dyn Clock>,
    definitions: Arc<dyn Models>,
    devices: Mutex<Devices>,
    models: Mutex<HashMap<String, ModelSlot>>,
    graphs: Mutex<GraphCache>,
}

pub async fn graph_list(reader: &dyn HubReader) -> Result<Vec<Value>> {
    let response = reader
        .read(ReadMethod::GetGraphList, json!({}), READ_TIMEOUT)
        .await?;
    let Value::Array(rows) = response else {
        return Err(Error::Protocol("missing graph list"));
    };
    let mut seen = HashSet::new();
    for item in &rows {
        let id = item["id"]
            .as_str()
            .ok_or(Error::Protocol("missing graph ID"))?
            .parse::<GraphId>()?;
        if !seen.insert(id) {
            return Err(Error::Protocol("duplicate graph ID"));
        }
    }
    Ok(rows)
}

fn usable_nodes(value: &Value, summary: &Value) -> bool {
    let mut seen = HashSet::new();
    let cfg = &value["cfg"];
    // 列表与详情来自两次读取，版本冲突的卡片不能作为删除变量的依据。
    if let (Some(listed), Some(detail)) = (
        summary["userData"].get("lastUpdateTime"),
        cfg["userData"].get("lastUpdateTime"),
    ) && !mijia_rules::same_value(listed, detail)
    {
        return false;
    }
    value
        .get("id")
        .is_none_or(|actual| *actual == summary["id"])
        && cfg.get("id").is_none_or(|actual| *actual == summary["id"])
        && value["nodes"].as_array().is_some_and(|nodes| {
            nodes.iter().all(|n| {
                n["id"]
                    .as_str()
                    .is_some_and(|key| !key.trim().is_empty() && seen.insert(key))
                    && n["type"].as_str().is_some_and(|t| !t.is_empty())
                    && n["props"].is_object()
            })
        })
}

impl Inventory {
    pub fn new(connection: Lease, clock: Arc<dyn Clock>, definitions: Arc<dyn Models>) -> Self {
        Self {
            connection,
            clock,
            definitions,
            devices: Mutex::default(),
            models: Mutex::default(),
            graphs: Mutex::default(),
        }
    }

    pub fn generation(&self) -> u64 {
        self.connection.generation
    }
    pub fn lease(&self) -> &Lease {
        &self.connection
    }

    pub async fn devices(&self, tokens: &[String]) -> Result<Arc<Map<String, Value>>> {
        let mut cache = self.devices.lock().await;
        let now = self.clock.millis();
        let fresh = |at| now.checked_sub(at).is_some_and(|age| age < DEVICE_TTL);
        if !cache.loaded.as_ref().is_some_and(|(at, _)| fresh(*at)) {
            cache.loaded = Some((now, self.fetch_devices().await?));
        }
        let current = cache.loaded.as_ref().expect("cache filled").1.clone();
        if tokens.is_empty() || cache.forced.is_some_and(fresh) {
            return Ok(current);
        }
        let names: HashSet<_> = current
            .values()
            .filter_map(|d| d["name"].as_str().map(str::trim))
            .collect();
        if tokens
            .iter()
            .all(|token| current.contains_key(token) || names.contains(token.trim()))
        {
            return Ok(current);
        }
        let updated = self.fetch_devices().await?;
        cache.forced = Some(now);
        cache.loaded = Some((now, updated.clone()));
        Ok(updated)
    }

    async fn fetch_devices(&self) -> Result<Arc<Map<String, Value>>> {
        let mut response = self
            .connection
            .hub
            .read(ReadMethod::GetDevList, json!({}), READ_TIMEOUT)
            .await?;
        let Value::Object(items) = response
            .get_mut("devList")
            .ok_or(Error::Protocol("device list"))?
            .take()
        else {
            return Err(Error::Protocol("device list"));
        };
        if items
            .iter()
            .any(|(id, device)| id.trim().is_empty() || !device.is_object())
        {
            return Err(Error::Protocol("invalid device"));
        }
        Ok(Arc::new(items))
    }

    pub async fn definition(&self, urn: &str) -> Result<Arc<Value>> {
        let slot = {
            let mut cache = self.models.lock().await;
            if cache.len() >= MODEL_LIMIT && !cache.contains_key(urn) {
                let victim = cache
                    .iter()
                    .find(|(_, slot)| slot.initialized() || Arc::strong_count(slot) == 1)
                    .map(|(key, _)| key.clone());
                let Some(victim) = victim else {
                    return Err(Error::Busy("model cache"));
                };
                cache.remove(&victim);
            }
            cache.entry(urn.to_owned()).or_default().clone()
        };
        // OnceCell coalesces requests and leaves failed lookups retryable.
        slot.get_or_try_init(|| async {
            let model = self.definitions.definition(urn.to_owned()).await?;
            Ok(Arc::new(Value::Object(normalize(&model)?)))
        })
        .await
        .cloned()
    }

    pub async fn detail(&self, ids: &[String]) -> Result<Vec<Value>> {
        let devices = self.devices(ids).await?;
        let urns: HashSet<String> = ids
            .iter()
            .filter_map(|id| devices.get(id)?.get("urn")?.as_str().map(str::to_owned))
            .collect();
        let specs: HashMap<_, _> = stream::iter(urns)
            .map(|urn| async move {
                let definition = self.definition(&urn).await;
                (urn, definition)
            })
            .buffer_unordered(SCAN_LIMIT)
            .collect()
            .await;
        Ok(ids
            .iter()
            .map(|id| {
                let Some(device) = devices.get(id) else {
                    return json!({"did":id,"found":false});
                };
                let mut result = json!({"did":id,"found":true});
                for key in ["name", "model", "modelName", "roomName", "online", "urn"] {
                    if let Some(field) = device.get(key) {
                        result[key] = field.clone();
                    }
                }
                match device["urn"].as_str().and_then(|urn| specs.get(urn)) {
                    Some(Ok(spec)) => result
                        .as_object_mut()
                        .unwrap()
                        .extend(spec.as_object().expect("normalized model").clone()),
                    _ => result["specError"] = json!("设备规格不可用"),
                }
                result
            })
            .collect())
    }

    pub async fn invalidate(&self, id: &GraphId) {
        let mut cache = self.graphs.lock().await;
        cache.revision = cache.revision.wrapping_add(1);
        cache.entries.remove(id.as_str());
    }

    async fn scan_item(
        &self,
        summary: &Value,
        fresh: bool,
        revision: u64,
    ) -> Result<Arc<Vec<Value>>> {
        let id = summary["id"].as_str().ok_or(Error::Protocol("graph ID"))?;
        let version = summary["userData"]["lastUpdateTime"].as_u64();
        let now = self.clock.millis();
        {
            let mut cache = self.graphs.lock().await;
            if cache.revision == revision {
                if !fresh
                    && let Some(hit) = cache.entries.get(id)
                    && Some(hit.version) == version
                    && now
                        .checked_sub(hit.read_at)
                        .is_some_and(|age| age < GRAPH_TTL)
                {
                    return Ok(hit.nodes.clone());
                }
                cache.entries.remove(id);
            }
        }
        let mut graph = self
            .connection
            .hub
            .read(ReadMethod::GetGraph, json!({"id":id}), READ_TIMEOUT)
            .await?;
        if !usable_nodes(&graph, summary) {
            return Err(Error::Protocol("incomplete graph"));
        }
        let Value::Array(nodes) = graph["nodes"].take() else {
            unreachable!()
        };
        let nodes = Arc::new(nodes);
        if let Some(version) = version {
            let mut cache = self.graphs.lock().await;
            if cache.revision == revision {
                cache.entries.insert(
                    id.to_owned(),
                    CachedGraph {
                        version,
                        read_at: now,
                        nodes: nodes.clone(),
                    },
                );
            }
        }
        Ok(nodes)
    }

    pub async fn scan(&self, fresh: bool) -> Result<Vec<ScannedGraph>> {
        self.scan_only(fresh, None).await
    }

    pub async fn scan_only(
        &self,
        fresh: bool,
        ids: Option<&[String]>,
    ) -> Result<Vec<ScannedGraph>> {
        let revision = self.graphs.lock().await.revision;
        let mut rows = graph_list(self.connection.hub.as_ref()).await?;
        let live: HashSet<_> = rows.iter().filter_map(|s| s["id"].as_str()).collect();
        {
            let mut cache = self.graphs.lock().await;
            if cache.revision == revision {
                cache.entries.retain(|id, _| live.contains(id.as_str()));
            }
        }
        if let Some(ids) = ids {
            let selected: HashSet<_> = ids.iter().map(String::as_str).collect();
            rows.retain(|row| {
                selected.contains(row["id"].as_str().expect("validated graph list ID"))
            });
        }
        Ok(stream::iter(rows)
            .map(|summary| async move {
                let nodes = self.scan_item(&summary, fresh, revision).await.ok();
                ScannedGraph { summary, nodes }
            })
            .buffered(SCAN_LIMIT)
            .collect()
            .await)
    }
}

fn array<'a>(item: &'a Value, key: &str) -> Result<&'a [Value]> {
    match item.get(key) {
        None => Ok(&[]),
        Some(Value::Array(data)) => Ok(data),
        _ => Err(Error::Protocol("malformed model list")),
    }
}

pub fn normalize(spec: &Value) -> Result<Map<String, Value>> {
    let mut properties = vec![];
    let mut events = vec![];
    let mut actions = vec![];
    let mut readable = vec![];
    let mut triggers = vec![];
    let services = array(spec, "services")?;
    if services.is_empty() {
        return Err(Error::Protocol("empty model"));
    }
    let mut service_ids = HashSet::new();
    for service in services {
        let siid = service["iid"]
            .as_u64()
            .ok_or(Error::Protocol("service ID"))?;
        if !service_ids.insert(siid) {
            return Err(Error::Protocol("duplicate service"));
        }
        let description = |item: &Value| {
            format!(
                "{}-{}",
                service["description"].as_str().unwrap_or_default(),
                item["description"].as_str().unwrap_or_default()
            )
        };
        let mut by_id = HashMap::new();
        for property in array(service, "properties")? {
            let piid = property["iid"]
                .as_u64()
                .ok_or(Error::Protocol("property ID"))?;
            let access = array(property, "access")?;
            let dtype = property["format"]
                .as_str()
                .ok_or(Error::Protocol("property format"))?;
            let mut p = json!({"siid":siid,"piid":piid,"desc":description(property),"dtype":dtype});
            if let Some(range) = property.get("value-range") {
                let Some([min, max, step]) = range.as_array().map(Vec::as_slice) else {
                    return Err(Error::Protocol("invalid property range"));
                };
                if ![min, max, step]
                    .iter()
                    .all(|v| v.as_f64().is_some_and(f64::is_finite))
                    || min.as_f64() > max.as_f64()
                    || step.as_f64() < Some(0.)
                {
                    return Err(Error::Protocol("invalid property range"));
                }
                p["range"] = json!({"min":min,"max":max,"step":step});
            }
            if let Some(values) = property.get("value-list") {
                let list = values
                    .as_array()
                    .filter(|items| {
                        items.iter().all(|i| {
                            i["description"].is_string()
                                && (i["value"].is_boolean()
                                    || i["value"].is_number()
                                    || i["value"].is_string())
                        })
                    })
                    .ok_or(Error::Protocol("invalid property list"))?;
                p["list"] = json!(list);
            }
            for (permission, target) in [("notify", &mut triggers), ("write", &mut actions)] {
                if access.iter().any(|a| a == permission) {
                    let mut entry = p.clone();
                    entry["type"] = json!("prop");
                    target.push(entry);
                }
            }
            if property["unit"].is_string() {
                p["unit"] = property["unit"].clone();
            }
            if access.iter().any(|a| a == "read") {
                readable.push(p.clone());
            }
            p["access"] = json!(access);
            if by_id.insert(piid, p.clone()).is_some() {
                return Err(Error::Protocol("duplicate property"));
            }
            properties.push(p);
        }
        for (key, id_key, args_key) in [("events", "eiid", "arguments"), ("actions", "aiid", "in")]
        {
            let mut capability_ids = HashSet::new();
            'capability: for item in array(service, key)? {
                let id = item["iid"]
                    .as_u64()
                    .ok_or(Error::Protocol("capability ID"))?;
                if !capability_ids.insert(id) {
                    return Err(Error::Protocol("duplicate capability"));
                }
                let mut args = Vec::new();
                for arg in array(item, args_key)? {
                    let piid = arg.as_u64().ok_or(Error::Protocol("argument property"))?;
                    if let Some(property) = by_id.get(&piid) {
                        args.push(property.clone());
                    } else if key == "actions" {
                        // 输入属性缺失时无法验证参数类型和范围，不能将占位符用于写入。
                        continue 'capability;
                    } else {
                        args.push(json!({"siid":siid,"piid":piid,"desc":format!("Property {piid}"),"dtype":"unknown","access":[]}));
                    }
                }
                let mut entry =
                    json!({"siid":siid, (id_key):id,"desc":description(item),(args_key):args});
                if key == "events" {
                    events.push(entry.clone());
                    if args.is_empty() {
                        entry.as_object_mut().unwrap().shift_remove(args_key);
                    }
                    entry["type"] = json!("event");
                    triggers.push(entry);
                } else {
                    entry["type"] = json!("action");
                    actions.push(entry);
                }
            }
        }
    }
    Ok([
        ("properties", properties),
        ("events", events),
        ("triggers", triggers),
        ("actions", actions),
        ("readable", readable),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), Value::Array(v)))
    .collect())
}
