//! Client-specific templates and reversible insertions. A receipt records only
//! byte ranges and digests; no copy of a user's MCP configuration is retained.
use super::*;
use std::net::IpAddr;
use zeroize::Zeroizing;

const NAME: &str = "mijia-geek";
const CONFLICT: &str = "Client file changed, contains a conflicting entry, or uses unsupported syntax. Use agent template and merge manually.";
const CLIENTS: [(&str, &str, &str); 10] = [
    ("codex", "Codex", "config.toml 中的 mcp_servers"),
    (
        "opencode",
        "OpenCode 2",
        "opencode.jsonc 中的 mcp.servers，仅自动编辑标准 JSON",
    ),
    (
        "workbuddy",
        "腾讯 WorkBuddy",
        "连接器 → 自定义连接器 → 配置 MCP",
    ),
    (
        "qwenwork",
        "千问办公",
        "扩展 → 连接器 → 添加，手动填写或粘贴配置，完成后新建任务",
    ),
    (
        "doubao",
        "豆包工作",
        "插件·技能·伙伴 → 插件 → 添加 → 新建自定义连接器，按表单填入 command、args、env 或 URL 和 Headers",
    ),
    (
        "claude",
        "Claude Code",
        "项目 .mcp.json 或客户端的 MCP 管理命令",
    ),
    ("cursor", "Cursor", "MCP 设置，按当前客户端要求导入"),
    ("trae", "TRAE", "MCP 设置，按当前客户端要求导入"),
    ("qoder", "Qoder", "CLI settings.json 的 mcpServers"),
    ("kimi", "Kimi Code", "MCP 配置文件或客户端的 MCP 管理命令"),
];
const AGENT_KEYS: &[&str] = &["--gateway", "--endpoint", "--bind", "--config", "--execute"];

pub(super) fn list() -> Value {
    json!({"clients":CLIENTS.map(|(id,name,entry)|json!({
        "id":id,"name":name,"entry":entry,
        "configuration":match id {
            "codex"|"opencode"=>"managed_default_or_template",
            "doubao"=>"manual_form",
            _=>"manual_import_or_explicit_stdio_json",
        },
        "httpHeader":if agent_http_needs_ui(id){"manual_private_entry"}else{"environment_reference"}
    }))})
}

pub(super) fn trusted() -> Result<String> {
    env::var("MIJIA_TRUSTED_HUB_DID")
        .ok()
        .filter(|v| {
            (5..=18).contains(&v.len())
                && v.bytes().all(|b| b.is_ascii_digit())
                && !v.starts_with('0')
        })
        .ok_or_else(|| {
            "Independently verify the physical hub, then set MIJIA_TRUSTED_HUB_DID privately."
                .into()
        })
}

fn local_url(s: &str) -> Result<reqwest::Url> {
    let (_, url) = mijia_service::gateway_url::parse(s)
        .map_err(|_| "Expected a local HTTP(S) address without credentials, query or fragment.")?;
    let host = url.host_str().unwrap_or_default();
    if host != "localhost"
        && !host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| {
                ip.is_loopback()
                    || matches!(ip,IpAddr::V4(ip) if ip.is_private())
                    || matches!(ip,IpAddr::V6(ip) if ip.is_unique_local())
            })
    {
        return Err("Choose a private IP address or localhost.".into());
    }
    Ok(url)
}

pub(super) fn gateway(s: &str) -> Result<String> {
    let url = local_url(s)?;
    if url.path() != "/" {
        return Err("Use the home hub's IP address, without an MCP path.".into());
    }
    Ok(url.to_string().trim_end_matches('/').to_string())
}

pub(super) fn endpoint(s: &str) -> Result<String> {
    let mut url = local_url(s)?;
    match url.path() {
        "/mcp" | "/mcp/" => url.set_path("/mcp/lite"),
        "/mcp/lite" | "/mcp/automation" | "/mcp/control" | "/mcp/camera" => {}
        _ => {
            return Err(
                "Use the existing server URL ending in /mcp or a named MCP profile.".into(),
            );
        }
    }
    Ok(url.to_string())
}

