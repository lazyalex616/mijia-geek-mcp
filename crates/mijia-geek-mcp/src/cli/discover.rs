//! Offline task discovery. Help must never resolve a profile, read a scene
//! file or dispatch an operation, even when --execute is on the command line.
use super::{Parsed, Value, display::DEVICE_FIELDS, json};

struct Entry {
    name: &'static str,
    args: &'static str,
    required: &'static [&'static str],
    risk: &'static str,
    summary: &'static str,
    example: &'static str,
    tool: Option<&'static str>,
}

const fn entry(
    name: &'static str,
    args: &'static str,
    required: &'static [&'static str],
    risk: &'static str,
    summary: &'static str,
    example: &'static str,
    tool: Option<&'static str>,
) -> Entry {
    Entry {
        name,
        args,
        required,
        risk,
        summary,
        example,
        tool,
    }
}

const ENTRIES: &[Entry] = &[
    entry(
        "setup",
        "[--agent NAME] [--gateway IP | --endpoint URL] [--config FILE] [--execute]",
        &[],
        "local-change",
        "Preview or apply agent setup",
        "setup --agent codex",
        None,
    ),
    entry(
        "demo",
        "",
        &[],
        "offline",
        "Explore the offline rule demo",
        "demo",
        None,
    ),
    entry(
        "agent list",
        "",
        &[],
        "offline",
        "List client configuration support",
        "agent list",
        None,
    ),
    entry(
        "agent template",
        "NAME [--gateway IP | --endpoint URL] [--bind]",
        &["NAME"],
        "offline",
        "Show a credential-free agent template",
        "agent template codex",
        None,
    ),
    entry(
        "agent install",
        "NAME [--config FILE] [--gateway IP | --endpoint URL] [--bind] [--execute]",
        &["NAME"],
        "local-change",
        "Install a client entry after preview",
        "agent install codex",
        None,
    ),
    entry(
        "agent remove",
        "NAME --config FILE [--execute]",
        &["NAME", "FILE"],
        "local-change",
        "Remove a managed client entry",
        "agent remove codex --config /home/user/.codex/config.toml",
        None,
    ),
    entry(
        "skill install",
        "[--from DIR | --archive FILE] [--dir PATH] [--execute]",
        &[],
        "local-change",
        "Install the matching automation skill",
        "skill install",
        None,
    ),
    entry(
        "skill rollback",
        "[--dir PATH] [--execute]",
        &[],
        "local-change",
        "Restore the previous skill",
        "skill rollback",
        None,
    ),
    entry(
        "discover",
        "--interface LOCAL_PRIVATE_IPV4",
        &["LOCAL_PRIVATE_IPV4"],
        "read",
        "Discover hubs on one local interface",
        "discover --interface 192.168.1.10",
        None,
    ),
    entry(
        "login",
        "[--prompt]",
        &[],
        "session",
        "Reuse the current session or prompt privately",
        "login",
        None,
    ),
    entry(
        "upgrade",
        "VERSION [--archive FILE] [--execute]",
        &["VERSION"],
        "local-change",
        "Check a native package before replacing this executable",
        "upgrade VERSION",
        None,
    ),
    entry(
        "rollback",
        "[--execute]",
        &[],
        "local-change",
        "Restore the previous executable",
        "rollback",
        None,
    ),
    entry(
        "room environment",
        "[ROOM] [--days 7|30|90]",
        &[],
        "read",
        "Room temperature and humidity with data quality",
        "room environment",
        None,
    ),
    entry(
        "health report",
        "",
        &[],
        "read",
        "Report battery, offline and rule impact",
        "health report",
        None,
    ),
    entry(
        "bridge template",
        "KIND DEVICE SIID IID [--writable | --levels HIGH LOW]",
        &["KIND", "DEVICE", "SIID", "IID"],
        "read",
        "Generate a private Geek binding preview from available ports",
        "bridge template brightness Desk 2 2 --levels 60 15",
        None,
    ),
    entry(
        "automation replay",
        "NAME_OR_ID [--minutes N] [--limit N]",
        &["NAME_OR_ID"],
        "read",
        "Inspect recorded native rule events without executing actions",
        "automation replay Morning",
        None,
    ),
    entry(
        "rules suggest",
        "TEMPLATE ROOM",
        &["TEMPLATE", "ROOM"],
        "read",
        "Match room devices to a redacted template",
        "rules suggest light.json Bedroom",
        None,
    ),
    entry(
        "rules rehearse",
        "SCENARIO GRAPH...",
        &["SCENARIO", "GRAPH"],
        "read",
        "Simulate multiple enabled rules together",
        "rules rehearse motion.json entry.json light.json",
        None,
    ),
    entry(
        "rules archive",
        "DIR",
        &["DIR"],
        "read",
        "Create a daily private backup and restorable local revisions",
        "rules archive private",
        None,
    ),
    entry(
        "rules layout",
        "ID [--dir DIR]",
        &["ID"],
        "rule-plan",
        "Preview selective card layout",
        "rules layout demo",
        None,
    ),
    entry(
        "rules migrate",
        "OLD_DID NEW_DID [ID...] [--map FILE] [--dir DIR] [--export DIR]",
        &["OLD_DID", "NEW_DID"],
        "rule-plan",
        "Validate device replacement across rules",
        "rules migrate old new demo",
        None,
    ),
    entry(
        "rules restore",
        "FILE",
        &["FILE"],
        "rule-plan",
        "Preview restoring a local revision",
        "rules restore saved.json",
        None,
    ),
    entry(
        "rules history",
        "ID [--dir DIR]",
        &["ID"],
        "offline",
        "Inspect private revisions",
        "rules history demo",
        None,
    ),
    entry(
        "rules copy",
        "FILE BINDINGS NAME [--export DIR]",
        &["FILE", "BINDINGS", "NAME"],
        "rule-plan",
        "Preview a rule with new device bindings",
        "rules copy room.json bindings.json Bedroom",
        None,
    ),
    entry(
        "rules template",
        "ID FILE",
        &["ID", "FILE"],
        "read",
        "Create a reusable local rule template",
        "rules template demo room.json",
        None,
    ),
    entry(
        "rules diff",
        "LEFT [RIGHT]",
        &["LEFT"],
        "read",
        "Compare two local rules or one file to the hub",
        "rules diff old.rule new.rule",
        None,
    ),
    entry(
        "rules simulate",
        "GRAPH SCENARIO.json",
        &["GRAPH"],
        "read",
        "Replay synthetic inputs on a graph file or ID",
        "rules simulate demo events.json",
        None,
    ),
    entry(
        "rules compare",
        "BEFORE AFTER SCENARIO.json",
        &["BEFORE", "AFTER"],
        "read",
        "Compare actions under the same inputs",
        "rules compare old.json new.json events.json",
        None,
    ),
    entry(
        "rules render",
        "GRAPH FILE [--before GRAPH] [--trace FILE]",
        &["GRAPH", "FILE"],
        "read",
        "Export SVG, PNG or Mermaid from a rule",
        "rules render demo flow.svg",
        None,
    ),
    entry(
        "rules investigate",
        "DEVICE_OR_RULE [--minutes N]",
        &["DEVICE_OR_RULE"],
        "read",
        "Trace possible connections between rule logs",
        "rules investigate demo --minutes 60",
        None,
    ),
    entry(
        "rules map",
        "FILE [--backup FILE]",
        &["FILE"],
        "read",
        "Map home rules, devices and shared variables",
        "rules map home.svg",
        None,
    ),
    entry(
        "network audit",
        "",
        &[],
        "read",
        "Check permitted, attempted and blocked network uses",
        "network audit",
        None,
    ),
    entry(
        "bridge",
        "status [NAME]",
        &[],
        "read",
        "Inspect pinned Geek Edition cards without triggering them",
        "bridge status",
        None,
    ),
    entry(
        "bridge reset",
        "NAME",
        &[],
        "device",
        "Clear only a stalled read marker after independent inspection",
        "bridge reset Study",
        Some("mijia_control"),
    ),
    entry(
        "bridge refresh",
        "NAME",
        &[],
        "device",
        "Refresh a card via its request variable",
        "bridge refresh Study",
        Some("mijia_control"),
    ),
    entry(
        "bridge set",
        "NAME on|off|PRESET",
        &[],
        "device",
        "Use a pinned lamp bridge with independent readback",
        "bridge set Desk off",
        Some("mijia_control"),
    ),
    entry(
        "routes",
        "[DEVICE]",
        &[],
        "read",
        "Inspect routing and outages",
        "routes",
        None,
    ),
    entry(
        "metrics",
        "[DEVICE]",
        &[],
        "read",
        "Review control evidence, latency and availability",
        "metrics",
        None,
    ),
    entry(
        "automation explain",
        "[RULE]",
        &[],
        "read",
        "Explain local decisions and holds",
        "automation explain",
        None,
    ),
    entry(
        "automation replay",
        "GRAPH_ID [--minutes N]",
        &[],
        "read",
        "Read a Geek trace, never replay a command",
        "automation replay demo",
        None,
    ),
    entry(
        "automation conflicts",
        "[--evidence]",
        &[],
        "read",
        "Static rule checks plus local policy diagnostics",
        "automation conflicts",
        None,
    ),
    entry(
        "automation lint",
        "[PRIVATE_FILE]",
        &[],
        "read",
        "Check the active policy, or validate a private file without connecting",
        "automation lint",
        None,
    ),
    entry(
        "automation simulate",
        "FILE",
        &[],
        "read",
        "Simulate synthetic frames with the local policy",
        "automation simulate frames.json",
        None,
    ),
    entry(
        "automation pause",
        "device|rule TARGET",
        &[],
        "device",
        "Pause a policy target",
        "automation pause rule study",
        None,
    ),
    entry(
        "automation resume",
        "device|rule TARGET",
        &[],
        "device",
        "Resume without replaying old requests",
        "automation resume rule study",
        None,
    ),
    entry(
        "automation acknowledge",
        "device|rule TARGET",
        &[],
        "device",
        "Clear isolation only after manual reconciliation",
        "automation acknowledge rule study",
        None,
    ),
    entry(
        "ac comfort",
        "[DEVICE]",
        &[],
        "read",
        "Inspect configured thermostats and measured temperatures",
        "ac comfort",
        None,
    ),
    entry(
        "ac stats",
        "DEVICE [--days N]",
        &[],
        "read",
        "Daily indoor unit observations in local time",
        "ac stats Study --days 7",
        None,
    ),
    entry(
        "room status",
        "[ROOM]",
        &[],
        "read",
        "Group measured presence evidence by gateway room",
        "room status",
        None,
    ),
    entry(
        "scene run",
        "FILE",
        &[],
        "device",
        "Preflight ordered conditional VRF and device actions",
        "scene run plan.json",
        None,
    ),
    entry(
        "stats",
        "DEVICE [PROPERTY] [--days N]",
        &[],
        "read",
        "Compute bounded observed changes and trends",
        "stats Desk light/on",
        None,
    ),
    entry(
        "diagnose",
        "[--expired-cert]",
        &[],
        "read",
        "Inspect service, certificate, devices, bridge and network",
        "diagnose",
        None,
    ),
    entry(
        "benchmark",
        "[COUNT]",
        &[],
        "read",
        "Measure repeated read latency in an open MCP connection",
        "benchmark 5",
        None,
    ),
    entry(
        "backup",
        "NEW_PATH",
        &[],
        "file",
        "Export a private rule snapshot without live variable values",
        "backup rules.json",
        None,
    ),
    entry(
        "backup diff",
        "A B",
        &[],
        "offline",
        "Compare private exports offline",
        "backup diff a.json b.json",
        None,
    ),
    entry(
        "alias list",
        "",
        &[],
        "read",
        "List native AC and registered aliases",
        "alias list",
        None,
    ),
    entry(
        "ble",
        "FILE",
        &[],
        "offline",
        "Validate local BLE observations offline",
        "ble samples.json",
        None,
    ),
    entry(
        "lan",
        "list|check NAME",
        &[],
        "read",
        "Inspect a private Yeelight LAN binding",
        "lan list",
        None,
    ),
    entry(
        "lan set",
        "NAME on|off",
        &[],
        "device",
        "Explicit LAN operation on a pinned target",
        "lan set Desk off",
        None,
    ),
    entry(
        "completion",
        "powershell|bash|zsh",
        &[],
        "offline",
        "Generate shell completion commands offline",
        "completion powershell",
        None,
    ),
    entry(
        "cert",
        "status|doctor",
        &[],
        "read",
        "Inspect issuer, expiry and renewal health",
        "cert status",
        Some("mijia_status"),
    ),
    entry(
        "offline",
        "[DEVICE PROPERTY]",
        &[],
        "read",
        "Check independent local data paths with an optional cold roster probe",
        "offline",
        Some("mijia_status"),
    ),
    entry(
        "health",
        "",
        &[],
        "read",
        "Inspect local health and measured VRF states",
        "health",
        Some("mijia_status"),
    ),
    entry(
        "automation",
        "[status]",
        &[],
        "read",
        "Show local policy, last evaluations and pauses",
        "automation status",
        Some("mijia_status"),
    ),
    entry(
        "events",
        "[--cursor TOKEN]",
        &[],
        "read",
        "Read recent local device events without raw payloads",
        "events",
        Some("mijia_status"),
    ),
    entry(
        "watch",
        "[--limit N] [--cursor TOKEN]",
        &[],
        "read",
        "Watch local event pages at two second intervals (default 10 pages)",
        "watch --limit 3",
        Some("mijia_status"),
    ),
    entry(
        "ac history",
        "DEVICE [--days N|--minutes N] [--limit N]",
        &[],
        "read",
        "Read VRF samples and bounded runtime estimate",
        "ac history Studio --days 7",
        Some("mijia_status"),
    ),
    entry(
        "status",
        "",
        &[],
        "read",
        "Verify the existing gateway session",
        "status",
        Some("mijia_status"),
    ),
    entry(
        "version",
        "",
        &[],
        "read",
        "Compare the service and local tool catalogs",
        "version",
        None,
    ),
    entry(
        "doctor",
        "[--local] [--with-readings] [--minutes N] [--refresh]",
        &[],
        "read",
        "Check service, local sources and rule health",
        "doctor --with-readings",
        Some("mijia_health_check"),
    ),
    entry(
        "devices",
        "[FILTERS] [--fields KEY,...]",
        &[],
        "read",
        "Find devices and select output columns",
        "devices --room Studio --fields name,online",
        Some("mijia_get_devices"),
    ),
    entry(
        "sources",
        "[FILTERS]",
        &[],
        "read",
        "Inspect read and push eligibility",
        "sources --refresh",
        Some("mijia_get_data_sources"),
    ),
    entry(
        "lights",
        "[--on|--off] [--room NAME] [--group NAME] [--query TEXT] [--capability FILTER] [--fresh] [--refresh]",
        &[],
        "read",
        "Summarize lights and report unknown states",
        "lights --on --fresh",
        Some("mijia_get_properties"),
    ),
    entry(
        "get",
        "DEVICE [PROPERTY...] [--fresh] [--refresh] [--allow-ha]",
        &["device"],
        "read",
        "Read selected properties from the local hub",
        "get Desk light/brightness --fresh",
        Some("mijia_get_properties"),
    ),
    entry(
        "capabilities",
        "[DEVICE] [--refresh]",
        &[],
        "read",
        "Show eligible controls, units, limits and enum lists",
        "capabilities Desk",
        Some("mijia_control_capabilities"),
    ),
    entry(
        "ac",
        "[DEVICE|A,B|all [PROPERTY VALUE ...]] | batch JSON_ARRAY_OR_FILE | preset list|save NAME ...|NAME",
        &[],
        "device",
        "Read VRF units, preview plans or use a pinned preset",
        "ac Studio temperature 24 --dry-run",
        Some("mijia_climate"),
    ),
    entry(
        "set",
        "DEVICE PROPERTY VALUE",
        &["device", "property", "value"],
        "device",
        "Preview an explicit property value",
        "set Desk light/brightness 30",
        Some("mijia_control"),
    ),
    entry(
        "action",
        "DEVICE ACTION [ARG...]",
        &["device", "action"],
        "device",
        "Preview an allowed device action",
        "action Speaker play-control/pause",
        Some("mijia_control"),
    ),
    entry(
        "batch",
        "JSON_ARRAY_OR_FILE",
        &["items"],
        "device",
        "Preflight up to 32 controls in order",
        "batch scene.json",
        Some("mijia_control"),
    ),
    entry(
        "scene",
        "NAME [JSON_ARRAY_OR_FILE]",
        &["name"],
        "device",
        "Preview a temporary or saved scene",
        "scene Reading",
        Some("mijia_control"),
    ),
    entry(
        "scene save",
        "NAME JSON_ARRAY_OR_FILE",
        &["name", "items"],
        "local-file",
        "Save a private scene after previewing its exact targets",
        "scene save Reading scene.json",
        Some("mijia_control"),
    ),
    entry(
        "scene list",
        "",
        &[],
        "offline",
        "List saved local scenes",
        "scene list",
        None,
    ),
    entry(
        "snapshot",
        "[FILTERS] [--issues] [--fresh] [--allow-ha]",
        &[],
        "read",
        "Capture local state with per-field diagnostics",
        "snapshot --issues",
        Some("mijia_snapshot"),
    ),
    entry(
        "compare",
        "BEFORE AFTER",
        &["before", "after"],
        "read",
        "Compare snapshots from one session",
        "compare snap1 snap2",
        Some("mijia_compare_snapshot"),
    ),
    entry(
        "history",
        "DEVICE [PROPERTY] [--days 1..365|--minutes 1..525600] [--limit 1..500] [--bucket hour|day|month]",
        &["device"],
        "read",
        "Summarize observations and retention gaps",
        "history Sensor temperature --days 7",
        Some("mijia_get_history"),
    ),
    entry(
        "rules trace",
        "NAME_OR_ID [--minutes 1..10080] [--limit 1..500] [--fresh] [--refresh]",
        &["rule"],
        "read",
        "Separate rule log evidence from current conditions",
        "rules trace Morning --minutes 60",
        Some("mijia_trace"),
    ),
    entry(
        "rules pull",
        "[ID...] [--dir PATH]",
        &[],
        "local-file",
        "Download rules without overwriting divergent edits",
        "rules pull demo --dir rules",
        Some("mijia_get_graph"),
    ),
    entry(
        "rules status",
        "[--dir PATH]",
        &[],
        "read",
        "Compare local revisions with the gateway",
        "rules status --dir rules",
        Some("mijia_get_graph"),
    ),
    entry(
        "rules check",
        "[ID...]",
        &[],
        "read",
        "Verify lossless format round trips",
        "rules check demo",
        None,
    ),
    entry(
        "rules push",
        "FILE... [--dry-run]",
        &["files"],
        "rule-write",
        "Write rules unless --dry-run is present",
        "rules push rules/demo.rule --dry-run",
        Some("mijia_put_graph_text"),
    ),
    entry(
        "rules call",
        "TOOL [JSON]",
        &["tool"],
        "tool-dependent",
        "Forward exact MCP arguments. No implicit preview. Login and disconnect are excluded",
        "rules call mijia_status",
        None,
    ),
    entry(
        "list",
        "[--limit 1..100] [--offset N]",
        &[],
        "offline",
        "Page through CLI commands without connecting",
        "list --limit 5 --offset 0",
        None,
    ),
    entry(
        "help",
        "[COMMAND]",
        &[],
        "offline",
        "Show task arguments and safety requirements",
        "help rules trace --json",
        None,
    ),
    entry(
        "schema",
        "TOOL",
        &["tool"],
        "offline",
        "Print a bundled MCP tool definition",
        "schema mijia_get_devices",
        None,
    ),
];

