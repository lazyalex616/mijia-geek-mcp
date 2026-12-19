//! Xiaomi Home favorite positions for the pinned 3 Pro. Only MIoT 10.1
//! (the full favorite table) and 10.2 (the active index) are accessible here.
//! The phone creates its own thumbnails. This module never changes cruise settings.

use super::{Auth, B64, Client, CloudResult, Devices, LIST, authorized, verify_device};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

const GET: &str = "/miotspec/prop/get";
const SET: &str = "/miotspec/prop/set";
const INVALID: &str = "invalid camera preset arguments";
const BAD_TABLE: &str = "camera preset table is missing or invalid";
const CHANGED: &str = "camera presets changed during the operation";
const REJECTED: &str = "camera rejected preset operation";
const CAPACITY: u8 = 6;

// A phone can also write this property. There is no server-side compare-and-swap.
// Serialize local writes and check a fresh copy just before each mutation.
static WRITER: Mutex<()> = Mutex::const_new(());

/// Read the favorite table, activate an existing favorite, or append one.
/// Both mutations default to a read-only preview.
pub async fn access(raw: &[u8], did: &str, op: &str, args: &Value) -> Result<Value, &'static str> {
    let request = Request::parse(op, args)?;
    let c = crate::camera::parse(raw, did)?;
    let (client, auth) = authorized(&c.account, &c.pass_token).await?;
    let devices: Devices = auth.request(&client, LIST, "{}").await?;
    verify_device(&devices, did, &c.mac, c.ip)?;
    drop(c);
    let _guard = if request.execute {
        Some(WRITER.lock().await)
    } else {
        None
    };
    run(&Cloud { client, auth }, did, request).await
}

enum Operation<'a> {
    List,
    Goto(u8),
    Add {
        name: &'a str,
        angle: i64,
        elevation: i64,
    },
}

struct Request<'a> {
    operation: Operation<'a>,
    execute: bool,
}

impl<'a> Request<'a> {
    fn parse(op: &str, args: &'a Value) -> CloudResult<Self> {
        let fields = args.as_object().ok_or(INVALID)?;
        let execute = match fields.get("execute") {
            None => false,
            Some(v) => v.as_bool().ok_or(INVALID)?,
        };
        let coordinate = |key: &str| {
            args[key]
                .as_i64()
                .filter(|v| (1..=101).contains(v))
                .ok_or(INVALID)
        };
        let operation = match op {
            "list" if !execute => Operation::List,
            "goto" => {
                let n = args["index"].as_u64().ok_or(INVALID)?;
                let index = u8::try_from(n).map_err(|_| INVALID)?;
                if !(1..=CAPACITY).contains(&index) {
                    return Err(INVALID);
                }
                Operation::Goto(index)
            }
            "add" => {
                let name = args["name"].as_str().ok_or(INVALID)?.trim();
                // The app counts UTF-16 units and rejects emoji and punctuation.
                if name.is_empty()
                    || name.encode_utf16().count() > 8
                    || !name
                        .chars()
                        .all(|c| c == ' ' || (c.len_utf16() == 1 && c.is_alphanumeric()))
                {
                    return Err("use 1 to 8 letters, digits, or spaces for the preset name");
                }
                Operation::Add {
                    name,
                    angle: coordinate("angle")?,
                    elevation: coordinate("elevation")?,
                }
            }
            _ => return Err(INVALID),
        };
        Ok(Self { operation, execute })
    }
}

#[derive(Deserialize)]
struct Stored {
    idx: u8,
    location: u32,
    name: String,
    pos: Value,
}

#[derive(Serialize)]
struct Preset {
    index: u8,
    location: u32,
    name: String,
    angle: i64,
    elevation: i64,
}

impl Stored {
    fn display(self) -> CloudResult<Preset> {
        let [angle, elevation]: [i64; 2] = match self.pos {
            Value::String(s) => serde_json::from_str(&s),
            v => serde_json::from_value(v),
        }
        .map_err(|_| BAD_TABLE)?;
        let name = String::from_utf8(B64.decode(self.name).map_err(|_| BAD_TABLE)?)
            .map_err(|_| BAD_TABLE)?;
        if !(1..=CAPACITY).contains(&self.idx)
            || self.location == 0
            || name.chars().any(char::is_control)
        {
            return Err(BAD_TABLE);
        }
        Ok(Preset {
            index: self.idx,
            location: self.location,
            name,
            angle,
            elevation,
        })
    }
}

