use super::wire::Ports;
use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, UdpSocket},
    time::{Duration, timeout},
};

fn configuration() -> Value {
    json!({"lights":[{"name":"Desk","host":"192.168.1.33","id":"0x000000000000abcd","model":"mono"}]})
}

#[test]
fn configuration_and_cli_require_exact_authorization() {
    assert!(!local_path(Path::new("lights.json")));
    #[cfg(windows)]
    {
        assert!(!local_path(Path::new(
            r"\\untrusted.invalid\share\lights.json"
        )));
        assert!(local_path(Path::new(r"C:\fixture\lights.json")));
    }
    let c = configuration();
    let parse_cfg = |v: &Value| config(v.to_string().as_bytes());
    assert!(!parse_cfg(&c).unwrap().lights[0].control);
    let mut duplicate = c.clone();
    duplicate["lights"]
        .as_array_mut()
        .unwrap()
        .push(c["lights"][0].clone());
    assert!(parse_cfg(&duplicate).is_err());
    for (k, v) in [
        ("host", "127.0.0.1"),
        ("host", "203.0.113.1"),
        ("host", "192.168.1.255"),
        ("host", "lamp.local"),
        ("name", "../desk"),
        ("id", "0x00"),
        ("id", "0x0000000000000000"),
        ("model", ""),
        ("port", "55443"),
        ("method", "toggle"),
    ] {
        let mut d = c.clone();
        d["lights"][0][k] = json!(v);
        assert!(parse_cfg(&d).is_err(), "{k}")
    }
    let check = |args: &str| {
        let input = args
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        parse(&input).map(|r| matches!(r, Request::Set { execute: true, .. }))
    };
    assert!(!check("check Desk --json").unwrap());
    assert!(!check("list").unwrap());
    assert!(!check("set Desk on").unwrap());
    assert!(check("set Desk off --execute").unwrap());
    for args in [
        "list --execute",
        "check Desk --dry-run",
        "set Desk toggle --execute",
        "set Desk on --execute --execute",
        "set Desk off --dry-run --execute",
        "check 192.168.1.8",
        "--host",
    ] {
        assert!(check(args).is_err(), "{args}")
    }
}
#[test]
fn local_list_cannot_trigger_network_or_dump_pins() {
    let t = tempfile::tempdir().unwrap();
    let f = t.path().join("lights.json");
    std::fs::write(&f, configuration().to_string()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap()
    }
    let raw = read_private(&f).unwrap();
    let owner = reserve(&f).unwrap();
    assert!(reserve(&f).is_err());
    assert!(still_granted(Some(&owner), &f, &raw));
    drop(owner);
    let report = handle(Request::List, &f).unwrap();
    assert_eq!(report["count"], 1);
    assert_eq!(report["inspected"], false);
    for secret in ["192.168.", "0x0000"] {
        assert!(!report.to_string().contains(secret))
    }
    assert!(matches!(
        handle(
            Request::Set {
                target: "Desk",
                on: true,
                execute: true
            },
            &f
        ),
        Err(Error::NotSent(_))
    ));
    assert!(handle(Request::Check("missing"), &f).is_err());
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Read,
    Noop,
    Revoked,
    Preview,
    Verified,
    Mismatch,
    Lost,
    Different,
}

