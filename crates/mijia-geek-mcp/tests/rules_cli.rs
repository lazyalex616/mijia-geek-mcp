//! Operator/CI-only process test. Exercise the real HTTP client against a
//! stateless loopback MCP peer with scripted replies and no gateway adapter.
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_mijia-geek-mcp");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const FILE: &str = "rules with spaces/demo.rule";
const FIXTURE: &str = include_str!("../../../tests/fixtures/rules/demo.rule");
const LIMIT: Duration = Duration::from_secs(20);

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

// One bounded HTTP/1.1 POST per connection. No session ID, SSE or redirects.
fn request(socket: &mut TcpStream) -> Value {
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut input = BufReader::new(socket.take(64 * 1024));
    let mut line = String::new();
    input.read_line(&mut line).unwrap();
    assert_eq!(line, "POST /mcp HTTP/1.1\r\n");
    let mut authorized = false;
    let mut length = None;
    loop {
        line.clear();
        assert_ne!(input.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.split_once(':').unwrap();
        if key.eq_ignore_ascii_case("authorization") {
            authorized = value.trim() == "Bearer cli-fixture-only";
        }
        if key.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    assert!(authorized);
    let size = length.unwrap();
    assert!(size <= 32 * 1024);
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

type Exchange<'a> = (&'a str, Value, Value);

fn respond(mut socket: TcpStream, step: usize, expected: &Exchange<'_>) {
    let frame = request(&mut socket);
    assert_eq!(frame["jsonrpc"], "2.0");
    let result = match step {
        0 => {
            assert_eq!(frame["method"], "initialize");
            let params = &frame["params"];
            assert_eq!(params["protocolVersion"], "2025-06-18");
            assert_eq!(params["clientInfo"]["name"], "mijia-geek-rules");
            assert_eq!(params["clientInfo"]["version"], VERSION);
            json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},
                "serverInfo":{"name":"mijia-geek","version":"fixture"}})
        }
        1 => {
            assert_eq!(frame["method"], "notifications/initialized");
            write!(
                socket,
                "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            return;
        }
        _ => {
            assert_eq!(frame["method"], "tools/call");
            assert_eq!(frame["params"]["name"], expected.0);
            assert_eq!(frame["params"]["arguments"], expected.1);
            expected.2.clone()
        }
    };
    let body = json!({"jsonrpc":"2.0","id":frame["id"],"result":result}).to_string();
    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

struct Fixture {
    listener: TcpListener,
    root: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        Self {
            listener,
            root: tempfile::tempdir().unwrap(),
        }
    }

    fn run(&self, args: &[&str], expected: Option<Exchange<'_>>, success: bool) -> String {
        self.run_sequence(args, expected.into_iter().collect(), success)
    }

    fn run_sequence(&self, args: &[&str], expected: Vec<Exchange<'_>>, success: bool) -> String {
        let root = self.root.path();
        let address = self.listener.local_addr().unwrap();
        let mut command = Command::new(BIN);
        command
            .args(args)
            .current_dir(root)
            .env_clear()
            .env("OH_MY_SAGE_URL", format!("http://{address}/mcp"))
            .env("OH_MY_SAGE_STATE_DIR", root.join("state"))
            .env("OH_MY_SAGE_TOKEN", "cli-fixture-only")
            .env("NO_PROXY", "*")
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("LOCALAPPDATA", root)
            .env("TEMP", root)
            .env("TMP", root)
            .env("TMPDIR", root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        command.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
        let mut child = Running(command.spawn().unwrap());
        let deadline = Instant::now() + LIMIT;
        let mut step = 0usize;
        let status = loop {
            assert!(Instant::now() < deadline, "CLI timeout: {args:?}");
            match self.listener.accept() {
                Ok((socket, peer)) => {
                    assert!(peer.ip().is_loopback());
                    respond(
                        socket,
                        step,
                        expected
                            .get(step.saturating_sub(2))
                            .expect("unexpected network request or retried write"),
                    );
                    step += 1;
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    if let Some(status) = child.0.try_wait().unwrap() {
                        break status;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("loopback accept: {error}"),
            }
        };
        let mut out = String::new();
        let mut err = String::new();
        child
            .0
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        child
            .0
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut err)
            .unwrap();
        assert!(!out.contains("cli-fixture-only") && !err.contains("cli-fixture-only"));
        assert_eq!(status.success(), success, "{args:?}: {err}");
        assert_eq!(
            step,
            if expected.is_empty() {
                0
            } else {
                2 + expected.len()
            },
            "{args:?}: {err}"
        );
        if success { out } else { err }
    }
}

fn structured(data: Value) -> Value {
    // The display text is deliberately not JSON.
    json!({"content":[{"type":"text","text":"display only"}],"structuredContent":data})
}

#[test]
fn help_version_and_session_controls_do_not_contact_the_server() {
    let fixture = Fixture::new();
    assert_eq!(fixture.run(&["--version"], None, true).trim(), VERSION);
    assert!(fixture.run(&["--help"], None, true).contains("rules push"));
    for name in ["mijia_auth", "mijia_disconnect"] {
        assert!(
            fixture
                .run(&["rules", "call", name], None, false)
                .contains(name)
        );
    }
}

#[test]
fn discover_commands_and_schemas_without_opening_the_network_or_a_scene() {
    let f = Fixture::new();
    let local = |args: &[&str]| serde_json::from_str::<Value>(&f.run(args, None, true)).unwrap();
    let page = local(&["list", "--offset", "1", "--limit", "2"]);
    assert_eq!(page["commands"].as_array().unwrap().len(), 2);
    assert_eq!(page["nextOffset"], 3);
    let help = local(&["help", "ac", "--json"]);
    assert_eq!(
        help["writeRequired"],
        json!(["device", "property", "value"])
    );
    assert_eq!(help["requiresExecute"], true);
    assert_eq!(help["previewByDefault"], true);
    assert_eq!(
        local(&[
            "ac",
            "Studio",
            "power",
            "on",
            "--execute",
            "--help",
            "--json"
        ]),
        help
    );
    let help = local(&["scene", "missing", "--execute", "--json", "--help"]);
    assert_eq!(help["required"], json!(["name"]));
    let help = local(&["rules", "push", "secret.rule", "--json", "--help"]);
    assert_eq!(help["risk"], "rule-write");
    assert_eq!(help["previewByDefault"], false);
    let schema = local(&["schema", "mijia_climate", "--json"]);
    assert_eq!(schema["name"], "mijia_climate");
    assert_eq!(
        schema["inputSchema"]["properties"]["execute"]["default"],
        false
    );
    for args in [
        &["list", "--limit", "0", "--json"][..],
        &["list", "--offset", "-1", "--json"],
        &["schema", "private-fixture-name", "--json"],
        &["ac", "Studio", "mode", "auto", "--json"],
        &["ac", "Studio", "--execute", "--json"],
        &["devices", "--fields", "bad", "--json"],
    ] {
        let err = f.run(args, None, false);
        assert!(!err.contains("private-fixture-name"));
        let data = serde_json::from_str::<Value>(&err).unwrap();
        assert_eq!(data["error"]["code"], "invalid_arguments");
        assert!(data["error"]["hint"].is_string());
    }
}

#[test]
fn ac_uses_one_explicit_local_request_and_machine_errors_hide_remote_details() {
    let f = Fixture::new();
    for execute in [false, true] {
        let mut args = vec!["ac", "Studio", "模式", "制冷", "--json"];
        if execute {
            args.push("--execute")
        }
        let status = if execute { "verified" } else { "preview" };
        let data = json!({"route":"vrf_lan","localOnly":true,"execute":execute,"complete":true,
            "transport":"native_miio","count":1,"devices":[{"name":"Studio","online":true,"roomTemperature":19,
             "transport":"native_miio","deviceKey":"a".repeat(32)}],
            "change":{"device":"Studio","property":"mode","value":0,"status":status,
            "actual":0,"deviceKey":"a".repeat(32),"transport":"native_miio","readbackTransport":"native_miio"}});
        let result = f.run(
            &args,
            Some((
                "mijia_climate",
                json!({"device":"Studio","property":"mode","value":0,"execute":execute}),
                structured(data.clone()),
            )),
            true,
        );
        assert_eq!(serde_json::from_str::<Value>(&result).unwrap(), data);
    }
    let err = f.run(
        &["ac", "--json"],
        Some((
            "mijia_climate",
            json!({}),
            json!({
        "isError":true,"content":[{"type":"text","text":"private-fixture-text"}]}),
        )),
        false,
    );
    assert!(!err.contains("private-fixture-text"));
    assert_eq!(
        serde_json::from_str::<Value>(&err).unwrap()["error"]["code"],
        "rejected"
    );
}

#[test]
fn local_ac_preset_pins_named_units_and_does_not_store_execute() {
    let f = Fixture::new();
    let key = "a".repeat(32);
    let args = json!({"steps":[{"device":"West","property":"mode","value":0},{"device":"West","property":"temperature","value":24}],"execute":false});
    let reply = json!({"route":"vrf_lan","localOnly":true,"execute":false,"complete":true,"count":1,"transport":"native_miio",
    "devices":[{"name":"West空调","online":true,"transport":"native_miio","deviceKey":key}],
    "changes":[
        {"device":"West空调","property":"mode","value":0,"status":"preview","transport":"native_miio","deviceKey":key},
        {"device":"West空调","property":"temperature","value":24,"status":"preview","transport":"native_miio","deviceKey":key}
    ]});
    let out = f.run(
        &[
            "ac", "preset", "save", "Quiet", "West", "制冷", "24", "--json",
        ],
        Some(("mijia_climate", args, structured(reply.clone()))),
        true,
    );
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["saved"],
        "Quiet"
    );
    let list = f.run(&["ac", "preset", "list", "--json"], None, true);
    assert_eq!(
        serde_json::from_str::<Value>(&list).unwrap()["presets"],
        json!(["Quiet"])
    );
    let pinned = json!([
        {"device":"West空调","deviceKey":key,"property":"mode","value":0},
        {"device":"West空调","deviceKey":key,"property":"temperature","value":24}
    ]);
    let path = f.root.path().join("state/scenes/vrf-Quiet.json");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
        pinned
    );
    f.run(
        &["ac", "preset", "Quiet", "--json"],
        Some((
            "mijia_climate",
            json!({"steps":pinned,"execute":false}),
            structured(reply),
        )),
        true,
    );
    for invalid in [
        json!([{"device":"West空调","property":"temperature","value":24}]),
        json!([{"device":"West空调","deviceKey":key,"property":"temperature","value":24,"execute":true}]),
    ] {
        fs::write(&path, invalid.to_string()).unwrap();
        f.run(
            &["ac", "preset", "Quiet", "--execute", "--json"],
            None,
            false,
        );
    }
}

