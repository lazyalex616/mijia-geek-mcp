//! Private, read-only inventory checkpoints, scoped to one selected home.
use super::super::analyze::verified_hub;
use super::*;
use mijia_mcp::http::access;
use std::collections::BTreeMap;

const FORMAT: &str = "mijia-home-v1";
const INVALID: Error =
    Error::Invalid("expected a private home snapshot for MIJIA_HOME and the current hub");
const FIELDS: [&str; 5] = ["name", "roomName", "model", "category", "online"];
fn key(v: &Value) -> Result<&str> {
    v.as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        .ok_or(INVALID)
}
fn header(d: &Value) -> Result<Value> {
    let mut out = json!({});
    for f in FIELDS {
        let v = &d[f];
        if !v.is_null()
            && !(if f == "online" {
                v.is_boolean()
            } else {
                v.as_str()
                    .is_some_and(|s| s.len() <= 512 && !s.chars().any(char::is_control))
            })
        {
            return Err(INVALID);
        }
        out[f] = v.clone()
    }
    Ok(out)
}

async fn collect(c: &dyn Tools, home: &str, hub: &str) -> Result<Value> {
    let list = c
        .call(
            "mijia_get_devices",
            json!({"response_format":"json","refresh":true}),
        )
        .await?;
    let rows = list["devices"].as_array().ok_or(INVALID)?;
    if list["truncated"] == true
        || list["count"] != rows.len()
        || rows.len() > 4096
        || ["unresolved", "missingDids"].iter().any(|k| {
            list.get(*k)
                .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
        })
    {
        return Err(INVALID);
    }
    let mut devices = BTreeMap::new();
    for d in rows {
        if devices.insert(key(&d["did"])?, header(d)?).is_some() {
            return Err(INVALID);
        }
    }
    let devices = json!(devices);
    let rooms = mijia_service::directory::rooms(devices.as_object().ok_or(INVALID)?);
    // Require independent room totals. A filtered or truncated grant must not
    // appear to have removed every device outside its scope.
    let check = c.call("mijia_get_rooms", json!({})).await?;
    if check["truncated"] == true
        || ["count", "rooms", "deviceCount"]
            .iter()
            .any(|k| check[*k] != rooms[*k])
    {
        return Err(Error::Protocol("incomplete or inconsistent home inventory"));
    }
    if verified_hub(c).await? != hub {
        return Err(Error::Replaced);
    }
    let mut snapshot = json!({"format":FORMAT,"home":home,"hubKey":hub,"at":access::now(),
        "devices":devices,"rooms":rooms["rooms"]});
    snapshot["digest"] = json!(access::digest(snapshot.to_string().as_bytes()));
    Ok(snapshot)
}

fn load(path: &str, home: &str, hub: &str) -> Result<Value> {
    let full = std::path::absolute(path).map_err(|_| INVALID)?;
    let bytes = access::read_private(&full, EXPORT_LIMIT as u64).ok_or(INVALID)?;
    let mut data: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if data["format"] != FORMAT || data["home"] != home || data["hubKey"] != hub {
        return Err(INVALID);
    }
    let digest = data
        .as_object_mut()
        .ok_or(INVALID)?
        .shift_remove("digest")
        .ok_or(INVALID)?;
    if digest != access::digest(data.to_string().as_bytes()) || !data["at"].is_u64() {
        return Err(INVALID);
    }
    let devices = data["devices"].as_object().ok_or(INVALID)?;
    if devices.len() > 4096 || mijia_service::directory::rooms(devices)["rooms"] != data["rooms"] {
        return Err(INVALID);
    }
    for (id, device) in devices {
        key(&json!(id))?;
        if header(device)? != *device {
            return Err(INVALID);
        }
    }
    Ok(data)
}

fn changes(before: &Value, after: &Value) -> Result<Value> {
    let old = before["devices"].as_object().ok_or(INVALID)?;
    let new = after["devices"].as_object().ok_or(INVALID)?;
    let mut added = vec![];
    let mut removed = vec![];
    let mut changed = vec![];
    for (id, d) in new {
        if let Some(prev) = old.get(id) {
            let fields = FIELDS
                .iter()
                .filter(|&&f| prev[f] != d[f])
                .map(|&f| (f, json!({"before":prev[f],"after":d[f]})))
                .collect::<BTreeMap<_, _>>();
            if !fields.is_empty() {
                changed.push(json!({"did":id,"fields":fields}))
            }
        } else {
            added.push(json!({"did":id,"device":d}))
        }
    }
    for (id, d) in old {
        if !new.contains_key(id) {
            removed.push(json!({"did":id,"device":d}))
        }
    }
    let rooms = |v: &Value| -> Result<BTreeMap<String, Value>> {
        v["rooms"]
            .as_array()
            .ok_or(INVALID)?
            .iter()
            .map(|r| Ok((r["name"].as_str().ok_or(INVALID)?.to_owned(), r.clone())))
            .collect()
    };
    let (a, b) = (rooms(before)?, rooms(after)?);
    let mut room_changes = vec![];
    for name in a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))) {
        if a.get(name) != b.get(name) {
            room_changes.push(json!({"name":name,"before":a.get(name),"after":b.get(name)}))
        }
    }
    Ok(
        json!({"since":before["at"],"added":added,"removed":removed,"changed":changed,"roomChanges":room_changes}),
    )
}