const FILTERS: &str = "[--room NAME] [--category KIND] [--query TEXT] [--group NAME] [--capability FILTER] [--online|--offline] [--refresh]";

impl Entry {
    fn usage(&self) -> String {
        let mut line = format!(
            "mijia {} {}",
            self.name,
            self.args.replace("[FILTERS]", FILTERS)
        )
        .trim_end()
        .to_owned();
        if self.risk == "rule-plan" {
            line.push_str(" [--dry-run | --execute --plan DIGEST]");
        }
        if self.risk == "device" {
            line.push_str(" [--dry-run|--execute]");
        }
        if !self.name.starts_with("rules ") || self.name == "rules trace" {
            line.push_str(" [--json]");
            if !matches!(
                self.name.split_whitespace().next(),
                Some(
                    "list"
                        | "help"
                        | "schema"
                        | "setup"
                        | "upgrade"
                        | "rollback"
                        | "discover"
                        | "agent"
                        | "login"
                        | "demo"
                        | "skill"
                )
            ) && self.name != "bridge template"
            {
                line.push_str(" [--verbose]");
            }
        }
        line
    }

    fn summary(&self) -> Value {
        json!({"name":self.name,"summary":self.summary,"risk":self.risk})
    }

    fn describe(&self) -> Value {
        let mut def = self.summary();
        def["usage"] = json!(self.usage());
        def["required"] = json!(self.required);
        def["arguments"] = json!(self.args.replace("[FILTERS]", FILTERS));
        def["examples"] = json!([format!("mijia {}", self.example)]);
        def["previewByDefault"] =
            json!(matches!(self.risk, "device" | "rule-plan" | "local-change"));
        def["supportsDryRun"] = json!(matches!(
            self.risk,
            "device" | "rule-write" | "rule-plan" | "local-change"
        ));
        def["requiresExecute"] =
            json!(matches!(self.risk, "device" | "rule-plan" | "local-change"));
        if let Some(tool) = self.tool {
            def["tool"] = json!(tool);
        }
        if self.name == "devices" {
            def["fields"] = json!(DEVICE_FIELDS);
        }
        if self.name == "ac" {
            def["examples"] = json!([
                "mijia ac",
                "mijia ac Studio",
                "mijia ac Studio temperature 24 --dry-run",
                "mijia ac 主卧 模式 制冷",
                "mijia ac 主卧 制冷 26 低风 开机 --dry-run",
                "mijia ac all power off --dry-run",
                "mijia ac preset save night Studio temperature 26 fan low"
            ]);
            def["writeRequired"] = json!(["device", "property", "value"]);
            def["properties"] = json!({
                "power":["off","on"],"mode":{"0":"cool","1":"heat","2":"fan","3":"dry"},
                "fan":{"0":"auto","1":"low","2":"medium","3":"high"},
                "temperature":{"unit":"°C","min":16,"max":32,"step":1},
                "readOnly":["roomTemperature","fault"]
            });
        }
        def
    }
}