#[test]
fn local_scene_pins_addresses_and_does_not_import_execution_from_a_file() {
    let fixture = Fixture::new();
    let root = fixture.root.path();
    let item = json!({"device":"Desk","property":"brightness","value":25});
    let preview = json!({"device":"Desk","did":"lamp","property":"brightness","siid":2,"piid":3,"status":"preview","value":25});
    fs::write(root.join("reading.json"), json!([item]).to_string()).unwrap();
    let out=fixture.run(&["scene","save","Reading","reading.json"],Some((
        "mijia_control",json!({"items":[item],"scene":"Reading","execute":false}),
        structured(json!({"scene":"Reading","localOnly":true,"complete":true,"execute":false,"items":[preview]}))
    )),true);
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["saved"], true);
    assert_eq!(
        serde_json::from_str::<Value>(&fixture.run(&["scene", "list"], None, true)).unwrap(),
        json!({"scenes":["Reading"]})
    );
    let address = json!({"device":"did:lamp","property":"2/3","value":25});
    let local = root.join("state/scenes/scene-Reading.json");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&local).unwrap()).unwrap(),
        json!([address])
    );
    for execute in [false, true] {
        let mut args = vec!["scene", "Reading"];
        if execute {
            args.push("--execute")
        }
        let status = if execute { "verified" } else { "preview" };
        let result = json!({"scene":"Reading","execute":execute,"localOnly":true,"complete":true,
            "items":[{"did":"lamp","property":"2/3","status":status,"siid":2,"piid":3}]});
        let actual = fixture.run(
            &args,
            Some((
                "mijia_control",
                json!({"items":[address],"scene":"Reading","execute":execute}),
                structured(result.clone()),
            )),
            true,
        );
        assert_eq!(serde_json::from_str::<Value>(&actual).unwrap(), result);
    }
    fs::write(&local, json!([item]).to_string()).unwrap();
    fixture.run(&["scene", "Reading", "--execute"], None, false);
    fs::write(
        &local,
        json!({"items":[address],"execute":true}).to_string(),
    )
    .unwrap();
    fixture.run(&["scene", "Reading"], None, false);
}

