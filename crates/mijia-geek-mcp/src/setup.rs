//! Native bootstrap and maintenance commands. Never print an account, token,
//! login code, an untrusted response or an existing client configuration.
mod agents;
mod discovery;
mod packages;
mod skills;
#[cfg(test)]
mod tests;

use mijia_mcp::client::Tools;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, String>;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const IO: &str = "Cannot access a local file. Check paths, ownership and permissions.";
const BAD: &str = "Invalid setup arguments. See mijia setup --help.";
const HELP: &str = "\
mijia setup [--bundle [--dir DIR] [--archive FILE] [--interface IP] [--verify-existing]] [--agent NAME] [--gateway PRIVATE_IP | --endpoint URL] [--config FILE] [--execute]
mijia discover --interface LOCAL_PRIVATE_IPV4
mijia login [--prompt]
mijia doctor --local
mijia demo
mijia agent list
mijia agent template NAME [--gateway PRIVATE_IP | --endpoint URL] [--bind]
mijia agent install NAME [--config FILE] [--gateway PRIVATE_IP | --endpoint URL] [--bind] [--execute]
mijia agent remove NAME --config FILE [--execute]
mijia skill install [--from DIR | --archive FILE] [--dir PATH] [--execute]
mijia skill rollback [--dir PATH] [--execute]
mijia verify --archive FILE
mijia upgrade VERSION [--archive FILE] [--execute]
mijia rollback [--execute]
Defaults to preview. Bare setup is interactive on a terminal. Use --json for structured output.
Never pass credentials or a login code as arguments. See docs/setup.md.";

#[derive(Default)]
struct Args {
    words: Vec<String>,
    options: BTreeMap<String, String>,
}

impl Args {
    fn parse(args: &[String]) -> Result<Self> {
        let mut parsed = Self::default();
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            if !arg.starts_with('-') {
                parsed.words.push(arg.clone());
                continue;
            }
            let value = match arg.as_str() {
                "--agent" | "--gateway" | "--endpoint" | "--config" | "--interface" | "--from"
                | "--dir" | "--archive" => it
                    .next()
                    .filter(|v| !v.trim().is_empty() && !v.starts_with('-'))
                    .ok_or(BAD)?
                    .clone(),
                "--execute" | "--json" | "--bind" | "--prompt" | "--local" | "--dry-run"
                | "--bundle" | "--verify-existing" => String::new(),
                _ => return Err(BAD.into()),
            };
            if parsed.options.insert(arg.clone(), value).is_some() {
                return Err(BAD.into());
            }
        }
        if parsed.has("--dry-run") && parsed.has("--execute") {
            return Err(BAD.into());
        }
        Ok(parsed)
    }
    fn has(&self, key: &str) -> bool {
        self.options.contains_key(key)
    }
    fn get(&self, key: &str) -> Option<&str> {
        self.options.get(key).map(String::as_str)
    }
    fn allow(&self, keys: &[&str]) -> Result<()> {
        if self
            .options
            .keys()
            .any(|k| k != "--json" && k != "--dry-run" && !keys.contains(&k.as_str()))
        {
            return Err(BAD.into());
        }
        Ok(())
    }
}

fn home() -> Result<PathBuf> {
    env::home_dir()
        .filter(|p| p.is_absolute())
        .ok_or_else(|| IO.into())
}

fn exe() -> Result<PathBuf> {
    env::current_exe().map_err(|_| IO.to_owned())
}

fn sha(data: &[u8]) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, data))
}

fn regular(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path).map_err(|_| IO)?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(IO.into());
    }
    let mut buf = Vec::new();
    fs::File::open(path)
        .map_err(|_| IO)?
        .take(limit as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| IO)?;
    if buf.len() > limit {
        return Err(IO.into());
    }
    Ok(buf)
}