fn page(entries: &[Entry], offset: usize, limit: usize) -> Value {
    let commands = entries
        .iter()
        .skip(offset)
        .take(limit)
        .map(Entry::summary)
        .collect::<Vec<_>>();
    let next = offset.saturating_add(commands.len());
    json!({"version":env!("CARGO_PKG_VERSION"),"commands":commands,"count":commands.len(),
        "total":entries.len(),"offset":offset,"limit":limit,"nextOffset":(next<entries.len()).then_some(next)})
}

fn listing(args: &[&str]) -> Parsed<Value> {
    let (mut limit, mut offset) = (None, None);
    let mut iter = args.iter();
    while let Some(key) = iter.next() {
        let n = iter
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or("list options require non-negative numbers")?;
        match *key {
            "--limit" if limit.is_none() && (1..=100).contains(&n) => limit = Some(n),
            "--offset" if offset.is_none() => offset = Some(n),
            _ => return Err("expected list [--limit 1..100] [--offset N]"),
        }
    }
    Ok(page(ENTRIES, offset.unwrap_or(0), limit.unwrap_or(10)))
}

fn detail(words: &[&str]) -> Parsed<Value> {
    match words {
        [] => return Ok(page(ENTRIES, 0, ENTRIES.len())),
        [root @ ("rules" | "agent" | "skill")] => {
            let prefix = format!("{root} ");
            return Ok(json!({"name":root,"commands":ENTRIES.iter()
            .filter(|e| e.name.starts_with(&prefix)).map(Entry::summary).collect::<Vec<_>>()}));
        }
        _ => {}
    }
    let key = match words {
        ["tools"] => "version".into(),
        ["cert", "doctor" | "status"] => "cert".into(),
        ["automation", "status"] => "automation".into(),
        ["ac", "preset" | "batch" | "all"] => "ac".into(),
        ["trace"] => "rules trace".into(),
        _ => words.join(" "),
    };
    ENTRIES
        .iter()
        .find(|e| e.name == key)
        .map(Entry::describe)
        .ok_or("unknown command, see mijia list")
}