#[test]
fn light_filter_uses_the_selected_service_and_surfaces_unavailable_readings() {
    let fixture = Fixture::new();
    let result = json!({"count":2,"complete":false,"summary":{},"diagnostics":{},"readAt":1,
        "devices":[{"name":"Desk","online":true,"properties":[{"serviceName":"light","name":"on","value":true,"stale":false,"source":"hub"}]},
            {"name":"Desk2","online":false,"properties":[{"error":"offline"}]}]});
    let output = fixture.run(
        &["lights", "--on", "--room", "Studio", "--fresh"],
        Some((
            "mijia_get_properties",
            json!({"category":"light","properties":["light/on"],"room":"Studio","maxAgeSeconds":0}),
            structured(result),
        )),
        true,
    );
    let compact: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(compact["on"], json!(["Desk"]));
    assert_eq!(compact["unknown"][0]["name"], "Desk2");
    assert_eq!(compact["complete"], false);
}

#[test]
fn real_cli_uses_structured_http_replies_and_chains_confirmed_revisions() {
    let fixture = Fixture::new();
    let file = fixture.root.path().join(FILE);
    let base = "eff114b7f6403aad";
    let layout = "9631aae30524fd11";
    let status = json!({"connected":false,"responsive":false});
    let output = fixture.run(
        &["rules", "call", "mijia_status", r#"{"verify":true}"#],
        Some((
            "mijia_status",
            json!({"verify":true}),
            structured(status.clone()),
        )),
        true,
    );
    assert_eq!(serde_json::from_str::<Value>(&output).unwrap(), status);
    let graph = json!({"id":"demo","name":"Morning","enable":true,"hash":base,
        "layoutHash":layout,"text":"a onLoad"});
    fixture.run(
        &["rules", "pull", "demo", "--dir", "rules with spaces"],
        Some((
            "mijia_get_graph",
            json!({"id":"demo","format":"text"}),
            structured(graph.clone()),
        )),
        true,
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), FIXTURE);
    let output = fixture.run(
        &["rules", "status", "--dir", "rules with spaces"],
        Some((
            "mijia_get_graph",
            json!({"id":"demo","format":"text"}),
            structured(graph),
        )),
        true,
    );
    assert!(output.starts_with("unchanged "));

    let edited = format!("{FIXTURE}b delay 1s\n");
    fs::write(&file, &edited).unwrap();
    let put = "mijia_put_graph_text";
    let mut args = json!({"id":"demo","baseHash":base,"baseLayoutHash":layout,
        "text":"a onLoad\nb delay 1s","dryRun":true});
    let preview = json!({"graphId":"demo","message":"preview","hash":"1111111111111111",
        "layoutHash":"2222222222222222","warnings":["preview warning"]});
    let output = fixture.run(
        &["rules", "push", FILE, "--dry-run"],
        Some((put, args.clone(), structured(preview))),
        true,
    );
    assert!(output.contains("preview warning"));
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    let hub: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/hub/scenarios.json")).unwrap();
    let mut original = hub["graphs"]["demo"].clone();
    let verify = (
        "mijia_status",
        json!({"verify":true}),
        structured(json!({"connected":true,"responsive":true,"hubKey":"a".repeat(64)})),
    );
    for (id, appended) in [("b", "c delay 2s"), ("c", "d delay 3s")] {
        let prior = structured(
            json!({"hash":args["baseHash"],"layoutHash":args["baseLayoutHash"],"graph":original,"hubKey":"a".repeat(64)}),
        );
        original["nodes"]
            .as_array_mut()
            .unwrap()
            .push(mijia_rules::nodes::lookup("delay").unwrap().template(id));
        let rev =
            mijia_rules::revision::Revisions::of(original["nodes"].as_array().unwrap()).unwrap();
        let (hash, pos) = (rev.hash.as_str(), rev.layout_hash.as_str());
        let saved = json!({"graphId":"demo","message":"saved","hash":hash,"layoutHash":pos,
            "text":args["text"],"hubKey":"a".repeat(64)});
        let mut write = args.clone();
        write["dryRun"] = json!(false);
        fixture.run_sequence(
            &["rules", "push", FILE],
            vec![
                (
                    put,
                    args.clone(),
                    structured(
                        json!({"graphId":"demo","message":"preview","hash":hash,"layoutHash":pos,"dryRun":true,"hubKey":"a".repeat(64)}),
                    ),
                ),
                verify.clone(),
                (
                    "mijia_get_graph",
                    json!({"id":"demo","detail":"full","format":"json"}),
                    prior,
                ),
                verify.clone(),
                (put, write, structured(saved)),
                ("mijia_get_graph",json!({"id":"demo","detail":"full","format":"json"}),
                structured(json!({"hash":hash,"layoutHash":pos,"graph":original,"hubKey":"a".repeat(64)}))),
            ],
            true,
        );
        let current = fs::read_to_string(&file).unwrap();
        assert!(current.contains(&format!("# base: {hash}\n# layout: {pos}\n")));
        assert!(current.ends_with(&format!("{}\n", args["text"].as_str().unwrap())));
        args["baseHash"] = json!(hash);
        args["baseLayoutHash"] = json!(pos);
        args["text"] = json!(format!("{}\n{appended}", args["text"].as_str().unwrap()));
        fs::write(&file, format!("{current}{appended}\n")).unwrap();
    }
    let versions: Value = serde_json::from_str(&fixture.run(
        &["rules", "history", "demo", "--dir", "rules with spaces"],
        None,
        true,
    ))
    .unwrap();
    assert_eq!(versions["versions"].as_array().unwrap().len(), 2);
    let diff = fixture.run(
        &[
            "rules",
            "diff",
            versions["versions"][1]["path"].as_str().unwrap(),
            versions["versions"][0]["path"].as_str().unwrap(),
        ],
        None,
        true,
    );
    assert!(diff.contains("added"));
    let before = fs::read(&file).unwrap();
    let rejected = json!({"isError":true,"content":[{"type":"text","text":"stale baseHash"}]});
    let failure = fixture.run(&["rules", "push", FILE], Some((put, args, rejected)), false);
    assert!(failure.contains("stale baseHash"));
    assert_eq!(fs::read(file).unwrap(), before);
}
