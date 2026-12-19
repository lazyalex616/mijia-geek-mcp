//! A read-only view of the cameras pinned at startup. Do not retain visitor
//! names, account identifiers, addresses, user agents or raw preset tables.
use super::{
    Auth, CLOUD, Client, CloudResult, DEVICE, Devices, INVALID, LIST, MISS, MODEL, MissGrant,
    authorized, public_key, verify_bound,
};
use crate::camera;
use rand_core::OsRng;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, net::Ipv4Addr};
use x25519_dalek::{PublicKey, StaticSecret};

const GET: &str = "/miotspec/prop/get";
const VISITS: &str = "/v2/device/batchGetRecord";
const VISIT_MS: u64 = 5 * 60 * 1_000;

#[derive(Clone, Copy)]
struct Zoom {
    piid: u8,
    max: u8,
}

struct Bound {
    model: String,
    mac: String,
    ip: Ipv4Addr,
    zoom: Option<Zoom>,
}

impl Bound {
    fn verify(&self, devices: &Devices, did: &str) -> CloudResult<()> {
        verify_bound(devices, did, &self.model, &self.mac, self.ip)
    }
}

pub struct Reader {
    client: Client,
    auth: Auth,
    cameras: HashMap<String, Bound>,
}

#[derive(Clone)]
pub struct Sample {
    pub active: u8,
    /// Device units are tenths of the magnification. The 3 Pro has no zoom property.
    pub zoom: Option<u8>,
    pub targets: HashMap<u8, (i32, i32, u8)>,
}

fn optics(model: &str) -> CloudResult<Option<Zoom>> {
    match model {
        MODEL => Ok(None),
        "xiaomi.camera.pc02" => Ok(Some(Zoom { piid: 20, max: 120 })),
        "xiaomi.camera.083ac1" => Ok(Some(Zoom { piid: 21, max: 90 })),
        _ => Err(INVALID),
    }
}

pub async fn open(
    raw: &[u8],
    primary: &str,
    bindings: &[(String, String)],
) -> Result<Reader, &'static str> {
    let owner = camera::binding(raw, primary, primary, MODEL)?;
    let (client, auth) = authorized(&owner.account, &owner.pass_token).await?;
    drop(owner);
    let devices: Devices = auth.request(&client, LIST, "{}").await?;
    let cameras = verified(raw, primary, bindings, &devices)?;
    Ok(Reader {
        client,
        auth,
        cameras,
    })
}

fn verified(
    raw: &[u8],
    primary: &str,
    bindings: &[(String, String)],
    devices: &Devices,
) -> CloudResult<HashMap<String, Bound>> {
    let mut requested = bindings.to_vec();
    if !requested.iter().any(|(did, _)| did == primary) {
        requested.push((primary.to_owned(), MODEL.to_owned()));
    }
    let mut cameras = HashMap::new();
    for (did, model) in &requested {
        // Exclude ambiguous local entries and require the full cloud identity
        // for every reader target, including the primary camera.
        if requested.iter().filter(|(id, _)| id == did).count() != 1 {
            continue;
        }
        let Ok(zoom) = optics(model) else { continue };
        let Ok(c) = camera::binding(raw, primary, did, model) else {
            continue;
        };
        let bound = Bound {
            model: model.clone(),
            mac: c.mac.clone(),
            ip: c.ip,
            zoom,
        };
        if bound.verify(devices, did).is_ok() {
            cameras.insert(did.clone(), bound);
        }
    }
    if cameras.is_empty() {
        return Err(DEVICE);
    }
    Ok(cameras)
}