fn help(value: Value, json: bool) -> String {
    if json {
        return value.to_string();
    }
    if let Some(commands) = value["commands"].as_array() {
        let mut text = String::new();
        for cmd in commands {
            if let Some(entry) = ENTRIES.iter().find(|e| e.name == cmd["name"]) {
                text.push_str(&entry.usage());
                text.push('\n');
            }
        }
        text.push_str("mijia-geek-mcp [--http | --env-file PATH --http | --version | --help]\n\
            Client commands use OH_MY_SAGE_URL and OH_MY_SAGE_TOKEN or the configured profile.\n\
            Device control previews by default. Only --execute can send device commands.\n\
            Rules push requires --dry-run for preview. Rules call follows the named tool directly.\n\
            Use mijia help COMMAND for examples and mijia schema TOOL for arguments.\n\
            The full binary defaults to offline stdio. Live access requires MIJIA_LIVE_GATEWAY=1.\n\
            Gateway writes require GATEWAY_URL and a verified MIJIA_TRUSTED_HUB_DID.\n\
            Automatic login requires MIJIA_AUTO_LOGIN=1 and a private MIJIA_ACCOUNT_FILE.\n\
            Enter a code only at the private login prompt. Never put it in arguments.");
        return text;
    }
    let mut lines = vec![
        value["usage"].as_str().unwrap().to_owned(),
        value["summary"].as_str().unwrap().to_owned(),
    ];
    if value["requiresExecute"] == true {
        lines.push("Control previews by default. Pass --execute only after review.".into());
    }
    if value["name"] == "ac" {
        lines.push("power on/off, mode cool/heat/fan/dry, temperature 16..32 °C, fan auto/low/medium/high. Room temperature and fault are read-only.".into());
    }
    if value["name"] == "devices" {
        lines.push(format!(
            "Available fields include {}",
            DEVICE_FIELDS.join(", ")
        ));
    }
    for example in value["examples"].as_array().unwrap() {
        lines.push(format!("  {}", example.as_str().unwrap()));
    }
    lines.join("\n")
}