fn config(a: &Args, agent: &str) -> Result<Value> {
    let mut obj;
    if let Some(url) = a.get("--endpoint") {
        if a.has("--gateway") || a.has("--bind") {
            return Err(BAD.into());
        }
        let url = endpoint(url)?;
        obj = match agent {
            "codex" => json!({"url":url,"bearer_token_env_var":"OH_MY_SAGE_TOKEN"}),
            "opencode" => {
                json!({"type":"remote","url":url,"oauth":false,"headers":{"Authorization":"Bearer {env:OH_MY_SAGE_TOKEN}"}})
            }
            _ => json!({"url":url,"headers":{"Authorization":"Bearer <在客户端私密设置中填写>"}}),
        };
    } else {
        let mut vars = json!({"MCP_TRANSPORT":"stdio","MIJIA_AUTO_LOGIN":"0","MIJIA_LIVE_GATEWAY":"0","MIJIA_TRUSTED_HUB_DID":""});
        if let Some(host) = a.get("--gateway") {
            vars["GATEWAY_URL"] = json!(gateway(host)?);
            vars["MIJIA_LIVE_GATEWAY"] = json!("1");
        }
        if a.has("--bind") {
            if !a.has("--gateway") {
                return Err("Use --gateway to bind a verified physical hub.".into());
            }
            vars["MIJIA_TRUSTED_HUB_DID"] = json!(if a.has("--execute") {
                trusted()?
            } else {
                "<已核实的中枢编号>".to_owned()
            });
        }
        let path = exe()?;
        if path
            .to_str()
            .is_none_or(|p| p.chars().any(char::is_control))
        {
            return Err("Use a UTF-8 program path without control characters.".into());
        }
        obj = match agent {
            "opencode" => json!({"type":"local","command":[path,"--stdio"],"environment":vars}),
            _ => json!({"command":path,"args":["--stdio"],"env":vars}),
        };
        if agent == "claude" {
            obj["type"] = json!("stdio");
        }
    }
    Ok(obj)
}

fn toml(config: &Value) -> Result<String> {
    let mut table = toml_edit::Table::new();
    for (k, v) in config.as_object().ok_or(BAD)? {
        if let Some(s) = v.as_str() {
            table[k] = toml_edit::value(s)
        } else if k == "args" {
            let mut array = toml_edit::Array::new();
            array.push("--stdio");
            table[k] = toml_edit::value(array)
        } else if k == "env" {
            let mut vars = toml_edit::Table::new();
            for (key, item) in v.as_object().ok_or(BAD)? {
                vars[key] = toml_edit::value(item.as_str().ok_or(BAD)?);
            }
            table[k] = toml_edit::Item::Table(vars)
        } else {
            return Err(BAD.into());
        }
    }
    let mut doc = toml_edit::DocumentMut::new();
    let mut servers = toml_edit::Table::new();
    servers.set_implicit(true);
    servers[NAME] = toml_edit::Item::Table(table);
    doc["mcp_servers"] = toml_edit::Item::Table(servers);
    Ok(doc.to_string())
}

fn wrap(agent: &str, cfg: Value) -> Value {
    if agent == "opencode" {
        json!({"mcp":{"servers":{(NAME):cfg}}})
    } else {
        json!({"mcpServers":{(NAME):cfg}})
    }
}

// Locate a member of a validated JSON object without reformatting unrelated credentials.
fn object_at(src: &str, start: usize, key: &str) -> Option<usize> {
    let b = src.as_bytes();
    if b.get(start) != Some(&b'{') {
        return None;
    }
    let mut depth = 0;
    let mut i = start;
    while i < b.len() {
        match b[i] {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return None;
                }
            }
            b'"' => {
                let lo = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if depth == 1
                    && i < b.len()
                    && serde_json::from_str::<String>(&src[lo..=i]).ok()? == key
                {
                    let rest = src[i + 1..].trim_start();
                    if let Some(s) = rest.strip_prefix(':') {
                        let body = s.trim_start();
                        return body.starts_with('{').then_some(src.len() - body.len());
                    }
                }
            }
            _ => (),
        }
        i += 1;
    }
    None
}

