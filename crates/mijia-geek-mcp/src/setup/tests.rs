use super::*;

fn run_args(values: &[&str]) -> Result<Value> {
    dispatch(Args::parse(
        &values.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
    )?)
}

fn sandbox() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = dir.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let root = dir.path().to_owned();
    (dir, root)
}

#[test]
fn command_line_cannot_supply_a_login_code_or_unsafe_endpoint() {
    for args in [
        vec!["login", "--code", "not-a-code"],
        vec!["login", "not-a-code"],
        vec!["login", "--prompt", "--dry-run"],
        vec![
            "agent",
            "template",
            "codex",
            "--endpoint",
            "https://user:secret@localhost/mcp",
        ],
        vec![
            "setup",
            "--agent",
            "codex",
            "--endpoint",
            "https://example.com/mcp",
        ],
        vec![
            "setup",
            "--agent",
            "codex",
            "--gateway",
            "127.0.0.1",
            "--endpoint",
            "http://localhost/mcp",
        ],
        vec!["setup", "--agent", "codex", "--execute", "--dry-run"],
        vec!["agent", "install", "doubao", "--config", "private.json"],
        vec!["agent", "template", "unknown"],
        vec!["discover", "--interface", "127.0.0.1"],
        vec!["upgrade", "1.0.0/extra"],
        vec!["upgrade", "0.0.1"],
    ] {
        let error = run_args(&args).unwrap_err();
        assert!(!error.contains("secret") && !error.contains("not-a-code"));
    }
}

#[test]
fn ten_clients_without_plaintext_credentials() {
    let all = run_args(&["agent", "list"]).unwrap();
    let clients = all["clients"].as_array().unwrap();
    assert_eq!(clients.len(), 10);
    for client in clients {
        let id = client["id"].as_str().unwrap();
        let local = run_args(&["agent", "template", id, "--gateway", "192.168.1.44"]).unwrap();
        assert!(local.to_string().contains("--stdio"));
        let remote = run_args(&[
            "agent",
            "template",
            id,
            "--endpoint",
            "http://127.0.0.1:3790/mcp",
        ])
        .unwrap();
        assert!(remote.to_string().contains("/mcp/lite"));
        assert_eq!(remote["manualHeader"], !matches!(id, "codex" | "opencode"));
        if id == "codex" {
            let v = remote["template"]
                .as_str()
                .unwrap()
                .parse::<toml_edit::DocumentMut>()
                .unwrap();
            assert_eq!(
                v["mcp_servers"]["mijia-geek"]["bearer_token_env_var"].as_str(),
                Some("OH_MY_SAGE_TOKEN")
            );
        } else if id == "opencode" {
            assert_eq!(
                remote["template"]["mcp"]["servers"]["mijia-geek"]["headers"]["Authorization"],
                "Bearer {env:OH_MY_SAGE_TOKEN}"
            );
        }
    }
}

#[test]
fn insertion_is_previewed_reversible_and_refuses_conflicts() {
    let (_dir, root) = sandbox();
    for (agent, name, raw) in [
        (
            "codex",
            "config.toml",
            "# preserved\r\n[mcp_servers.old]\r\nurl = \"keep-private\"\r\n",
        ),
        (
            "opencode",
            "opencode.jsonc",
            r#"{"outer":{"mcp":{"foo":"bar"}},"mcp":{"servers":{"old":{"token":"keep-private"}}}}"#,
        ),
        (
            "claude",
            ".mcp.json",
            r#" {"other":[1, {"name":"keep-private"}]} "#,
        ),
    ] {
        let path = root.join(name);
        let file = path.to_str().unwrap();
        fs::write(&path, raw).unwrap();
        let mut install = vec!["agent", "install", agent, "--config", file];
        assert_eq!(run_args(&install).unwrap()["applied"], false);
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        install.push("--execute");
        let result = run_args(&install).unwrap();
        assert!(!result.to_string().contains("keep-private"));
        let inserted = fs::read_to_string(&path).unwrap();
        assert!(inserted.contains("mijia-geek") && inserted.contains("keep-private"));
        assert!(run_args(&install).is_err());
        let remove = ["agent", "remove", agent, "--config", file, "--execute"];
        fs::write(&path, format!("{inserted}\n")).unwrap();
        assert!(run_args(&remove).is_err());
        fs::write(&path, &inserted).unwrap();
        run_args(&remove).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), raw);
    }
}