impl Reader {
    /// Reuse only the authenticated transport. Every call must reconfirm the
    /// original binding and read a fresh table and active index from the device.
    pub async fn list_presets(&self, did: &str) -> Result<Value, &'static str> {
        let bound = self.cameras.get(did).ok_or(DEVICE)?;
        let devices: Devices = self.auth.request(&self.client, LIST, "{}").await?;
        bound.verify(&devices, did)?;
        super::presets::list_verified(&self.client, &self.auth, did).await
    }

    /// Access history is only evidence of a visit, not an active viewer count.
    pub async fn last_visit(&self, did: &str, now_ms: u64) -> Result<Option<u64>, &'static str> {
        self.cameras.get(did).ok_or(DEVICE)?;
        let start = now_ms.checked_sub(VISIT_MS).ok_or(INVALID)?;
        let params = json!({"did":did,"starttime":start,"endtime":now_ms,"limit":50});
        let visits: Visits = self
            .auth
            .request(&self.client, VISITS, &params.to_string())
            .await?;
        visits.latest(did, start, now_ms)
    }

    pub async fn properties(&self) -> Result<HashMap<String, Sample>, &'static str> {
        let params = property_request(&self.cameras);
        // Decode each device independently. One missing or malformed response
        // never discards the other cameras or reuses data from a previous poll.
        let rows: Vec<Value> = self
            .auth
            .request(&self.client, GET, &params.to_string())
            .await?;
        Ok(samples(&self.cameras, &rows))
    }

    pub async fn position_session(&self, did: &str) -> Result<camera::Connected, &'static str> {
        let bound = self.cameras.get(did).ok_or(DEVICE)?;
        let secret = StaticSecret::random_from_rng(OsRng);
        let public = hex::encode(PublicKey::from(&secret).as_bytes());
        if !public_key(&public) {
            return Err(INVALID);
        }
        let params = json!({"app_pubkey":public,"did":did,"support_vendors":"TUTK_CS2_MTP"});
        let grant: MissGrant = self
            .auth
            .request(&self.client, MISS, &params.to_string())
            .await?;
        let (device, sign) = grant.into_credentials()?;
        camera::open_session(bound.ip, secret, &public, &device, &sign).await
    }
}

#[derive(Deserialize)]
struct Visits {
    #[serde(deserialize_with = "visit_records")]
    records: Vec<Visit>,
}

// The service explicitly returns null for an empty interval. Missing or
// malformed fields must still fail, never imply that nobody visited.
fn visit_records<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<Visit>, D::Error> {
    Ok(Option::<Vec<Visit>>::deserialize(de)?.unwrap_or_default())
}

#[derive(Deserialize)]
struct Visit {
    did: Option<Value>,
    timestamp: u64,
}

impl Visits {
    fn latest(self, did: &str, start: u64, end: u64) -> CloudResult<Option<u64>> {
        let mut latest = None;
        for record in self.records {
            if record
                .did
                .as_ref()
                .is_some_and(|id| id != did && !id.as_u64().is_some_and(|n| n.to_string() == did))
                || record.timestamp > end
            {
                return Err(CLOUD);
            }
            if record.timestamp >= start {
                latest = latest.max(Some(record.timestamp));
            }
        }
        Ok(latest)
    }
}

fn property_request(cameras: &HashMap<String, Bound>) -> Value {
    let mut params = Vec::new();
    for (did, camera) in cameras {
        for piid in [2, 1] {
            params.push(json!({"did":did,"siid":10,"piid":piid}));
        }
        if let Some(zoom) = camera.zoom {
            params.push(json!({"did":did,"siid":2,"piid":zoom.piid}));
        }
    }
    json!({"datasource":2,"params":params})
}

fn samples(cameras: &HashMap<String, Bound>, rows: &[Value]) -> HashMap<String, Sample> {
    cameras
        .iter()
        .filter_map(|(did, camera)| sample(did, camera.zoom, rows).map(|data| (did.clone(), data)))
        .collect()
}

fn sample(did: &str, optics: Option<Zoom>, rows: &[Value]) -> Option<Sample> {
    let mut active = None;
    let mut zoom = None;
    let mut targets = None;
    for row in rows.iter().filter(|row| row["did"] == did) {
        if row["code"].as_i64()? != 0 {
            return None;
        }
        let value = &row["value"];
        match (row["siid"].as_u64()?, row["piid"].as_u64()?) {
            (10, 1) if targets.is_none() => targets = Some(table(value.as_str()?, optics)?),
            (10, 2) if active.is_none() => active = Some(u8::try_from(value.as_u64()?).ok()?),
            (2, piid) if zoom.is_none() => {
                let spec = optics?;
                let ratio = u8::try_from(value.as_u64()?).ok()?;
                if piid != u64::from(spec.piid) || !(10..=spec.max).contains(&ratio) {
                    return None;
                }
                zoom = Some(ratio);
            }
            _ => return None,
        }
    }
    let active = active?;
    let targets = targets?;
    if zoom.is_some() != optics.is_some() || (active != 0 && !targets.contains_key(&active)) {
        return None;
    }
    Some(Sample {
        active,
        zoom,
        targets,
    })
}