pub(crate) fn render(input: &[String]) -> Parsed<String> {
    let json = input.iter().any(|s| s == "--json");
    let args = input
        .iter()
        .map(String::as_str)
        .filter(|s| *s != "--json")
        .collect::<Vec<_>>();
    if args.iter().any(|s| matches!(*s, "--help" | "-h")) {
        let names = match args.as_slice() {
            ["rules", sub, ..] if !sub.starts_with('-') => &args[..2],
            [verb, sub, ..] if ENTRIES.iter().any(|e| e.name == format!("{verb} {sub}")) => {
                &args[..2]
            }
            [first, ..] if !first.starts_with('-') => &args[..1],
            _ => &[],
        };
        return Ok(help(detail(names)?, json));
    }
    match args.as_slice() {
        ["completion", shell] if !json => {
            let mut roots = ENTRIES
                .iter()
                .filter_map(|e| e.name.split_whitespace().next())
                .collect::<Vec<_>>();
            roots.sort_unstable();
            roots.dedup();
            let choices = roots.join(" ");
            match *shell {
                "powershell" | "pwsh" => Ok(format!(
                    "Register-ArgumentCompleter -Native -CommandName mijia -ScriptBlock {{param($wordToComplete,$commandAst,$cursorPosition) '{choices}'.Split(' ') | Where-Object {{ $_.StartsWith($wordToComplete) }} }}"
                )),
                "bash" => Ok(format!("complete -W '{choices}' mijia")),
                "zsh" => Ok(format!(
                    "compdef '_arguments \"1:command:({choices})\"' mijia"
                )),
                _ => Err("supported shells: powershell, bash, zsh"),
            }
        }
        ["list", rest @ ..] => Ok(listing(rest)?.to_string()),
        ["help", rest @ ..] => Ok(help(detail(rest)?, json)),
        ["schema", name] => {
            let key = if name.starts_with("mijia_") {
                name.to_string()
            } else {
                format!("mijia_{name}")
            };
            let definition = mijia_mcp::client::tool_definition(&key)
                .ok_or("unknown MCP tool, see mijia help COMMAND --json")?;
            Ok(if json {
                definition.to_string()
            } else {
                format!("{definition:#}")
            })
        }
        _ => Err("expected schema TOOL"),
    }
}
#[test]
fn setup_subcommands_have_offline_parent_help() {
    for root in ["agent", "skill"] {
        let group = detail(&[root]).unwrap();
        assert!(group["commands"].as_array().unwrap().len() >= 2);
        assert!(help(group, false).contains(&format!("mijia {root} install")));
    }
}
