use std::{
    fs,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use mijia_service::{
    Error,
    inventory::Inventory,
    ports::{
        Hub, HubIdentity, HubReader, Lease, Models, Operation, ReadMethod, WallClock, WriteMethod,
    },
    preferences::{load, manage},
};
use mijia_state::FileState;
use serde_json::{Value, json};
use tempfile::tempdir;

struct Devices {
    id: Option<HubIdentity>,
    items: Mutex<Value>,
    reads: AtomicUsize,
    disconnect_after_read: AtomicBool,
    connected: AtomicBool,
}

impl Devices {
    fn inventory(id: Option<u8>) -> (Arc<Self>, Inventory) {
        let hub = Arc::new(Self {
            id: id.map(|n| HubIdentity([n; 32])),
            items: Mutex::new(json!({"a":{"name":"主灯"},"b":{"name":"侧灯"},"c":{"name":"风扇"}})),
            reads: AtomicUsize::new(0),
            disconnect_after_read: AtomicBool::new(false),
            connected: AtomicBool::new(true),
        });
        let inventory = Inventory::new(
            Lease {
                generation: 1,
                hub: hub.clone(),
            },
            Arc::new(WallClock),
            hub.clone(),
        );
        (hub, inventory)
    }
}

impl HubReader for Devices {
    fn read(&self, method: ReadMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        assert_eq!(method, ReadMethod::GetDevList);
        self.reads.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            if self.disconnect_after_read.load(Ordering::Relaxed) {
                self.connected.store(false, Ordering::Relaxed);
            }
            Ok(json!({"devList":self.items.lock().unwrap().clone()}))
        })
    }
}

impl Hub for Devices {
    fn identity(&self) -> Option<HubIdentity> {
        self.id
    }
    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }
    fn close(&self) -> Operation<'_, ()> {
        panic!("no session changes")
    }
    fn write(&self, _: WriteMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        panic!("no hub writes")
    }
}

impl Models for Devices {
    fn definition(&self, _: String) -> Operation<'_, Arc<Value>> {
        panic!("no external lookups")
    }
}

fn blank() -> Value {
    json!({"devices":{}, "groups":{}})
}

#[tokio::test]
async fn unused_settings_create_no_directory_and_require_verified_identity_to_write() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("private");
    let store = FileState::new(root.clone());
    let (hub, inventory) = Devices::inventory(None);
    assert_eq!(
        load(&store, Some(HubIdentity([1; 32]))).await.unwrap(),
        blank()
    );
    assert_eq!(
        manage(&store, &inventory, &json!({"action":"list"}))
            .await
            .unwrap(),
        blank()
    );
    for request in [
        json!({"action":"set_device","did":"a","favorite":true}),
        json!({"action":"set_group","name":"灯","filter":{"query":"灯"}}),
    ] {
        assert!(matches!(
            manage(&store, &inventory, &request).await,
            Err(Error::Unavailable(_))
        ));
    }
    assert_eq!(hub.reads.load(Ordering::Relaxed), 0);
    assert!(!root.exists());
}

#[tokio::test]
async fn local_device_patches_survive_restart_and_do_not_cross_hubs() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("private");
    let store = FileState::new(root.clone());
    let (home, a) = Devices::inventory(Some(1));
    let (work, b) = Devices::inventory(Some(2));
    let set =
        json!({"action":"set_device","did":"a","aliases":["大灯","bed lamp"],"favorite":true});
    let category = json!({"action":"set_device","did":"a","category":"氛围灯"});
    let second = FileState::new(root.clone());
    let (left, right) = tokio::join!(manage(&store, &a, &set), manage(&second, &a, &category));
    left.unwrap();
    right.unwrap();
    let refreshed = FileState::new(root.clone());
    let prefs = json!({"devices":{"a":{"aliases":["大灯","bed lamp"],"favorite":true,"category":"氛围灯"}},"groups":{}});
    assert_eq!(load(&refreshed, home.id).await.unwrap(), prefs);
    assert_eq!(manage(&refreshed, &a, &set).await.unwrap(), prefs);
    assert_eq!(load(&refreshed, work.id).await.unwrap(), blank());
    assert_eq!(load(&refreshed, None).await.unwrap(), blank());
    manage(
        &refreshed,
        &b,
        &json!({"action":"set_device","did":"b","aliases":["大灯"]}),
    )
    .await
    .unwrap();
    assert_eq!(manage(&store, &a, &json!({})).await.unwrap(), prefs);
    assert_eq!(
        manage(
            &store,
            &a,
            &json!({"action":"set_device","did":"a","favorite":false,"aliases":[],"category":""})
        )
        .await
        .unwrap(),
        blank()
    );
    assert_eq!(
        load(&refreshed, work.id).await.unwrap()["devices"]["b"]["aliases"],
        json!(["大灯"])
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in ["device-preferences.json", "device-preferences.json.lock"] {
            assert_eq!(
                fs::metadata(root.join(f)).unwrap().permissions().mode() & 0o077,
                0
            );
        }
    }
}

