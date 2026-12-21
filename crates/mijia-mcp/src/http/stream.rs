//! Read-only native event stream. Cursors are opaque references, never global
//! sequence numbers. A client may only narrow the scope on its own grant.
use super::*;
use access::{Policy, Principal};
use axum::response::sse::{Event, KeepAlive, Sse};
use serde_json::{Map, Value};
use std::{
    collections::VecDeque,
    convert::Infallible,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const POLL: Duration = Duration::from_secs(2);
const PERIOD: Duration = Duration::from_secs(15);

#[derive(Clone, Default, PartialEq, Eq)]
struct Filter {
    device: Option<String>,
    room: Option<String>,
    property: Option<String>,
}

fn valid_hex(s: &str, width: usize) -> bool {
    s.len() == width
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

impl Filter {
    fn parse(req: &Request) -> Option<(Self, Option<String>)> {
        let mut filter = Self::default();
        let mut resume = None;
        for value in req.headers().get_all("last-event-id") {
            let id = value.to_str().ok()?;
            if resume.is_some() || !valid_hex(id, 32) {
                return None;
            }
            resume = Some(id.to_owned());
        }
        if let Some(query) = req.uri().query() {
            if query.len() > 256 {
                return None;
            }
            for pair in query.split('&') {
                let (name, value) = pair.split_once('=')?;
                match name {
                    "device" if filter.device.is_none() && valid_hex(value, 16) => {
                        filter.device = Some(value.into())
                    }
                    "room" if filter.room.is_none() && valid_hex(value, 16) => {
                        filter.room = Some(value.into())
                    }
                    "cursor" if resume.is_none() && valid_hex(value, 32) => {
                        resume = Some(value.into())
                    }
                    "property" if filter.property.is_none() => {
                        let key = value.replace("%2F", "/").replace("%2f", "/");
                        let (s, p) = key.split_once('/')?;
                        if ![s, p].iter().all(|n| {
                            n.parse::<u32>()
                                .is_ok_and(|v| v > 0 && v.to_string() == **n)
                        }) {
                            return None;
                        }
                        filter.property = Some(key);
                    }
                    _ => return None,
                }
            }
        }
        Some((filter, resume))
    }

    fn select(
        &self,
        grant: Option<&Policy>,
        roster: &Map<String, Value>,
        v: &Value,
        signal: bool,
        floor: u64,
        now: u64,
    ) -> Option<Value> {
        let did = v["did"].as_str()?;
        let raw = roster.get(did)?;
        let room = raw["roomName"].as_str();
        let device = readonly::id(v);
        if self.device.as_ref().is_some_and(|d| *d != device)
            || self
                .room
                .as_ref()
                .is_some_and(|wanted| room.is_none_or(|s| readonly::room_id(s) != *wanted))
            || grant.is_some_and(|p| {
                !p.devices.is_empty() && !p.devices.iter().any(|d| d == did)
                    || !p.rooms.is_empty() && !p.rooms.iter().any(|r| Some(r.as_str()) == room)
            })
        {
            return None;
        }
        let at = v["observedAt"]
            .as_u64()
            .filter(|t| (floor..=now).contains(t))?;
        let number = |k: &str| v[k].as_u64().filter(|n| *n > 0 && *n <= u32::MAX as u64);
        let siid = number("siid")?;
        if v["transport"] != "native_mips" {
            return None;
        }
        if signal {
            // Event and property numbers are different namespaces.
            if v["source"] != "hub_signal"
                || self.property.is_some()
                || grant.is_some_and(|p| !p.properties.is_empty())
            {
                return None;
            }
            let eiid = number("eiid")?;
            Some(json!({"device":device,"siid":siid,"eiid":eiid,"at":at}))
        } else {
            let piid = number("piid")?;
            let key = format!("{siid}/{piid}");
            if v["source"] != "hub_event"
                || self.property.as_ref().is_some_and(|k| k != &key)
                || grant.is_some_and(|p| !p.properties.is_empty() && !p.properties.contains(&key))
            {
                return None;
            }
            // Deliver only a change indication. Even numeric payloads may
            // contain private fields. A live read has its own permission check.
            Some(json!({"device":device,"siid":siid,"piid":piid,"at":at}))
        }
    }
}

#[derive(Clone)]
struct Position {
    floor: u64,
    cursors: [String; 2],
}
struct Checkpoint {
    id: String,
    client: String,
    filter: Filter,
    position: Position,
}
pub(super) struct Registry {
    slots: Arc<Semaphore>,
    recent: Mutex<VecDeque<Checkpoint>>,
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(16)),
            recent: Mutex::default(),
        }
    }
}

fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
struct Feed {
    shared: Arc<Shared>,
    actor: Option<Principal>,
    filter: Filter,
    position: Position,
    gap: bool,
    initial: bool,
    last: tokio::time::Instant,
    _permit: OwnedSemaphorePermit,
}
fn actor_name(actor: Option<&Principal>) -> &str {
    actor.map_or("owner", Principal::actor)
}

impl Feed {
    fn checkpoint(&self) -> Option<String> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let mut recent = self.shared.streams.recent.lock().ok()?;
        if recent.len() >= 4096 {
            recent.pop_front();
        }
        recent.push_back(Checkpoint {
            id: id.clone(),
            client: actor_name(self.actor.as_ref()).into(),
            filter: self.filter.clone(),
            position: self.position.clone(),
        });
        Some(id)
    }

    async fn next(&mut self) -> Option<Event> {
        let stop = &self.shared.stop;
        loop {
            if !self.initial {
                tokio::select! {
                    biased;
                    _=stop.cancelled()=>return None,
                    _=tokio::time::sleep(POLL)=>{}
                }
            }
            if self.actor.as_ref().is_some_and(|p| !p.streaming()) {
                return None;
            }
            let grant = self.actor.as_ref().and_then(Principal::stream_scope);
            let rooms = self.filter.room.is_some() || grant.is_some_and(|p| !p.rooms.is_empty());
            let [props, signals] = &self.position.cursors;
            let request = self
                .shared
                .handler
                .operations
                .event_page(props, signals, rooms);
            let (pages, roster) = tokio::select! {
                biased;
                _=stop.cancelled()=>return None,
                r=tokio::time::timeout(Duration::from_secs(10),request)=>r.ok()?.ok()?,
            };
            let now = millis();
            let mut rows = vec![];
            for (i, page) in pages.iter().enumerate() {
                let cursor = page["cursor"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 96)?;
                let items = page["items"].as_array().filter(|a| a.len() <= 512)?;
                self.gap |= page["gap"].as_bool()?;
                self.position.cursors[i] = cursor.into();
                rows.extend(items.iter().filter_map(|v| {
                    self.filter
                        .select(grant, &roster, v, i == 1, self.position.floor, now)
                }));
            }
            if self.actor.as_ref().is_some_and(|p| !p.streaming()) {
                return None;
            }
            if rows.is_empty() && !self.initial && !self.gap && self.last.elapsed() < PERIOD {
                continue;
            }
            rows.sort_by_key(|v| v["at"].as_u64());
            let id = self.checkpoint()?;
            let data = json!({"gap":self.gap,"items":rows});
            self.last = tokio::time::Instant::now();
            self.initial = false;
            self.gap = false;
            return Some(
                Event::default()
                    .id(id)
                    .event("changes")
                    .data(data.to_string()),
            );
        }
    }
}

pub(super) fn open(shared: Arc<Shared>, actor: Option<Principal>, req: Request) -> Response {
    if let Some(p) = &actor
        && !p.streaming()
    {
        p.stream_audit("denied");
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some((filter, resume)) = Filter::parse(&req) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(permit) = shared.streams.slots.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let mut position = Position {
        floor: millis(),
        cursors: Default::default(),
    };
    let mut gap = false;
    if let Some(id) = resume {
        let Ok(recent) = shared.streams.recent.lock() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        if let Some(last) = recent.iter().find(|c| c.id == id) {
            if last.client != actor_name(actor.as_ref()) || last.filter != filter {
                return StatusCode::BAD_REQUEST.into_response();
            }
            position = last.position.clone();
        } else {
            // Eviction or service restart. Never replay the retained queue as
            // if it were newly observed activity.
            gap = true;
        }
    }
    if let Some(p) = &actor {
        p.stream_audit("ok");
    }
    let feed = Feed {
        shared,
        actor,
        filter,
        position,
        gap,
        initial: true,
        last: tokio::time::Instant::now(),
        _permit: permit,
    };
    let stream = futures_util::stream::unfold(feed, |mut f| async move {
        let e = f.next().await?;
        Some((Ok::<_, Infallible>(e), f))
    });
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::default().interval(PERIOD))
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}