fn directory(path: &Path, create: bool) -> Result<()> {
    if !path.is_absolute()
        || path
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return Err("Use an absolute path without parent traversal.".into());
    }
    for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match dir.symlink_metadata() {
            Ok(m) if m.is_dir() && !m.is_symlink() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if create {
                    let builder = fs::DirBuilder::new();
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::DirBuilderExt;
                        let mut builder = builder;
                        builder.mode(0o700).create(dir).map_err(|_| IO)?;
                    }
                    #[cfg(not(unix))]
                    builder.create(dir).map_err(|_| IO)?;
                }
            }
            _ => return Err(IO.into()),
        }
    }
    Ok(())
}

fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().ok_or(IO)?).map_err(|_| IO)?;
    f.write_all(data)
        .and_then(|_| f.as_file().sync_all())
        .map_err(|_| IO)?;
    f.persist_noclobber(path).map_err(|_| IO)?;
    Ok(())
}

fn doctor() -> Result<Value> {
    let exe = exe()?;
    let url = env::var("OH_MY_SAGE_URL").ok();
    let token = env::var_os("OH_MY_SAGE_TOKEN").is_some_and(|s| !s.is_empty());
    let profile = home()?.join(".config/mijia/profile.json");
    let mut issues = vec![];
    if !exe.is_file() {
        issues.push("missing_binary");
    }
    if url.is_none() && token {
        issues.push("token_without_endpoint");
    }
    if let Some(ref text) = url {
        if agents::endpoint(text).is_err() {
            issues.push("invalid_or_nonlocal_endpoint");
        }
        if !token {
            issues.push("no_explicit_http_token");
        }
    } else if !profile.is_file() || !crate::profile::is_alias() {
        issues.push("no_cli_endpoint_use_stdio_or_configure_http");
    }
    let gateway = env::var("GATEWAY_URL").ok();
    let live = env::var("MIJIA_LIVE_GATEWAY").is_ok_and(|v| v == "1");
    let pinned = agents::trusted().is_ok();
    if live
        && gateway
            .as_deref()
            .is_none_or(|g| agents::gateway(g).is_err())
    {
        issues.push("invalid_or_missing_gateway");
    }
    if live && !pinned {
        issues.push("device_binding_required_for_writes");
    }
    let mut skills = vec![];
    for folder in [".agents", ".codex"] {
        let root = home()?.join(folder).join("skills/mijia-automation");
        let installed = regular(&root.join("SKILL.md"), 256 * 1024).ok();
        let compatible = installed
            .as_ref()
            .is_some_and(|d| skills::version_matches(d));
        let complete = root.join("references/rule-editing.md").is_file()
            && root.join("references/devices.md").is_file();
        if installed.is_some() && (!complete || !compatible) {
            issues.push("check_skill_version_or_references");
        }
        skills.push(json!({"location":folder,"present":installed.is_some(),"matchingVersion":compatible,"hasReferences":complete}));
    }
    Ok(
        json!({"version":VERSION,"os":env::consts::OS,"arch":env::consts::ARCH,"binary":exe,
        "cliProfilePresent":profile.is_file(),"endpointSet":url.is_some(),"bearerSet":token,"liveGatewayEnv":live,
        "hubBindingEnv":pinned,"skills":skills,"issues":issues,"networkChecked":false,
        "next":"mijia status / mijia version / mijia doctor"}),
    )
}

fn reusable(status: &Value) -> Result<bool> {
    if status["connected"] == true {
        if status["responsive"] != true {
            return Err(
                "Existing session is not responding. Check it before signing in again.".into(),
            );
        }
        return Ok(true);
    }
    if status["connected"] != false
        || status["responsive"] != false
        || status.get("error").is_some()
        || !status["autoLogin"].is_null()
            && !matches!(status["autoLogin"].as_str(), Some("paused" | "stopped"))
    {
        return Err(
            "Existing authentication is unresolved. Check mijia status again later.".into(),
        );
    }
    Ok(false)
}

async fn login(prompt: bool) -> Result<Value> {
    let client=crate::profile::connect().await.map_err(|_| {
        "Configure the shared HTTP service first. For stdio, use mijia_auth inside that client."
    })?;
    let outcome = check_login(&client, prompt).await;
    client.close().await;
    outcome
}