async fn scenario(mode: Mode) -> Result<Value> {
    let discovery = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let ports = Ports {
        udp: discovery.local_addr().unwrap().port(),
        tcp: listener.local_addr().unwrap().port(),
    };
    let mut lamp = config(configuration().to_string().as_bytes())
        .unwrap()
        .lights
        .remove(0);
    lamp.host = Ipv4Addr::LOCALHOST;
    lamp.control = true;
    let server = tokio::spawn(async move {
        let mut writes = 0;
        for attempt in 0..=usize::from(mode == Mode::Lost) {
            let mut buf = [0; 2048];
            let (size, peer) = discovery.recv_from(&mut buf).await.unwrap();
            let request = std::str::from_utf8(&buf[..size]).unwrap();
            assert!(request.starts_with("M-SEARCH * HTTP/1.1\r\n"));
            assert!(!request.contains("239."));
            let answer = format!(
                "HTTP/1.1 200 OK\r\nLocation: yeelight://127.0.0.1:{}\r\nid: 0x000000000000abcd\r\nmodel: mono\r\nsupport: get_prop set_power\r\n\r\n",
                ports.tcp
            );
            discovery.send_to(answer.as_bytes(), peer).await.unwrap();
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut line = String::new();
            loop {
                line.clear();
                if socket.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                assert!(line.ends_with("\r\n"));
                let command: Value = serde_json::from_str(&line).unwrap();
                match command["method"].as_str().unwrap() {
                    "get_prop" => {
                        assert_eq!(command["params"], json!(["power", "id", "model"]));
                        let on = mode == Mode::Noop
                            || attempt == 1
                            || (writes == 1 && mode == Mode::Verified);
                        let model = if mode == Mode::Different { "other" } else { "" };
                        let reply =
                            json!({"id":command["id"],"result":[if on{"on"}else{"off"},"",model]});
                        socket
                            .write_all(format!("{reply}\r\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    "set_power" => {
                        assert_eq!(command["params"], json!(["on", "sudden", 30]));
                        writes += 1;
                        assert_eq!(writes, 1);
                        if mode == Mode::Lost {
                            break;
                        }
                        let notify = json!({"method":"props","params":{"power":"on"}});
                        let ok = json!({"id":command["id"],"result":["ok"]});
                        socket
                            .write_all(format!("{notify}\r\n{ok}\r\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    _ => panic!("unexpected RPC"),
                }
            }
        }
        writes
    });
    let result = wire::run(
        &lamp,
        (mode != Mode::Read).then_some(true),
        !matches!(mode, Mode::Read | Mode::Preview),
        ports,
        || mode != Mode::Revoked,
    )
    .await;
    let writes = timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        writes,
        usize::from(matches!(mode, Mode::Lost | Mode::Mismatch | Mode::Verified))
    );
    result
}

#[tokio::test]
async fn protected_read_and_single_dispatch_with_separate_readback() {
    for (mode, status, complete) in [
        (Mode::Read, "read", true),
        (Mode::Noop, "unchanged", true),
        (Mode::Preview, "preview", true),
        (Mode::Verified, "verified", true),
        (Mode::Mismatch, "mismatch", false),
        (Mode::Lost, "uncertain", false),
    ] {
        let report = scenario(mode).await.unwrap();
        assert_eq!(report["status"], status);
        assert_eq!(report["complete"], complete);
        if matches!(mode, Mode::Verified | Mode::Lost) {
            assert_eq!(report["power"], true);
            assert_eq!(report["readbackTransport"], "yeelight_lan")
        }
    }
    for mode in [Mode::Different, Mode::Revoked] {
        assert!(matches!(scenario(mode).await, Err(Error::NotSent(_))));
    }
}

#[tokio::test]
async fn inspect_reads_optional_fields_but_never_enables_an_extra_write() {
    assert!(parse(&["inspect".into(), "Desk".into(), "--execute".into()]).is_err());
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let ports = Ports {
        udp: udp.local_addr().unwrap().port(),
        tcp: tcp.local_addr().unwrap().port(),
    };
    let mut lamp = config(configuration().to_string().as_bytes())
        .unwrap()
        .lights
        .remove(0);
    lamp.host = Ipv4Addr::LOCALHOST;
    let peer = tokio::spawn(async move {
        let mut frame = [0; 512];
        let (_, dst) = udp.recv_from(&mut frame).await.unwrap();
        let response = format!(
            "HTTP/1.1 200 OK\r\nLocation: yeelight://127.0.0.1:{}\r\nid: 0x000000000000abcd\r\nmodel: mono\r\nsupport: get_prop set_power set_bright set_ct_abx\r\n\r\n",
            ports.tcp
        );
        udp.send_to(response.as_bytes(), dst).await.unwrap();
        let mut sock = BufReader::new(tcp.accept().await.unwrap().0);
        for step in 1..=2 {
            let mut line = String::new();
            sock.read_line(&mut line).await.unwrap();
            let q: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(q["method"], "get_prop");
            assert_eq!(q["id"], step);
            let result = if step == 1 {
                json!(["on", "", "mono"])
            } else {
                assert_eq!(q["params"], json!(["bright", "ct", "power", "id", "model"]));
                json!(["37", "3500", "on", "", "mono"])
            };
            let msg = json!({"id":step,"result":result});
            sock.get_mut()
                .write_all(format!("{msg}\r\n").as_bytes())
                .await
                .unwrap();
        }
    });
    let view = wire::details(&lamp, ports).await.unwrap();
    peer.await.unwrap();
    assert_eq!(view["brightnessPercent"], 37);
    assert_eq!(view["colorTemperatureK"], 3500);
    assert_eq!(view["advertised"]["brightness"], true);
    assert_eq!(view["authorized"]["brightness"], false);
    assert_eq!(view["sent"], false);
    assert!(!view.to_string().contains("127.0."));
}