#[test]
fn new_config_is_removed_and_nonstandard_json_is_preserved() {
    let (_dir, root) = sandbox();
    let path = root.join("nested/opencode.jsonc");
    let file = path.to_str().unwrap();
    let install = [
        "agent",
        "install",
        "opencode",
        "--config",
        file,
        "--execute",
    ];
    run_args(&install).unwrap();
    let v: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        v["mcp"]["servers"]["mijia-geek"]["environment"]["MIJIA_LIVE_GATEWAY"],
        "0"
    );
    run_args(&["agent", "remove", "opencode", "--config", file, "--execute"]).unwrap();
    assert!(!path.exists());
    let raw = "{// keep\n\"mcp\":{}}";
    fs::write(&path, raw).unwrap();
    assert!(run_args(&install).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
}

fn skill_files() -> Vec<(String, Vec<u8>)> {
    vec![
        (
            "SKILL.md".into(),
            format!("---\nname: mijia-automation\nmetadata:\n  version: \"{VERSION}\"\n---\n")
                .into_bytes(),
        ),
        ("references/rule-editing.md".into(), b"rules".to_vec()),
        ("references/devices.md".into(), b"devices".to_vec()),
        ("references/patterns/example.md".into(), b"nested".to_vec()),
    ]
}

#[test]
fn skill_updates_are_reversible_and_never_overwrite_local_edits() {
    let (_dir, root) = sandbox();
    let src = root.join("source");
    let dst = root.join("skills");
    for (p, b) in skill_files() {
        let path = src.join(p);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b).unwrap();
    }
    let out = dst.to_str().unwrap();
    let mut install = vec![
        "skill",
        "install",
        "--dir",
        out,
        "--from",
        src.to_str().unwrap(),
    ];
    assert_eq!(run_args(&install).unwrap()["applied"], false);
    assert!(!dst.exists());
    install.push("--execute");
    run_args(&install).unwrap();
    assert_eq!(run_args(&install).unwrap()["unchanged"], true);
    fs::write(src.join("references/devices.md"), "new").unwrap();
    run_args(&install).unwrap();
    let file = dst.join("mijia-automation/references/devices.md");
    assert_eq!(fs::read_to_string(&file).unwrap(), "new");
    let rollback = ["skill", "rollback", "--dir", out, "--execute"];
    run_args(&rollback).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "devices");
    fs::write(&file, "private").unwrap();
    assert!(run_args(&rollback).is_err());
    assert!(run_args(&install).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "private");
}