async fn check_login(client: &mijia_mcp::client::Client, prompt: bool) -> Result<Value> {
    let status = || client.call("mijia_status", json!({"verify":true}));
    let first = status()
        .await
        .map_err(|_| "Cannot verify the existing session. Do not request another code.")?;
    if reusable(&first)? {
        return Ok(json!({"connected":true,"reused":true}));
    }
    if !prompt {
        return Ok(
            json!({"connected":false,"next":"Verify the configured hub, then use mijia login --prompt on a private terminal. No login attempt made."}),
        );
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err("Use a private terminal for interactive login.".into());
    }
    let mut code = zeroize::Zeroizing::new(
        rpassword::prompt_password(
            "Verified gateway only. Enter a fresh six-digit code (hidden): ",
        )
        .map_err(|_| "No private input available.")?,
    );
    if code.len() != 6 || !code.bytes().all(|c| c.is_ascii_digit()) {
        return Err("Expected a fresh six-digit code.".into());
    }
    let last = status()
        .await
        .map_err(|_| "Session changed. No login sent.")?;
    if reusable(&last)? || last["autoLogin"] != first["autoLogin"] {
        return Err("Session changed. No login sent.".into());
    }
    client
        .login_once(std::mem::take(&mut *code))
        .await
        .map_err(|_| "Login not confirmed. Inspect mijia status. Do not replay the code.")?;
    let result = status()
        .await
        .map_err(|_| "Inspect mijia status before any further login.")?;
    if !reusable(&result)? {
        return Err("Gateway did not confirm the login. Inspect mijia status.".into());
    }
    Ok(json!({"connected":true,"reused":false}))
}
fn dispatch(a: Args) -> Result<Value> {
    let w: Vec<_> = a.words.iter().map(String::as_str).collect();
    match w.as_slice() {
        ["setup"] if a.has("--bundle") => bundle(a),
        ["setup"] => agents::wizard(a),
        ["agent", "list"] => {
            a.allow(&[])?;
            Ok(agents::list())
        }
        ["agent", verb, name] => agents::manage(&a, verb, name),
        ["discover"] => {
            a.allow(&["--interface"])?;
            discovery::discover(
                a.get("--interface")
                    .ok_or("Specify the local interface IPv4 address with --interface.")?,
            )
        }
        ["doctor"] if a.has("--local") => {
            a.allow(&["--local"])?;
            doctor()
        }
        ["login"] => {
            a.allow(&["--prompt"])?;
            if a.has("--prompt") && a.has("--dry-run") {
                return Err(BAD.into());
            }
            packages::runtime()?.block_on(login(a.has("--prompt")))
        }
        ["verify"] => packages::verify_archive(&a),
        ["upgrade", version] => packages::upgrade(&a, version),
        ["rollback"] => packages::rollback(&a),
        ["skill", verb] => skills::manage(&a, verb),
        ["demo"] => {
            a.allow(&[])?;
            demo()
        }
        _ => Err(BAD.into()),
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let json_output = args.iter().any(|x| x == "--json");
    if args.iter().any(|x| x == "--help" || x == "-h") {
        if json_output {
            println!("{}", json!({"usage":HELP}));
        } else {
            println!("{HELP}");
        }
        return Ok(());
    }
    let out = Args::parse(args).and_then(dispatch).map_err(|e| {
        if json_output {
            json!({"error":{"message":e}}).to_string()
        } else {
            e
        }
    })?;
    if json_output {
        println!("{out}");
    } else if out.get("template").is_some() {
        println!("{}", agents::preview_text(&out)?);
    } else {
        println!("{}", serde_json::to_string_pretty(&out).map_err(|_| IO)?);
    }
    Ok(())
}

fn demo() -> Result<Value> {
    // Two motion pulses cross midnight. Compare fixed synthetic graphs with
    // the same simulator the offline rule commands use, without dispatch.
    let graph = |delay: u64| {
        json!({"id":"demo","cfg":{"id":"demo","enable":true},"nodes":[
            {"id":"motion","type":"deviceInput","props":{"did":"sensor","siid":2,"eiid":1},"outputs":{"output":["wait.input"]}},
            {"id":"wait","type":"delay","props":{"timeout":delay},"outputs":{"output":["off.trigger"]}},
            {"id":"off","type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"value":false}}
        ]})
    };
    let scenario = json!({"start":"23:59:00","weekday":1,"untilMs":600000,"events":[
        {"at":0,"did":"sensor","siid":2,"eiid":1},{"at":180000,"did":"sensor","siid":2,"eiid":1}
    ]});
    let comparison = mijia_rules::simulation::compare(&graph(120000), &graph(300000), &scenario)?;
    Ok(
        json!({"offline":true,"gatewayRequests":0,"example":"模拟走廊夜灯，23:59 和 00:02 两次有人经过，将无人关灯延时从 2 分钟改成 5 分钟。",
        "before":comparison["before"]["actions"],"after":comparison["after"]["actions"],
        "complete":comparison["complete"],"execute":false,"scenario":scenario}),
    )
}
/// Coordinate an existing installation without replacing an unrelated profile.
/// Verify the explicitly selected CLI connection separately from a new client.
fn bundle(mut a: Args) -> Result<Value> {
    a.allow(&[
        "--agent",
        "--config",
        "--gateway",
        "--endpoint",
        "--bind",
        "--bundle",
        "--execute",
        "--dir",
        "--from",
        "--archive",
        "--interface",
        "--verify-existing",
    ])?;
    let name = a
        .options
        .remove("--agent")
        .ok_or("setup --bundle requires --agent NAME")?;
    let apply = a.options.remove("--execute").is_some();
    a.options.remove("--bundle");
    let network = a
        .options
        .remove("--interface")
        .map(|ip| discovery::discover(&ip))
        .transpose()?;
    let check = if a.options.remove("--verify-existing").is_some() {
        let runtime = packages::runtime()?;
        Some(runtime.block_on(async {
            let c = crate::profile::connect()
                .await
                .map_err(|_| "Check the existing CLI profile before setup")?;
            let out = crate::cli::studio::plans::commission(&c).await;
            c.close().await;
            out.map_err(|_| "Existing service not ready. Use mijia status and mijia login first.")
        })?)
    } else {
        None
    };
    let mut skill = Args::default();
    for k in ["--dir", "--from", "--archive"] {
        if let Some(v) = a.options.remove(k) {
            skill.options.insert(k.into(), v);
        }
    }
    if !skill.has("--dir") && name == "codex" {
        let p = home()?.join(".codex/skills");
        skill
            .options
            .insert("--dir".into(), p.to_str().ok_or(IO)?.into());
    }
    let preview = skills::manage(&skill, "install")?;
    let auto = matches!(name.as_str(), "codex" | "opencode")
        || (a.has("--config") && !a.has("--endpoint") && name != "doubao");
    let client = if auto {
        agents::manage(&a, "install", &name)?
    } else {
        a.options.remove("--config");
        agents::manage(&a, "template", &name)?
    };
    let mut result = json!({"agent":client,"skill":preview,"existingService":check,"discovery":network,
        "offlineDemo":demo()?,"manualClient":!auto,"applied":false,"local":doctor()?});
    if !apply {
        return Ok(result);
    }
    if auto {
        a.options.insert("--execute".into(), String::new());
        result["agent"] = agents::manage(&a, "install", &name)?;
    }
    skill.options.insert("--execute".into(), String::new());
    match skills::manage(&skill, "install") {
        Ok(data) => {
            result["skill"] = data;
            result["applied"] = json!(true);
        }
        Err(e) => {
            if auto {
                let p = agents::output_path(&a, &name)?;
                let mut rollback = Args::default();
                rollback.options.insert("--execute".into(), String::new());
                rollback
                    .options
                    .insert("--config".into(), p.to_str().ok_or(IO)?.into());
                agents::manage(&rollback,"remove",&name).map_err(|_|"Skill failed and client config changed. Review its receipt before removal.")?;
            }
            return Err(e);
        }
    }
    Ok(result)
}
