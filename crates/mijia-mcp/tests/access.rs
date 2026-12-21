//! Isolated loopback policies and account separation. No live gateway.
#[allow(dead_code)]
mod support;
use mijia_mcp::{
    Handler,
    client::{Client, Tools},
    http::{
        Options,
        access::{self, Grant, Policy},
        router,
    },
};
use mijia_service::control::{Address, DeviceGuard};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("access-test-{}", uuid::Uuid::new_v4()));
        #[cfg(unix)]
        let mut b = fs::DirBuilder::new();
        #[cfg(not(unix))]
        let b = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(&folder).unwrap();
        Self(folder)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(format!("{name}.grant.json"))
    }
    fn grant(&self, name: &str, policy: Value, expired: bool) -> String {
        let key = format!(
            "mg1.{name}.{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let p: Policy = serde_json::from_value(policy).unwrap();
        assert!(p.valid());
        let seconds = p.expires_in_days as u64 * 86400;
        let issued = access::now() - if expired { seconds + 1 } else { 0 };
        let grant = Grant {
            name: name.into(),
            digest: access::digest(key.as_bytes()),
            issued_at: issued,
            expires_at: issued + seconds,
            policy: p,
        };
        let mut o = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o
            .write(true)
            .create_new(true)
            .open(self.file(name))
            .unwrap();
        f.write_all(&serde_json::to_vec(&grant).unwrap()).unwrap();
        key
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn options(dir: &Path, rest: bool) -> Options {
    Options::parse(|k| match k {
        "MIJIA_ACCESS_DIR" => Some(dir.to_str().unwrap().into()),
        "MIJIA_LOCAL_API" if rest => Some("1".into()),
        "MCP_AUTH_TOKEN" => Some("test-owner".into()),
        _ => None,
    })
    .unwrap()
}

#[test]
fn policies_require_explicit_finite_rights() {
    for raw in [
        json!({"permissions":[],"expiresInDays":1}),
        json!({"permissions":["control"],"expiresInDays":2}),
        json!({"permissions":["read","manage"],"rooms":["A"],"expiresInDays":30}),
        json!({"permissions":["read","rules"],"devices":["one"],"expiresInDays":1}),
        json!({"permissions":["read"],"expiresInDays":366}),
        json!({"permissions":["read"],"expiresInDays":0}),
        json!({"permissions":["read","preview"],"properties":["2/1,3"],"expiresInDays":1}),
        json!({"permissions":["read","preview"],"properties":["2/0"],"expiresInDays":1}),
        json!({"permissions":["read","preview"],"properties":["2/1"],"expiryInDays":1}),
    ] {
        assert!(!serde_json::from_value::<Policy>(raw).is_ok_and(|p| p.valid()))
    }
    for s in [
        "../x",
        "trailing.",
        ".",
        "owner",
        "nul",
        "X",
        "test-a b",
        "COM1",
    ] {
        assert!(!access::valid_name(s));
    }
    assert!(Options::parse(|k| (k == "MIJIA_LOCAL_API").then(|| "1".into())).is_err());
    assert!(Options::parse(|k| (k == "MIJIA_ACCESS_DIR").then(|| "relative".into())).is_err());
}
#[test]
fn room_device_property_all_apply_at_the_final_address() {
    let p:Policy=serde_json::from_value(json!({"permissions":["read","control"],"rooms":["A"],"devices":["one"],"properties":["2/1"],"expiresInDays":1})).unwrap();
    for (d, r, s, i, ok) in [
        ("one", "A", 2, 1, true),
        ("two", "A", 2, 1, false),
        ("one", "B", 2, 1, false),
        ("one", "A", 2, 2, false),
        ("one", "A", 3, 1, false),
    ] {
        assert_eq!(
            p.allows_device(
                &json!({"did":d,"roomName":r}),
                &Address::Property {
                    did: d.into(),
                    siid: s,
                    piid: i
                }
            ),
            ok
        )
    }
    assert!(!p.allows_device(
        &json!({"did":"one","roomName":"A"}),
        &Address::Action {
            did: "one".into(),
            siid: 2,
            aiid: 1
        }
    ));
}
#[tokio::test]
async fn optional_rest_never_exposes_unfiltered_data_or_cross_client_sessions() {
    let dir = Sandbox::new();
    let policy = json!({"permissions":["read"],"expiresInDays":2,"rooms":["other"]});
    let scoped = dir.grant("limited", policy.clone(), false);
    let expired = dir.grant("expired", policy, true);
    let (ops, _) = support::isolated(true);
    assert!(
        ops.invoke("mijia_auth", json!({"passcode":"0".repeat(6)}))
            .await
            .is_error
            != Some(true)
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = router(
        Handler::with_operations(ops).unwrap(),
        options(&dir.0, true),
        CancellationToken::new(),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    for (auth, status) in [
        ("test-owner", 200),
        ("", 401),
        (&expired, 401),
        (&scoped, 200),
    ] {
        let res = http
            .get(format!("{base}/api/v1/devices"))
            .bearer_auth(auth)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), status);
        if status == 200 {
            let v: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
            assert_eq!(v["count"], usize::from(auth == "test-owner"));
            assert!(!v.to_string().contains("lamp"));
        }
    }
    let denied = http
        .get(format!("{base}/api/v1/events"))
        .bearer_auth(&scoped)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status().as_u16(), 403);
    let init=http.post(format!("{base}/mcp")).bearer_auth("test-owner")
        .header("accept","application/json, text/event-stream")
        .header("content-type","application/json")
        .body(json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}).to_string())
        .send().await.unwrap();
    assert_eq!(init.status(), 200);
    let id = init.headers()["mcp-session-id"].clone();
    let bad = http
        .get(format!("{base}/mcp"))
        .bearer_auth(&scoped)
        .header("accept", "text/event-stream")
        .header("mcp-session-id", id)
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 404);
    task.abort()
}