fn archive(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    use flate2::{Compression, write::GzEncoder};
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (p, b) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_size(b.len() as u64);
        h.set_cksum();
        builder.append_data(&mut h, p, b.as_slice()).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn fixture(dir: &Path, asset: &str, data: &[u8]) -> PathBuf {
    let path = dir.join(asset);
    fs::write(&path, data).unwrap();
    fs::write(
        dir.join(format!("{asset}.sha256")),
        format!("{}  {asset}\n", sha(data)),
    )
    .unwrap();
    let sum = fs::read(dir.join(format!("{asset}.sha256"))).unwrap();
    fs::write(
        dir.join(format!("{asset}.sha256.sig")),
        packages::fixture_key().sign(&sum).as_ref(),
    )
    .unwrap();
    path
}

#[test]
fn verifies_detached_signatures_and_rejects_checksum_replacement() {
    let (_dir, root) = sandbox();
    let p = fixture(&root, "fixture.tar.gz", b"known");
    let args = ["verify", "--archive", p.to_str().unwrap()];
    assert_eq!(run_args(&args).unwrap()["verified"], true);
    fs::write(&p, b"replaced").unwrap();
    fs::write(
        root.join("fixture.tar.gz.sha256"),
        format!("{}  fixture.tar.gz\n", sha(b"replaced")),
    )
    .unwrap();
    assert!(run_args(&args).is_err());
}
#[test]
fn offline_release_archives_verify_outer_and_inner_digests_before_execution() {
    let (_dir, root) = sandbox();
    let Ok(platform) = packages::platform() else {
        return;
    };
    let asset = format!("mijia-geek-mcp-99.0.0-{platform}.tar.gz");
    let mut entries = vec![
        (
            format!("mijia-geek-mcp{}", env::consts::EXE_SUFFIX),
            b"fixture".to_vec(),
        ),
        ("LICENSE".into(), b"license".to_vec()),
        ("go2rtc.txt".into(), b"license".to_vec()),
    ];
    let sums = entries
        .iter()
        .map(|(p, b)| format!("{}  {p}\n", sha(b)))
        .collect::<String>();
    entries.push(("SHA256SUMS".into(), sums.into_bytes()));
    let path = fixture(&root, &asset, &archive(&entries));
    let cmd = ["upgrade", "99.0.0", "--archive", path.to_str().unwrap()];
    let preview = run_args(&cmd).unwrap();
    assert_eq!(preview["verified"], true);
    assert_eq!(preview["applied"], false);
    fs::write(&path, b"tampered").unwrap();
    assert!(run_args(&cmd).is_err());
    entries[0].1.push(0);
    fixture(&root, &asset, &archive(&entries));
    assert!(run_args(&cmd).is_err());
}

#[test]
fn skill_package_has_one_root_and_no_duplicate_members() {
    let (_dir, root) = sandbox();
    let mut files = skill_files()
        .into_iter()
        .map(|(p, b)| (format!("mijia-automation/{p}"), b))
        .collect::<Vec<_>>();
    let name = format!("mijia-automation-{VERSION}.tar.gz");
    let path = fixture(&root, &name, &archive(&files));
    let out = root.join("target");
    let dest = out.to_str().unwrap();
    let cmd = [
        "skill",
        "install",
        "--dir",
        dest,
        "--archive",
        path.to_str().unwrap(),
        "--execute",
    ];
    run_args(&cmd).unwrap();
    run_args(&["skill", "rollback", "--dir", dest, "--execute"]).unwrap();
    assert!(!out.join("mijia-automation").exists());
    files.push(files[0].clone());
    fixture(&root, &name, &archive(&files));
    assert!(run_args(&cmd).is_err());
}

#[test]
fn demo_restarts_the_timer_without_contacting_a_gateway() {
    let v = run_args(&["demo"]).unwrap();
    assert_eq!(v["gatewayRequests"], 0);
    assert_eq!(v["before"].as_array().unwrap().len(), 2);
    assert_eq!(v["after"].as_array().unwrap().len(), 1);
    assert_eq!(v["after"][0]["at"], 480000);
    assert_eq!(v["complete"], true);
}
#[test]
fn ambiguous_or_recovering_sessions_never_prompt() {
    assert!(reusable(&json!({"connected":true,"responsive":true})).unwrap());
    assert!(!reusable(&json!({"connected":false,"responsive":false})).unwrap());
    for s in [
        json!({"connected":true,"responsive":false}),
        json!({"connected":false,"responsive":false,"autoLogin":"pending"}),
        json!({"connected":false,"responsive":false,"autoLogin":"unknown"}),
        json!({"connected":false,"responsive":false,"error":"timeout"}),
        json!({}),
    ] {
        assert!(reusable(&s).is_err());
    }
}
#[test]
fn bundled_demo_never_overwrites_an_existing_agent() {
    let (_temp, root) = sandbox();
    let config = root.join("config.toml");
    let dir = root.join("skills");
    let args = [
        "setup",
        "--bundle",
        "--agent",
        "codex",
        "--config",
        config.to_str().unwrap(),
        "--dir",
        dir.to_str().unwrap(),
    ];
    let preview = run_args(&args).unwrap();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["offlineDemo"]["gatewayRequests"], 0);
    assert!(!config.exists());
    fs::write(
        &config,
        "[mcp_servers.mijia-geek]\nurl = 'https://localhost/mcp'\n",
    )
    .unwrap();
    assert!(run_args(&args).is_err());
    assert!(!dir.exists());
}
#[test]
fn codex_appends_top_level_table_after_unrelated_table() {
    let (_, text) = agents::append(
        "[other]\nmode='test'\n",
        "codex",
        json!({"command":"mijia"}),
    )
    .unwrap();
    let doc = format!("[other]\nmode='test'\n{text}")
        .parse::<toml_edit::DocumentMut>()
        .unwrap();
    assert_eq!(
        doc["mcp_servers"]["mijia-geek"]["command"].as_str(),
        Some("mijia")
    );
    assert!(doc["other"].get("mcp_servers").is_none());
}