struct Table {
    raw: String,
    rows: Vec<Preset>,
    active: Option<u8>,
}

impl Table {
    fn parse(raw: String, active: Option<u8>) -> CloudResult<Self> {
        let stored: Vec<Stored> = serde_json::from_str(&raw).map_err(|_| BAD_TABLE)?;
        if stored.len() > usize::from(CAPACITY) {
            return Err(BAD_TABLE);
        }
        let mut rows = Vec::with_capacity(stored.len());
        for item in stored {
            let row = item.display()?;
            if rows.iter().any(|other: &Preset| other.index == row.index) {
                return Err(BAD_TABLE);
            }
            rows.push(row);
        }
        rows.sort_by_key(|r| r.location);
        let active = active.filter(|index| rows.iter().any(|p| p.index == *index));
        Ok(Self { raw, rows, active })
    }

    fn list(&self) -> Value {
        let mut response = json!({"status":"ok", "presets":self.rows});
        if let Some(n) = self.active {
            response["activeIndex"] = json!(n);
        }
        response
    }

    fn append(&self, name: &str, angle: i64, elevation: i64) -> CloudResult<(Preset, String)> {
        let index = (1..=CAPACITY)
            .find(|i| !self.rows.iter().any(|p| p.index == *i))
            .ok_or("camera preset table is full")?;
        if self
            .rows
            .iter()
            .any(|p| p.name == name || (p.angle, p.elevation) == (angle, elevation))
        {
            return Err("camera preset name or coordinates already exist");
        }
        let location = self
            .rows
            .last()
            .map_or(0, |p| p.location)
            .checked_add(1)
            .ok_or(BAD_TABLE)?;
        let new = json!({
            "idx":index, "location":location, "name":B64.encode(name.as_bytes()),
            "pos":format!("[{angle},{elevation}]"), "zar":1
        });
        // Append to the validated raw array. Existing entries, including unknown
        // firmware fields and numeric representations, remain byte-for-byte intact.
        let mut wire = self
            .raw
            .trim_end()
            .strip_suffix(']')
            .ok_or(BAD_TABLE)?
            .to_owned();
        if !self.rows.is_empty() {
            wire.push(',');
        }
        wire.push_str(&new.to_string());
        wire.push(']');
        Ok((
            Preset {
                index,
                location,
                name: name.to_owned(),
                angle,
                elevation,
            },
            wire,
        ))
    }
}

// Compare all fields, tolerating JSON whitespace and object-key ordering.
fn same_table(left: &str, right: &str) -> bool {
    left == right
        || matches!(
            (serde_json::from_str::<Value>(left), serde_json::from_str::<Value>(right)),
            (Ok(a), Ok(b)) if a == b
        )
}

#[derive(Deserialize)]
struct Property {
    did: String,
    siid: u8,
    piid: u8,
    code: i64,
    value: Option<Value>,
}

enum Endpoint {
    Read,
    Write,
}

trait Transport {
    async fn request(&self, endpoint: Endpoint, params: Value) -> CloudResult<Vec<Property>>;
}

struct Cloud {
    client: Client,
    auth: Auth,
}

impl Transport for Cloud {
    async fn request(&self, endpoint: Endpoint, params: Value) -> CloudResult<Vec<Property>> {
        let path = match endpoint {
            Endpoint::Read => GET,
            Endpoint::Write => SET,
        };
        self.auth
            .request(&self.client, path, &params.to_string())
            .await
    }
}