fn add_json(original: &str, agent: &str, cfg: Value) -> Result<(usize, String)> {
    let mut expected: Value = serde_json::from_str(original).map_err(|_| CONFLICT)?;
    if agent == "opencode"
        && expected["mcp"].as_object().is_some_and(|m| {
            m.values()
                .any(|v| matches!(v["type"].as_str(), Some("local" | "remote")))
        })
    {
        // A V1 config cannot be upgraded by inserting a single V2 entry.
        return Err(CONFLICT.into());
    }
    let mut node = &mut expected;
    let mut delta = wrap(agent, cfg);
    let mut at = original.len() - original.trim_start().len();
    while let Some(key) = delta.as_object().and_then(|m| m.keys().next()).cloned() {
        let map = node.as_object_mut().ok_or(CONFLICT)?;
        if !map.contains_key(&key) {
            map.insert(key.clone(), delta[&key].clone());
            let mut text = serde_json::to_string(&delta).map_err(|_| CONFLICT)?;
            text.pop();
            text.remove(0);
            if map.len() > 1 {
                text.push(',');
            }
            let mut changed = original.to_owned();
            changed.insert_str(at + 1, &text);
            if serde_json::from_str::<Value>(&changed).ok().as_ref() != Some(&expected) {
                return Err(CONFLICT.into());
            }
            return Ok((at + 1, text));
        }
        if key == NAME {
            return Err(CONFLICT.into());
        }
        at = object_at(original, at, &key).ok_or(CONFLICT)?;
        node = map.get_mut(&key).ok_or(CONFLICT)?;
        delta = delta[&key].take();
    }
    Err(CONFLICT.into())
}

pub(super) fn append(original: &str, agent: &str, cfg: Value) -> Result<(usize, String)> {
    if agent == "codex" {
        let text = format!("\n{}", toml(&cfg)?);
        let merged = format!("{original}{text}");
        let prior = original
            .parse::<toml_edit::DocumentMut>()
            .map_err(|_| CONFLICT)?;
        if prior.get("mcp_servers").and_then(|t| t.get(NAME)).is_some() {
            return Err(CONFLICT.into());
        }
        let verified = merged
            .parse::<toml_edit::DocumentMut>()
            .map_err(|_| CONFLICT)?;
        if !verified
            .get("mcp_servers")
            .and_then(|t| t.get(NAME))
            .is_some_and(|t| t.is_table())
        {
            return Err(CONFLICT.into());
        }
        return Ok((original.len(), text));
    }
    if original.trim().is_empty() {
        return Ok((
            original.len(),
            serde_json::to_string_pretty(&wrap(agent, cfg)).map_err(|_| CONFLICT)?,
        ));
    }
    add_json(original, agent, cfg)
}

pub(super) fn output_path(a: &Args, agent: &str) -> Result<PathBuf> {
    if let Some(p) = a.get("--config") {
        let ext = Path::new(p).extension().and_then(|s| s.to_str());
        if (agent == "codex" && ext != Some("toml"))
            || (agent != "codex" && !matches!(ext, Some("json" | "jsonc")))
        {
            return Err("Use an absolute .toml file for Codex, .json or .jsonc elsewhere.".into());
        }
        return Ok(p.into());
    }
    let root = home()?;
    match agent {
        "codex" => Ok(root.join(".codex/config.toml")),
        "opencode" => Ok(root.join(".config/opencode/opencode.jsonc")),
        _ => Err(
            "Specify --config ABSOLUTE_FILE or use agent template to configure in the client UI."
                .into(),
        ),
    }
}