async fn selected(c: &dyn Tools, args: &[&str], home: &str) -> Result<Value> {
    if !access::valid_name(home) {
        return Err(INVALID);
    }
    let (input, output) = match args {
        ["snapshot", out] => (None, Some(*out)),
        ["diff", base] => (Some(*base), None),
        ["diff", base, "--out", out] => (Some(*base), Some(*out)),
        _ => return Err(BAD),
    };
    let hub = verified_hub(c).await?;
    let previous = input.map(|f| load(f, home, &hub)).transpose()?;
    let current = collect(c, home, &hub).await?;
    let mut result = json!({"home":home,"verified":true,"at":current["at"],
        "deviceCount":current["devices"].as_object().ok_or(INVALID)?.len(),
        "roomCount":current["rooms"].as_array().ok_or(INVALID)?.len(),
        "saved":output.is_some(),"execute":false,"readOnly":true});
    if let Some(previous) = previous {
        result["diff"] = changes(&previous, &current)?;
    }
    if let Some(out) = output {
        save(out, &current)?
    }
    Ok(result)
}

pub(super) async fn run(c: &dyn Tools, args: &[&str]) -> Result<Value> {
    let name = std::env::var("MIJIA_HOME")
        .map_err(|_| Error::Invalid("select a named household with MIJIA_HOME"))?;
    selected(c, args, &name).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use mijia_service::ports::Operation;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Default)]
    struct Peer {
        moved: bool,
        swap: bool,
        partial: bool,
        checks: AtomicUsize,
    }
    impl Tools for Peer {
        fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
            Box::pin(async move {
                let room = if self.moved { "Study" } else { "Hall" };
                Ok(match name {
                    "mijia_status" if args["verify"] == true => {
                        json!({"responsive":true,"connected":true,
                        "hubKey":if self.swap && self.checks.fetch_add(1,Ordering::SeqCst)>0 {"b".repeat(64)}else{"a".repeat(64)}})
                    }
                    "mijia_get_devices" if args["refresh"] == true => {
                        json!({"count":1,"devices":[{"did":"light","roomName":room,"online":true,"other":"PRIVATE"}]})
                    }
                    "mijia_get_rooms" => {
                        json!({"count":1,"deviceCount":if self.partial{2}else{1},"rooms":[{"count":1,"name":room,"online":1,"offline":0,"unreported":0}]})
                    }
                    _ => panic!("unexpected home operation"),
                })
            })
        }
    }
    #[tokio::test]
    async fn homes_compare_one_pinned_household_and_preserve_original() {
        let tmp = tempfile::tempdir().unwrap();
        let first = tmp.path().join("before.json");
        let second = tmp.path().join("after.json");
        let a = first.to_str().unwrap();
        let b = second.to_str().unwrap();
        let peer = Peer::default();
        selected(&peer, &["snapshot", a], "one").await.unwrap();
        let raw = std::fs::read_to_string(a).unwrap();
        assert!(!raw.contains("PRIVATE"));
        assert!(selected(&peer, &["diff", a], "two").await.is_err());
        assert!(load(a, "one", &"b".repeat(64)).is_err());
        for fixture in [
            Peer {
                partial: true,
                ..Peer::default()
            },
            Peer {
                swap: true,
                ..Peer::default()
            },
        ] {
            assert!(selected(&fixture, &["snapshot", b], "one").await.is_err());
            assert!(!second.exists());
        }
        let moved = Peer {
            moved: true,
            ..Peer::default()
        };
        let diff = selected(&moved, &["diff", a, "--out", b], "one")
            .await
            .unwrap();
        assert_eq!(
            diff["diff"]["changed"][0]["fields"]["roomName"]["after"],
            "Study"
        );
        assert_eq!(diff["diff"]["roomChanges"].as_array().unwrap().len(), 2);
        assert!(selected(&moved, &["snapshot", a], "one").await.is_err());
        assert_eq!(std::fs::read_to_string(a).unwrap(), raw);
        std::fs::write(a, raw.replace("Hall", "Room")).unwrap();
        assert!(selected(&peer, &["diff", a], "one").await.is_err());
    }
}