async fn read(io: &impl Transport, did: &str) -> CloudResult<Table> {
    // https://github.com/MiEcosystem/miot-plugin-sdk/wiki/04-miot_spec
    // Data source 2 asks the device directly. Never replace a failed read with [].
    let params = json!({"datasource":2, "params":[
        {"did":did,"siid":10,"piid":1},
        {"did":did,"siid":10,"piid":2}
    ]});
    let mut table = None;
    let mut active = None;
    let mut seen_active = false;
    for prop in io.request(Endpoint::Read, params).await? {
        if prop.did != did || prop.siid != 10 {
            return Err(BAD_TABLE);
        }
        match prop.piid {
            1 if prop.code == 0 && table.is_none() => {
                let Some(Value::String(raw)) = prop.value else {
                    return Err(BAD_TABLE);
                };
                table = Some(raw);
            }
            2 if !seen_active => {
                seen_active = true;
                if prop.code == 0 {
                    active = prop
                        .value
                        .and_then(|v| v.as_u64())
                        .and_then(|n| u8::try_from(n).ok());
                }
            }
            _ => return Err(BAD_TABLE),
        }
    }
    Table::parse(table.ok_or(BAD_TABLE)?, active)
}

async fn run(io: &impl Transport, did: &str, request: Request<'_>) -> CloudResult<Value> {
    let before = read(io, did).await?;
    let (piid, target, wire) = match request.operation {
        Operation::List => return Ok(before.list()),
        Operation::Goto(index) => {
            let item = before
                .rows
                .iter()
                .find(|p| p.index == index)
                .ok_or("camera preset does not exist")?;
            (2_u8, json!(item), json!(index))
        }
        Operation::Add {
            name,
            angle,
            elevation,
        } => {
            let (item, raw) = before.append(name, angle, elevation)?;
            (1_u8, json!(item), Value::String(raw))
        }
    };
    let mut response = target.clone();
    response["preset"] = target;
    if !request.execute {
        response["status"] = json!("preview");
        return Ok(response);
    }
    let latest = read(io, did).await?;
    if !same_table(&before.raw, &latest.raw) {
        return Err(CHANGED);
    }

    let params = json!({"params":[{"did":did,"siid":10,"piid":piid,"value":wire}]});
    // A missing reply can still mean the mutation happened. Never replay it.
    let acknowledged = match io.request(Endpoint::Write, params).await.as_deref() {
        Ok([p]) if p.did == did && p.siid == 10 && p.piid == piid => match p.code {
            0 | 1 => true,
            _ => return Err(REJECTED),
        },
        _ => false,
    };
    let status = match read(io, did).await {
        Ok(after) if piid == 1 && wire.as_str().is_some_and(|s| same_table(s, &after.raw)) => {
            "verified"
        }
        Ok(after) if piid == 2 && same_table(&latest.raw, &after.raw) => {
            // This only verifies the active property, never the physical angle.
            if after.active.is_some()
                && json!(after.active) == wire
                && (acknowledged || latest.active != after.active)
            {
                response["activeIndex"] = wire;
                "verified"
            } else if acknowledged {
                "sent"
            } else {
                "unknown"
            }
        }
        Err(_) if piid == 2 && acknowledged => "sent",
        _ => "unknown",
    };
    response["status"] = json!(status);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque};

    const DID: &str = "42";
    const EXISTING: &str =
        r#"[{"idx":2,"location":4,"name":"QQ==","pos":"[10,20]","opaque":{"version":1.00}}]"#;

    struct Mock {
        replies: RefCell<VecDeque<CloudResult<Value>>>,
        writes: RefCell<Vec<Value>>,
    }

    impl Mock {
        fn new(replies: impl IntoIterator<Item = CloudResult<Value>>) -> Self {
            Self {
                replies: RefCell::new(replies.into_iter().collect()),
                writes: RefCell::new(Vec::new()),
            }
        }

        async fn call(&self, op: &str, args: Value) -> CloudResult<Value> {
            let output = run(self, DID, Request::parse(op, &args)?).await;
            assert!(self.replies.borrow().is_empty());
            output
        }
    }

    impl Transport for Mock {
        async fn request(&self, endpoint: Endpoint, params: Value) -> CloudResult<Vec<Property>> {
            match endpoint {
                Endpoint::Read => assert_eq!(
                    params,
                    json!({"datasource":2, "params":[
                        {"did":DID,"siid":10,"piid":1}, {"did":DID,"siid":10,"piid":2}
                    ]})
                ),
                Endpoint::Write => self.writes.borrow_mut().push(params),
            }
            let reply = self
                .replies
                .borrow_mut()
                .pop_front()
                .expect("unexpected request")?;
            Ok(serde_json::from_value(reply).unwrap())
        }
    }

    fn snapshot(raw: &str, active: u8) -> Value {
        // Out of order on purpose. Match the identity of each response.
        json!([
            {"did":DID, "siid":10, "piid":2, "code":0, "value":active},
            {"did":DID, "siid":10, "piid":1, "code":0, "value":raw}
        ])
    }

    fn ack(piid: u8) -> Value {
        json!([{"did":DID, "siid":10, "piid":piid, "code":0}])
    }

    fn add() -> Value {
        json!({"name":" B ", "angle":1, "elevation":101, "execute":true})
    }

    #[test]
    fn arguments_never_coerce_execution_or_allow_other_operations() {
        for (op, args) in [
            ("delete", json!({"index":2,"execute":true})),
            ("list", json!({"execute":true})),
            ("goto", json!({"index":7})),
            ("goto", json!({"index":0})),
            ("goto", json!({"index":2,"execute":"true"})),
            ("add", json!({"name":"A","angle":-1,"elevation":80})),
            ("add", json!({"name":"A","angle":3,"elevation":102})),
            ("add", json!({"name":"A","angle":3.5,"elevation":80})),
            ("add", json!({"name":"📷","angle":3,"elevation":80})),
            ("add", json!({"name":" ","angle":3,"elevation":80})),
            ("add", json!({"name":"abcdefgh9","angle":3,"elevation":80})),
        ] {
            assert!(Request::parse(op, &args).is_err());
        }
    }

    #[test]
    fn append_keeps_unknown_fields_and_wire_representation() {
        let table = Table::parse(EXISTING.to_owned(), None).unwrap();
        let (item, wire) = table.append("书桌", 1, 101).unwrap();
        assert_eq!((item.index, item.location), (1, 5));
        assert!(wire.starts_with(EXISTING.strip_suffix(']').unwrap()));
        let rows: Value = serde_json::from_str(&wire).unwrap();
        assert_eq!(
            rows[1],
            json!({"idx":1,"location":5,"name":"5Lmm5qGM","pos":"[1,101]","zar":1})
        );
        assert_eq!(Table::parse(wire, None).unwrap().rows[1].name, "书桌");
        assert!(table.append("A", 4, 5).is_err());
        assert!(table.append("B", 10, 20).is_err());
    }

    #[test]
    fn malformed_arrays_ambiguous_indices_and_full_tables_block_add() {
        for raw in [
            "",
            "null",
            "{}",
            "[{}]",
            r#"[{"idx":1,"location":1,"name":"!","pos":"[10,20]"}]"#,
            r#"[{"idx":1,"location":1,"name":"","pos":[10]}]"#,
            r#"[{"idx":0,"location":1,"name":"","pos":[10,20]}]"#,
            r#"[{"idx":1,"location":1,"name":"","pos":[10,20]},{"idx":1,"location":2,"name":"","pos":[12,22]}]"#,
        ] {
            assert!(Table::parse(raw.to_owned(), None).is_err());
        }
        let rows: Vec<_> = (1..=6)
            .map(|i| json!({"idx":i,"location":i,"name":B64.encode([b'A'+i]),"pos":[i,10]}))
            .collect();
        let full = Table::parse(json!(rows).to_string(), None).unwrap();
        assert!(full.append("G", 8, 90).is_err());
        let empty = Table::parse(" [ ] ".to_string(), None).unwrap();
        let (_, one) = empty.append("A", 8, 90).unwrap();
        assert_eq!(Table::parse(one, None).unwrap().rows.len(), 1);
    }

    #[tokio::test]
    async fn list_and_previews_never_write() {
        let current = snapshot(EXISTING, 2);
        let mock = Mock::new([Ok(current.clone())]);
        let list = mock.call("list", json!({})).await.unwrap();
        assert_eq!(
            list,
            json!({"status":"ok","activeIndex":2,"presets":[
                {"name":"A","index":2,"location":4,"angle":10,"elevation":20}
            ]})
        );
        assert!(mock.writes.borrow().is_empty());
        for (op, args, index) in [
            ("add", json!({"name":"书桌","angle":1,"elevation":101}), 1),
            ("goto", json!({"index":2}), 2),
        ] {
            let mock = Mock::new([Ok(current.clone())]);
            let result = mock.call(op, args).await.unwrap();
            assert_eq!(result["status"], "preview");
            assert_eq!(result["index"], index);
            assert!(mock.writes.borrow().is_empty());
        }
    }

    #[tokio::test]
    async fn fresh_conflicts_failed_reads_and_missing_targets_prevent_writes() {
        let current = snapshot(EXISTING, 2);
        let changed = snapshot(&EXISTING.replace("1.00", "9.00"), 2);
        let mock = Mock::new([Ok(current.clone()), Ok(changed)]);
        assert_eq!(mock.call("add", add()).await, Err(CHANGED));
        assert!(mock.writes.borrow().is_empty());
        for (key, value) in [
            ("did", json!("wrong")),
            ("siid", json!(9)),
            ("code", json!(-1)),
        ] {
            let mut invalid = current.clone();
            invalid[1][key] = value;
            let mock = Mock::new([Ok(invalid)]);
            assert_eq!(mock.call("add", add()).await, Err(BAD_TABLE));
            assert!(mock.writes.borrow().is_empty());
        }
        let mock = Mock::new([Ok(current)]);
        assert!(
            mock.call("goto", json!({"index":1,"execute":true}))
                .await
                .is_err()
        );
        assert!(mock.writes.borrow().is_empty());
    }

    #[tokio::test]
    async fn append_recovers_a_lost_reply_by_reading_once_and_never_replays() {
        let current = snapshot(EXISTING, 2);
        let expected = format!(
            r#"{},{{"idx":1,"location":5,"name":"Qg==","pos":"[1,101]","zar":1}}]"#,
            EXISTING.strip_suffix(']').unwrap()
        );
        let mock = Mock::new([
            Ok(current.clone()),
            Ok(current),
            Err("timeout"),
            Ok(snapshot(&expected, 2)),
        ]);
        let output = mock.call("add", add()).await.unwrap();
        assert_eq!(output["status"], "verified");
        assert_eq!(
            *mock.writes.borrow(),
            vec![json!({"params":[
                {"did":DID,"siid":10,"piid":1,"value":expected}
            ]})]
        );
    }

    #[tokio::test]
    async fn append_needs_positive_full_table_readback() {
        let current = snapshot(EXISTING, 2);
        for reply in [Err("timeout"), Ok(current.clone())] {
            let mock = Mock::new([Ok(current.clone()), Ok(current.clone()), Ok(ack(1)), reply]);
            let output = mock.call("add", add()).await.unwrap();
            assert_eq!(output["status"], "unknown");
            assert_eq!(mock.writes.borrow().len(), 1);
        }
    }

    #[tokio::test]
    async fn goto_only_sets_a_numeric_existing_index_and_reports_property_status() {
        let current = snapshot(EXISTING, 0);
        for (reply, readback, status) in [
            (Ok(ack(2)), Ok(snapshot(EXISTING, 2)), "verified"),
            (Ok(ack(2)), Ok(current.clone()), "sent"),
            (Err("timeout"), Ok(current.clone()), "unknown"),
            (Ok(ack(1)), Err("timeout"), "unknown"),
        ] {
            let mock = Mock::new([Ok(current.clone()), Ok(current.clone()), reply, readback]);
            let output = mock
                .call("goto", json!({"index":2,"execute":true}))
                .await
                .unwrap();
            assert_eq!(output["status"], status);
            assert_eq!(
                *mock.writes.borrow(),
                vec![json!({"params":[
                    {"did":DID,"siid":10,"piid":2,"value":2}
                ]})]
            );
        }
    }
}