fn receipt(p: &Path) -> Result<PathBuf> {
    let name = p.file_name().and_then(|v| v.to_str()).ok_or(IO)?;
    Ok(p.with_file_name(format!(".{name}.mijia-geek.json")))
}

const MAX: usize = 4 * 1024 * 1024;
fn save(p: &Path, before: &[u8], after: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(p.parent().ok_or(IO)?).map_err(|_| IO)?;
    tmp.write_all(after)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| IO)?;
    if regular(p, MAX)? != before {
        return Err(CONFLICT.into());
    }
    tmp.persist(p).map_err(|_| IO)?;
    Ok(())
}

fn edit(p: &Path, agent: &str, add: Option<Value>, apply: bool) -> Result<Value> {
    let dir = p.parent().ok_or(IO)?;
    directory(dir, apply)?;
    let mark = receipt(p)?;
    let exists = p.try_exists().map_err(|_| IO)?;
    let original = Zeroizing::new(if exists { regular(p, MAX)? } else { Vec::new() });
    let content = std::str::from_utf8(&original).map_err(|_| CONFLICT)?;
    let install = add.is_some();
    if let Some(cfg) = add {
        if mark.try_exists().map_err(|_| IO)? {
            return Err(
                "Existing install receipt. Use agent remove before replacing this entry.".into(),
            );
        }
        let (at, insert) = append(content, agent, cfg)?;
        let mut next = Zeroizing::new(original.to_vec());
        next.splice(at..at, insert.bytes());
        if next.len() > MAX {
            return Err(IO.into());
        }
        if apply {
            let info = json!({"client":agent,"created":!exists,"before":sha(&original),"after":sha(&next),"offset":at,"length":insert.len()});
            write_new(&mark, info.to_string().as_bytes())?;
            let result = if exists {
                save(p, &original, &next)
            } else {
                write_new(p, &next)
            };
            if result.is_err() {
                let _ = fs::remove_file(&mark);
            }
            result?;
        }
    } else {
        let info: Value = serde_json::from_slice(&regular(&mark, 4096)?).map_err(|_| CONFLICT)?;
        if !exists || info["client"] != agent || info["after"] != sha(&original) {
            return Err(CONFLICT.into());
        }
        let pos = |k: &str| -> Result<usize> {
            usize::try_from(info[k].as_u64().ok_or(CONFLICT)?).map_err(|_| CONFLICT.into())
        };
        let start = pos("offset")?;
        let end = start.checked_add(pos("length")?).ok_or(CONFLICT)?;
        if end > original.len() {
            return Err(CONFLICT.into());
        }
        let mut reverted = Zeroizing::new(original.to_vec());
        reverted.drain(start..end);
        if sha(&reverted) != info["before"] {
            return Err(CONFLICT.into());
        }
        if apply {
            if info["created"] == true && reverted.is_empty() {
                if regular(p, MAX)? != *original {
                    return Err(CONFLICT.into());
                }
                fs::remove_file(p).map_err(|_| IO)?;
            } else {
                save(p, &original, &reverted)?;
            }
            fs::remove_file(mark).map_err(|_| "Reverted. Remove the obsolete receipt manually.")?;
        }
    }
    Ok(
        json!({"agent":agent,"path":p,"operation":if install{"install"}else{"remove"},"applied":apply,"restartClientManually":apply}),
    )
}