#[tokio::test]
async fn aliases_cannot_shadow_dids_device_names_or_each_other() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("private");
    let store = FileState::new(root.clone());
    let (_, home) = Devices::inventory(Some(1));
    manage(
        &store,
        &home,
        &json!({"action":"set_device","did":"a","aliases":["Lamp"]}),
    )
    .await
    .unwrap();
    let file = root.join("device-preferences.json");
    let before = fs::read(&file).unwrap();
    for alias in ["", "A", "主灯", "lamp", "卧室/灯", "前后空格 ", "换\n行"] {
        assert!(
            manage(
                &store,
                &home,
                &json!({"action":"set_device","did":"b","aliases":[alias]})
            )
            .await
            .is_err()
        );
    }
    for invalid in [
        json!({"action":"set_device","did":"a","aliases":["alias","alias"]}),
        json!({"action":"set_device","did":"b"}),
        json!({"action":"set_device","did":"不存在","favorite":true}),
        json!({"action":"set_device","did":"b","category":"  "}),
        json!({"action":"set_device","did":"b","aliases":null,"category":"照明"}),
        json!({"action":"set_device","did":"c","favorite":true,"dids":["c"]}),
    ] {
        assert!(manage(&store, &home, &invalid).await.is_err());
    }
    assert_eq!(fs::read(&file).unwrap(), before);
}

#[tokio::test]
async fn dynamic_groups_are_filters_and_static_groups_do_not_rebind_stale_members() {
    let tmp = tempdir().unwrap();
    let store = FileState::new(tmp.path().join("private"));
    let (hub, home) = Devices::inventory(Some(1));
    let filter =
        json!({"room":"卧室","query":"灯","category":"照明","capability":"亮度","online":false});
    let rules = json!({"action":"set_group","name":"离线灯","filter":filter});
    assert_eq!(
        manage(&store, &home, &rules).await.unwrap()["groups"]["离线灯"],
        json!({"filter":filter})
    );
    assert_eq!(hub.reads.load(Ordering::Relaxed), 0);
    let group = json!({"action":"set_group","name":"常用灯","dids":["a","b"]});
    manage(&store, &home, &group).await.unwrap();
    manage(
        &store,
        &home,
        &json!({"action":"set_device","did":"a","aliases":["大灯"]}),
    )
    .await
    .unwrap();
    *hub.items.lock().unwrap() = json!({"d":{"name":"主灯"},"b":{"name":"侧灯"}});
    let current = manage(&store, &home, &group).await.unwrap();
    assert_eq!(current["groups"]["常用灯"]["dids"], json!(["a", "b"]));
    assert!(current["devices"].get("d").is_none());
    for invalid in [
        json!({"action":"set_group","name":"新组","dids":["a"]}),
        json!({"action":"set_group","name":"常用灯","dids":["b","c"]}),
        json!({"action":"set_device","did":"a","favorite":true}),
        json!({"action":"set_device","did":"b","aliases":["a"]}),
    ] {
        assert!(manage(&store, &home, &invalid).await.is_err());
    }
    manage(
        &store,
        &home,
        &json!({"action":"set_device","did":"a","aliases":[]}),
    )
    .await
    .unwrap();
    assert!(
        manage(
            &store,
            &home,
            &json!({"action":"set_device","did":"b","aliases":["a"]})
        )
        .await
        .is_err()
    );
    manage(
        &store,
        &home,
        &json!({"action":"set_group","name":"常用灯","dids":["b"]}),
    )
    .await
    .unwrap();
    let after = manage(
        &store,
        &home,
        &json!({"action":"delete_group","name":"离线灯"}),
    )
    .await
    .unwrap();
    assert_eq!(
        after,
        json!({"devices":{},"groups":{"常用灯":{"dids":["b"]}}})
    );
}