#[derive(Deserialize)]
struct Stored {
    idx: u8,
    location: u32,
    pos: Value,
    zar: Option<f64>,
}

fn table(raw: &str, optics: Option<Zoom>) -> Option<HashMap<u8, (i32, i32, u8)>> {
    let rows: Vec<Stored> = serde_json::from_str(raw).ok()?;
    let mut targets = HashMap::new();
    for row in rows {
        if !(1..=6).contains(&row.idx) || row.location == 0 {
            return None;
        }
        let [x, y]: [i32; 2] = match row.pos {
            Value::String(s) => serde_json::from_str(&s).ok()?,
            value => serde_json::from_value(value).ok()?,
        };
        if !(0..=101).contains(&x) || !(0..=101).contains(&y) {
            return None;
        }
        let ratio = if let Some(spec) = optics {
            let scaled = row.zar? * 10.;
            if !(10.0..=f64::from(spec.max)).contains(&scaled)
                || (scaled - scaled.round()).abs() > 1e-6
            {
                return None;
            }
            scaled.round() as u8
        } else {
            10
        };
        if targets.insert(row.idx, (x, y, ratio)).is_some() {
            return None;
        }
    }
    Some(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cameras() -> HashMap<String, Bound> {
        [
            ("101", MODEL),
            ("102", "xiaomi.camera.pc02"),
            ("103", "xiaomi.camera.083ac1"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (did, model))| {
            (
                did.to_owned(),
                Bound {
                    model: model.to_owned(),
                    mac: format!("02:03:04:05:06:{i:02X}"),
                    ip: Ipv4Addr::new(192, 168, 1, i as u8 + 1),
                    zoom: optics(model).unwrap(),
                },
            )
        })
        .collect()
    }

    fn property(did: &str, siid: u8, piid: u8, value: Value) -> Value {
        json!({"did":did,"siid":siid,"piid":piid,"code":0,"value":value})
    }

    fn preset(zoom: f64) -> Value {
        json!({"idx":1,"location":1,"pos":"[38,69]","zar":zoom})
    }

    fn rows() -> Vec<Value> {
        let mut rows = vec![
            property("102", 2, 20, json!(120)),
            property("103", 2, 21, json!(90)),
        ];
        for (id, zoom) in [("101", 1.0), ("102", 12.0), ("103", 1.7)] {
            rows.push(property(id, 10, 2, json!(1)));
            rows.push(property(
                id,
                10,
                1,
                json!(json!([preset(zoom)]).to_string()),
            ));
        }
        rows
    }

    #[test]
    fn one_fresh_batch_has_only_the_requested_properties() {
        let cameras = cameras();
        let request = property_request(&cameras);
        assert_eq!(request["datasource"], 2);
        let props = request["params"].as_array().unwrap();
        assert_eq!(props.len(), 8);
        for row in rows() {
            assert!(
                props.contains(&json!({"did":row["did"],"siid":row["siid"],"piid":row["piid"]}))
            );
        }
        let map = samples(&cameras, &rows());
        assert_eq!(map.len(), 3);
        for (id, current, target) in [
            ("101", None, 10),
            ("102", Some(120), 120),
            ("103", Some(90), 17),
        ] {
            let s = &map[id];
            assert_eq!(s.active, 1);
            assert_eq!(s.zoom, current);
            assert_eq!(s.targets[&1], (38, 69, target));
        }
        assert!(samples(&cameras, &[]).is_empty());
        assert!(optics("other").is_err());
    }

    #[test]
    fn malformed_missing_or_conflicting_rows_are_isolated_by_device() {
        let cameras = cameras();
        for bad in [
            json!({"did":"103"}),
            property("103", 2, 20, json!(20)),
            property("103", 2, 21, json!(91)),
            property("103", 2, 21, json!(9)),
            property("103", 2, 21, json!(null)),
            json!({"did":"103","siid":2,"piid":21,"code":-1,"value":50}),
        ] {
            let mut batch = rows();
            batch[1] = bad;
            let map = samples(&cameras, &batch);
            assert!(map.contains_key("101") && map.contains_key("102") && !map.contains_key("103"));
        }
        let mut batch = rows();
        batch.remove(0);
        batch.push(property("103", 10, 2, json!(1)));
        batch.push(property("unbound", 10, 1, json!(1)));
        let map = samples(&cameras, &batch);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("101"));
        let mut batch = rows();
        batch[2]["value"] = json!(4);
        assert!(!samples(&cameras, &batch).contains_key("101"));
        batch[2]["value"] = json!(0);
        assert_eq!(samples(&cameras, &batch)["101"].active, 0);
    }

    #[test]
    fn invalid_targets_are_never_guessed() {
        let lens = optics("xiaomi.camera.pc02").unwrap();
        for bad in [
            json!([preset(1.), preset(1.)]),
            json!([preset(12.1)]),
            json!([preset(1.01)]),
            json!([{"idx":1,"location":1,"pos":[2,102],"zar":1}]),
            json!([{"idx":1,"location":1,"pos":"[2,-1]","zar":1}]),
            json!([{"idx":7,"location":1,"pos":"[2,3]","zar":1}]),
            json!([{"idx":1,"location":1,"pos":[2,3]}]),
        ] {
            assert!(table(&bad.to_string(), lens).is_none());
        }
        let without_zoom = json!([{"idx":1,"location":1,"pos":[0,101]}]);
        assert_eq!(
            table(&without_zoom.to_string(), None).unwrap()[&1],
            (0, 101, 10)
        );
    }

    #[test]
    fn visits_only_expose_the_latest_in_window_timestamp() {
        let latest = |records| {
            serde_json::from_value::<Visits>(json!({"records":records}))
                .unwrap()
                .latest("101", 100, 200)
        };
        assert_eq!(latest(json!([])), Ok(None));
        assert_eq!(latest(Value::Null), Ok(None));
        assert!(serde_json::from_value::<Visits>(json!({})).is_err());
        assert!(serde_json::from_value::<Visits>(json!({"records":false})).is_err());
        assert_eq!(latest(json!([{"timestamp":99}])), Ok(None));
        assert_eq!(
            latest(json!([
                {"timestamp":200,"did":"101","clientUA":"ignored"},
                {"timestamp":170,"did":101},
                {"timestamp":100}
            ])),
            Ok(Some(200))
        );
        assert!(latest(json!([{"timestamp":201}])).is_err());
        assert!(latest(json!([{"timestamp":150,"did":"102"}])).is_err());
        assert!(serde_json::from_value::<Visits>(json!({"records":[{}]})).is_err());
    }

    #[test]
    fn incomplete_cloud_inventory_excludes_only_unverified_cameras() {
        let model = "xiaomi.camera.pc02";
        let raw = json!({
            "account":"41","pass_token":"local-only","did":"101","model":MODEL,
            "ip":"192.168.5.6","mac":"02:03:04:05:06:07",
            "peers":[{"did":"102","model":model,"ip":"192.168.5.7","mac":"02:03:04:05:06:08"}]
        })
        .to_string();
        let primary =
            json!({"did":"101","model":MODEL,"localip":"192.168.5.6","mac":"02:03:04:05:06:07"});
        let peer =
            json!({"did":"102","model":model,"localip":"192.168.5.7","mac":"02:03:04:05:06:08"});
        let bindings = [("102".to_owned(), model.to_owned())];
        let read = |list: Value| {
            let devices: Devices = serde_json::from_value(json!({"list":list})).unwrap();
            verified(raw.as_bytes(), "101", &bindings, &devices)
        };
        let pinned = read(json!([primary, peer])).unwrap();
        assert_eq!(pinned.len(), 2);
        assert!(read(json!([])).is_err());
        for key in ["did", "model", "localip", "mac"] {
            let mut bad = peer.clone();
            bad[key] = json!("mismatch");
            let changed: Devices = serde_json::from_value(json!({"list":[primary,bad]})).unwrap();
            assert_eq!(pinned["102"].verify(&changed, "102"), Err(DEVICE));
            let ok = read(json!([primary, bad])).unwrap();
            assert!(ok.contains_key("101") && !ok.contains_key("102"));
        }
        for list in [json!([peer]), json!([primary, primary, peer])] {
            let ok = read(list).unwrap();
            assert!(ok.contains_key("102") && !ok.contains_key("101"));
        }
    }
}