pub(super) fn manage(a: &Args, verb: &str, name: &str) -> Result<Value> {
    let (_, client, where_to) = CLIENTS
        .iter()
        .find(|c| c.0 == name)
        .ok_or("Unknown client. Use mijia agent list.")?;
    match verb {
        "template" => a.allow(&["--gateway", "--endpoint", "--bind"])?,
        "install" => a.allow(AGENT_KEYS)?,
        "remove" => a.allow(&["--config", "--execute"])?,
        _ => return Err(BAD.into()),
    }
    if name == "doubao" && verb == "install" {
        return Err("Use agent template doubao and enter the fields in the client UI.".into());
    }
    let apply = a.has("--execute");
    if verb == "remove" {
        return edit(&output_path(a, name)?, name, None, apply);
    }
    if a.has("--endpoint") && agent_http_needs_ui(name) && verb == "install" {
        return Err(
            "Use agent template and enter your private HTTP header in the client UI.".into(),
        );
    }
    let cfg = config(a, name)?;
    if verb == "install" {
        return edit(&output_path(a, name)?, name, Some(cfg), apply);
    }
    let template = match name {
        "codex" => json!(toml(&cfg)?),
        "doubao" => cfg,
        _ => wrap(name, cfg),
    };
    Ok(
        json!({"agent":name,"client":client,"instructions":where_to,"template":template,
        "manualHeader":a.has("--endpoint")&&agent_http_needs_ui(name),
        "next":"在本机运行客户端。先检查 mijia_status。已连接则复用；首次登录请在私密界面调用 mijia_auth。"}),
    )
}

fn agent_http_needs_ui(name: &str) -> bool {
    !matches!(name, "codex" | "opencode")
}

pub(super) fn preview_text(value: &Value) -> Result<String> {
    let body = match &value["template"] {
        Value::String(s) => s.clone(),
        obj => serde_json::to_string_pretty(obj).map_err(|_| IO)?,
    };
    Ok(format!(
        "{} · {}\n\n{}\n\n{}",
        value["client"].as_str().unwrap_or(""),
        value["instructions"].as_str().unwrap_or(""),
        body.trim_end(),
        value["next"].as_str().unwrap_or("")
    ))
}

fn ask(question: &str) -> Result<String> {
    eprint!("{question} ");
    io::stderr().flush().map_err(|_| IO)?;
    let mut line = String::new();
    io::stdin().read_line(&mut line).map_err(|_| IO)?;
    Ok(line.trim().to_owned())
}

pub(super) fn wizard(mut a: Args) -> Result<Value> {
    a.allow(&[
        "--agent",
        "--gateway",
        "--endpoint",
        "--config",
        "--execute",
        "--bind",
    ])?;
    let interactive =
        io::stdin().is_terminal() && io::stderr().is_terminal() && a.options.is_empty();
    let agent = if interactive {
        eprintln!("配置本机米家连接。不会启动后台服务，不要输入登录码或令牌。");
        let name = ask(
            "客户端名称（codex / opencode / workbuddy / qwenwork / doubao / claude / cursor / trae / qoder / kimi）",
        )?;
        let address = ask("已有 NAS 填 http://私网地址:3790/mcp；单机填网关 IP；回车跳过真实网关")?;
        if !address.is_empty() {
            let key = if address.contains("/mcp") {
                "--endpoint"
            } else {
                "--gateway"
            };
            a.options.insert(key.into(), address);
        }
        name
    } else if let Some(name) = a.options.remove("--agent") {
        name
    } else {
        if a.options.keys().any(|k| k != "--json" && k != "--dry-run") {
            return Err(BAD.into());
        }
        return Ok(json!({"usage":HELP,"clients":list()["clients"]}));
    };
    if interactive || (!a.has("--config") && !a.has("--execute")) {
        let preview = manage(&a, "template", &agent)?;
        if !interactive || !matches!(agent.as_str(), "codex" | "opencode") {
            return Ok(preview);
        }
        eprintln!("{}", preview_text(&preview)?);
        eprintln!("文件 {}", output_path(&a, &agent)?.display());
        if ask("写入这份配置并保留可撤销记录？输入 yes 继续")? != "yes" {
            return Ok(preview);
        }
        a.options.insert("--execute".into(), String::new());
    }
    let mut result = manage(&a, "install", &agent)?;
    result["next"] = json!(
        "安装 Skill 运行 mijia skill install --execute。检查连接后按需登录，已有会话请复用。"
    );
    Ok(result)
}