#[tokio::test]
async fn reject_ambiguous_groups_and_empty_or_recursive_filters() {
    let tmp = tempdir().unwrap();
    let store = FileState::new(tmp.path().join("private"));
    let (hub, home) = Devices::inventory(Some(1));
    let before = manage(
        &store,
        &home,
        &json!({"action":"set_group","name":"Lights","dids":["b"]}),
    )
    .await
    .unwrap();
    for invalid in [
        json!({"name":"lights","dids":["a"]}),
        json!({"name":"收藏","dids":["a"]}),
        json!({"name":"FAVORITES","dids":["a"]}),
        json!({"name":"组","dids":["a","a"]}),
        json!({"name":"组","dids":[]}),
        json!({"name":"组"}),
        json!({"name":"组","filter":{}}),
        json!({"name":"组","filter":{"room":""}}),
        json!({"name":"组","filter":{"group":"Lights"}}),
        json!({"name":"组","filter":{"capability":"bogus:温度"}}),
        json!({"name":"组","filter":{"capability":"read:"}}),
        json!({"name":"组","filter":{"online":"false"}}),
        json!({"name":"组","filter":{"online":true},"dids":["a"]}),
    ] {
        let mut request = invalid;
        request["action"] = json!("set_group");
        assert!(manage(&store, &home, &request).await.is_err());
    }
    assert_eq!(load(&store, hub.id).await.unwrap(), before);
}

#[tokio::test]
async fn a_disconnected_peer_or_malformed_store_cannot_overwrite_private_settings() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("private");
    let store = FileState::new(root.clone());
    let (hub, home) = Devices::inventory(Some(1));
    let req = json!({"action":"set_device","did":"a","favorite":true});
    hub.disconnect_after_read.store(true, Ordering::Relaxed);
    assert!(matches!(
        manage(&store, &home, &req).await,
        Err(Error::Replaced)
    ));
    let file = root.join("device-preferences.json");
    assert!(!file.exists());
    hub.disconnect_after_read.store(false, Ordering::Relaxed);
    hub.connected.store(true, Ordering::Relaxed);
    manage(&store, &home, &req).await.unwrap();
    let mut doc: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    doc.as_object_mut().unwrap().values_mut().next().unwrap()["groups"] = Value::Null;
    fs::write(&file, doc.to_string()).unwrap();
    assert!(matches!(load(&store, hub.id).await, Err(Error::Storage(_))));
    assert!(matches!(
        manage(&store, &home, &req).await,
        Err(Error::Storage(_))
    ));
    assert_eq!(fs::read_to_string(file).unwrap(), doc.to_string());
}

#[tokio::test]
async fn preferences_do_not_collect_draft_locks_or_touch_the_writer_journal() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("private");
    let store = FileState::new(root.clone());
    let (_, home) = Devices::inventory(Some(1));
    let req = json!({"action":"set_device","did":"a","favorite":true});
    manage(&store, &home, &req).await.unwrap();
    let lock = root.join(format!("draft-{}.lock", uuid::Uuid::new_v4()));
    fs::write(&lock, []).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let reopened = FileState::new(root.clone());
    manage(&reopened, &home, &json!({"action":"list"}))
        .await
        .unwrap();
    manage(&reopened, &home, &req).await.unwrap();
    assert!(lock.exists());
    for name in [
        "graph-drafts.json",
        "graph-drafts.json.lock",
        "pending",
        "writer.lock",
    ] {
        assert!(!root.join(name).exists());
    }
}