#[tokio::test]
async fn delegated_calls_obey_grants_lite_rotations_and_revocation() {
    let dir = Sandbox::new();
    let reader = dir.grant(
        "reader",
        json!({"permissions":["read"],"expiresInDays":5}),
        false,
    );
    let editor = dir.grant(
        "editor",
        json!({"permissions":["read","preview"],"expiresInDays":3}),
        false,
    );
    let policy = json!({"permissions":["read","preview","control"],"expiresInDays":2,"devices":["lamp"],"rooms":["卧室"],"properties":["2/1"]});
    let scoped = dir.grant("desk", policy.clone(), false);
    let (ops, peer) = support::isolated(true);
    assert!(
        ops.invoke("mijia_auth", json!({"passcode":"0".repeat(6)}))
            .await
            .is_error
            != Some(true)
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(
        Handler::with_operations(ops).unwrap(),
        options(&dir.0, false),
        CancellationToken::new(),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let r = Client::connect(&base, Some(reader.clone())).await.unwrap();
    assert!(
        r.call("mijia_status", json!({"verify":true}))
            .await
            .unwrap()["responsive"]
            == true
    );
    let args = json!({"name":"PRIVATE-TEXT","nodes":[mijia_rules::nodes::lookup("onLoad").unwrap().template("init")]});
    let mut dry = args.clone();
    dry["dryRun"] = json!(true);
    assert!(r.call("mijia_create_graph", dry.clone()).await.is_err());
    assert!(
        r.call("mijia_call_api", json!({"method":"getDevList","params":{}}))
            .await
            .is_err()
    );
    r.close().await;
    let e = Client::connect(&base, Some(editor.clone())).await.unwrap();
    assert_eq!(
        e.call("mijia_create_graph", dry.clone()).await.unwrap()["dryRun"],
        true
    );
    assert!(e.call("mijia_create_graph", args).await.is_err());
    e.close().await;
    let lite = Client::connect(&format!("{base}/lite"), Some(editor))
        .await
        .unwrap();
    assert!(lite.call("mijia_create_graph", dry).await.is_err());
    lite.close().await;
    let limited = Client::connect(&base, Some(scoped.clone())).await.unwrap();
    let devices = limited
        .call("mijia_get_devices", json!({"response_format":"json"}))
        .await
        .unwrap();
    assert_eq!(devices["count"], 1);
    assert!(
        limited
            .call(
                "mijia_get_properties",
                json!({"device":"lamp","properties":["2/1"]})
            )
            .await
            .is_ok()
    );
    let history = limited
        .call(
            "mijia_get_history",
            json!({"did":"lamp","siid":2,"piid":1,"limit":1}),
        )
        .await
        .unwrap();
    assert_eq!(history["did"], "lamp");
    for (name, args) in [
        ("mijia_get_history", json!({"did":"lamp"})),
        ("mijia_get_history", json!({"did":"lamp","siid":2,"piid":2})),
        ("mijia_status", json!({"section":"events"})),
        ("mijia_status", json!({"section":"health"})),
        ("mijia_get_graphs", json!({})),
        (
            "mijia_get_properties",
            json!({"device":"lamp","properties":["2/2"]}),
        ),
        (
            "mijia_control",
            json!({"items":[{"device":"lamp","property":"brightness","value":20}],"execute":true}),
        ),
        (
            "mijia_control",
            json!({"items":[{"device":"notallowed","property":"2/1","value":true}],"execute":true}),
        ),
        (
            "mijia_control",
            json!({"bridge":{"op":"refresh","name":"Test"},"execute":true}),
        ),
        (
            "mijia_call_api",
            json!({"method":"getVarScopeList","params":{}}),
        ),
    ] {
        assert!(limited.call(name, args).await.is_err(), "{name}");
    }
    fs::remove_file(dir.file("desk")).unwrap();
    assert!(limited.call("mijia_status", json!({})).await.is_err());
    limited.close().await;
    let next = dir.grant("desk", policy, false);
    assert!(Client::connect(&base, Some(scoped.clone())).await.is_err());
    let resumed = Client::connect(&base, Some(next)).await.unwrap();
    assert!(resumed.call("mijia_status", json!({})).await.is_ok());
    resumed.close().await;
    assert!(peer.writes().is_empty());
    let audit = access::audit_tail(&dir.0, 100).unwrap();
    assert!(
        audit
            .iter()
            .any(|v| v["status"] == "denied" && v["client"] == "reader")
    );
    let raw = fs::read_to_string(dir.0.join("audit.jsonl")).unwrap();
    for forbidden in [
        reader.as_str(),
        scoped.as_str(),
        "PRIVATE-TEXT",
        "lamp",
        "卧室",
    ] {
        assert!(!raw.contains(forbidden))
    }
    task.abort()
}

#[tokio::test]
async fn existing_editors_can_edit_but_need_explicit_deletion_and_reasons() {
    let dir = Sandbox::new();
    let editor = dir.grant(
        "editor",
        json!({"permissions":["read","rules"],"expiresInDays":5}),
        false,
    );
    let delete = dir.grant(
        "cleanup",
        json!({"permissions":["read","rules","delete"],"expiresInDays":5,"requireReason":true}),
        false,
    );
    let (ops, peer) = support::isolated(true);
    assert_ne!(
        ops.invoke("mijia_auth", json!({"passcode":"0".repeat(6)}))
            .await
            .is_error,
        Some(true)
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = router(
        Handler::with_operations(ops).unwrap(),
        options(&dir.0, false),
        CancellationToken::new(),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let e = Client::connect(&base, Some(editor)).await.unwrap();
    let current = e
        .call("mijia_get_graph", json!({"id":"demo"}))
        .await
        .unwrap();
    let remove = json!({"id":"demo","baseHash":current["hash"]});
    let mut dry = remove.clone();
    dry["dryRun"] = json!(true);
    assert_eq!(
        e.call("mijia_delete_graph", dry).await.unwrap()["dryRun"],
        true
    );
    assert!(e.call("mijia_delete_graph", remove.clone()).await.is_err());
    assert!(peer.writes().is_empty());
    let create = json!({"name":"private-title","enable":false,"nodes":[mijia_rules::nodes::lookup("onLoad").unwrap().template("init")]});
    e.call("mijia_create_graph", create).await.unwrap();
    e.close().await;
    let prior = peer.writes().len();
    assert!(prior > 0);
    let d = Client::connect(&base, Some(delete)).await.unwrap();
    assert!(d.call("mijia_delete_graph", remove.clone()).await.is_err());
    assert_eq!(prior, peer.writes().len());
    let d = d.with_reason("cleanup".into()).unwrap();
    d.call("mijia_delete_graph", remove).await.unwrap();
    d.close().await;
    assert_eq!(peer.writes().len(), prior + 1);
    let audit = access::client_audit(&dir.0, 2, Some("cleanup")).unwrap();
    assert_eq!(audit[0]["reason"], "cleanup");
    assert_eq!(audit[1]["status"], "started");
    assert_eq!(audit[0]["operationId"], audit[1]["operationId"]);
    assert_eq!(audit[0]["operationId"].as_str().unwrap().len(), 32);
    assert!(!access::reason_code("raw private comment"));
    assert!(
        !fs::read_to_string(dir.0.join("audit.jsonl"))
            .unwrap()
            .contains("private-title")
    );
    task.abort();
}

struct Rings;
impl mijia_service::telemetry::Reader for Rings {
    fn identity(&self) -> mijia_service::ports::HubIdentity {
        mijia_service::ports::HubIdentity([7; 32])
    }
    fn native_hub(&self) -> bool {
        true
    }
    fn fetch(&self, request: Value) -> mijia_service::ports::Operation<'_, Value> {
        Box::pin(async move {
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis();
            let signal = request["op"] == "signals";
            let items = if signal {
                json!([{"source":"hub_signal","transport":"native_mips","observedAt":at,"did":"lamp","siid":2,"eiid":1,"arguments":["PRIVATE"]}])
            } else {
                json!([
                    {"source":"hub_event","transport":"native_mips","observedAt":at,"did":"lamp","siid":2,"piid":1,"value":"PRIVATE"},
                    {"source":"hub_event","transport":"native_mips","observedAt":at,"did":"lamp","siid":2,"piid":2,"value":123},
                    {"source":"hub_event","transport":"native_mips","observedAt":at,"did":"foreign","siid":2,"piid":1},
                    {"source":"ha_cache","transport":"native_mips","observedAt":at,"did":"lamp","siid":2,"piid":1,"value":1,"stale":true}
                ])
            };
            let tag = if signal { "s123.1" } else { "123.1" };
            Ok(json!({"items":items,"cursor":tag,"gap":request["cursor"]==tag}))
        })
    }
}
async fn frame(response: &mut reqwest::Response) -> (String, Value) {
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut bytes = vec![];
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(chunk) = response.chunk().await.unwrap() {
            bytes.extend_from_slice(&chunk);
            if bytes.windows(2).any(|s| s == b"\n\n") {
                break;
            }
        }
    })
    .await
    .unwrap();
    let s = std::str::from_utf8(&bytes).unwrap();
    for private in [
        "lamp",
        "卧室",
        "PRIVATE",
        "123.1",
        "value",
        "arguments",
        "foreign",
    ] {
        assert!(!s.contains(private))
    }
    let key = |prefix: &str| {
        s.lines()
            .find_map(|l| l.strip_prefix(prefix))
            .unwrap()
            .trim()
    };
    assert_eq!(key("event:"), "changes");
    (
        key("id:").into(),
        serde_json::from_str(key("data:")).unwrap(),
    )
}

#[tokio::test]
async fn native_sse_is_filtered_resumable_redacted_and_revocable() {
    let dir = Sandbox::new();
    let auth=dir.grant("events",json!({"permissions":["read","events"],"expiresInDays":3,"rooms":["卧室"],"properties":["2/1"],"devices":["lamp"]}),false);
    let old = dir.grant(
        "reader",
        json!({"permissions":["read"],"expiresInDays":3}),
        false,
    );
    let (ops, peer) = support::isolated(true);
    let ops = std::sync::Arc::new(
        std::sync::Arc::try_unwrap(ops)
            .ok()
            .unwrap()
            .with_reader(Some(std::sync::Arc::new(Rings))),
    );
    assert_ne!(
        ops.invoke("mijia_auth", json!({"passcode":"0".repeat(6)}))
            .await
            .is_error,
        Some(true)
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/v1/events/stream",
        listener.local_addr().unwrap()
    );
    let app = router(
        Handler::with_operations(ops).unwrap(),
        options(&dir.0, true),
        CancellationToken::new(),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let device = &access::digest(b"lamp")[..16];
    let room = &access::digest("room:卧室".as_bytes())[..16];
    let url = format!("{base}?device={device}&room={room}&property=2%2F1");
    let request = |token: &str| client.get(&url).bearer_auth(token);
    assert_eq!(request(&old).send().await.unwrap().status(), 403);
    assert_eq!(
        request(&auth)
            .header("origin", "http://example.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    for param in [
        "token=private",
        "room=a",
        "device=lamp",
        "property=1/0",
        "property=1/1&property=2/2",
        "cursor=0",
    ] {
        assert_eq!(
            client
                .get(format!("{base}?{param}"))
                .bearer_auth(&auth)
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
    }
    let (id, first) = frame(&mut request(&auth).send().await.unwrap()).await;
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["items"][0]["device"], device);
    assert_eq!(first["gap"], false);
    assert_eq!(
        request("test-owner")
            .header("last-event-id", &id)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let (_, continued) = frame(
        &mut request(&auth)
            .header("last-event-id", &id)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(continued["gap"], true);
    let (_, unfiltered) = frame(
        &mut client
            .get(&base)
            .bearer_auth("test-owner")
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(unfiltered["items"].as_array().unwrap().len(), 3);
    let (_, scoped) = frame(&mut client.get(&base).bearer_auth(&auth).send().await.unwrap()).await;
    assert_eq!(scoped["items"].as_array().unwrap().len(), 1);
    let (_, reset) = frame(
        &mut client
            .get(format!("{base}?cursor={}", "0".repeat(32)))
            .bearer_auth(&auth)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(reset["gap"], true);
    peer.replace_devices(json!({"devList":{"lamp":{"roomName":"other","name":"lamp"}}}));
    let mut ongoing = request(&auth).send().await.unwrap();
    let (_, changed) = frame(&mut ongoing).await;
    assert_eq!(changed["items"], json!([]));
    fs::remove_file(dir.file("events")).unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(6), ongoing.chunk())
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
    assert_eq!(request(&auth).send().await.unwrap().status(), 401);
    assert!(peer.writes().is_empty());
    task.abort()
}
