use crate::camera::Settings as Camera;
use mijia_gateway::transport::WebSocketConnector;
use mijia_mcp::{http::Options, tools::gateway_url};
use std::collections::HashMap;
use zeroize::Zeroizing;

pub struct Gateway {
    pub history: (u32, u32),
    pub activity: bool,
    pub monitoring: mijia_mcp::tools::Monitoring,
    pub network: mijia_gateway::network::Policy,
    pub bridge: Option<String>,
    pub automation: (Option<String>, Option<String>),
    pub address: Option<String>,
    pub connector: Option<WebSocketConnector>,
    pub camera: Option<Camera>,
    pub reader: Option<std::sync::Arc<dyn mijia_service::telemetry::Reader>>,
    pub automatic: Option<crate::account::Automatic>,
}

pub enum Command {
    Version,
    Help,
    Stdio(Gateway),
    Http(Options, Gateway),
    Files(crate::files::Command),
    Client(crate::cli::Command),
}

pub fn parse(
    args: &[String],
    env: impl Fn(&str) -> Option<String>,
) -> Result<Command, &'static str> {
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--version" | "-v" | "-V"))
    {
        return Ok(Command::Version);
    }
    if args
        .first()
        .is_some_and(|s| matches!(s.as_str(), "help" | "list" | "schema" | "completion"))
        || args
            .iter()
            .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        return Ok(Command::Help);
    }
    if let Some(command) = crate::cli::Command::parse(args)? {
        return Ok(Command::Client(command));
    }
    if let [verb, args @ ..] = args
        && verb == "rules"
    {
        return crate::files::Command::parse(args).map(Command::Files);
    }
    if let [flag, path, mode] = args
        && flag == "--env-file"
        && mode == "--http"
    {
        let file =
            std::fs::File::open(path).map_err(|_| "cannot read local service configuration")?;
        if !file
            .metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() < 65_536)
        {
            return Err("invalid local service file");
        }
        let mut input = Zeroizing::new(String::new());
        use std::io::Read;
        file.take(65_536)
            .read_to_string(&mut input)
            .map_err(|_| "invalid configuration encoding")?;
        let settings = service_settings(&input)?;
        return server(true, |key| settings.get(key).map(|v| v.to_string()));
    }
    if args == ["--stdio"] {
        return server(false, |key| {
            if key == "MCP_TRANSPORT" {
                None
            } else {
                env(key)
            }
        });
    }
    if args.iter().any(|arg| arg != "--http") {
        return Err("unsupported argument; see --help");
    }
    server(!args.is_empty(), env)
}

fn server(http: bool, env: impl Fn(&str) -> Option<String>) -> Result<Command, &'static str> {
    let address = env("GATEWAY_URL")
        .filter(|s| !s.trim().is_empty())
        .as_deref()
        .map(gateway_url)
        .transpose()
        .map_err(|_| "invalid GATEWAY_URL")?;
    let connector = if env("MIJIA_LIVE_GATEWAY").as_deref() == Some("1") {
        Some(
            WebSocketConnector::new(address.as_deref(), env("MIJIA_TRUSTED_HUB_DID"))
                .map_err(|_| "invalid GATEWAY_URL or MIJIA_TRUSTED_HUB_DID")?,
        )
    } else {
        None
    };
    let reader = if let Some(path) = env("MIJIA_LOCAL_READER_FILE").filter(|p| !p.is_empty()) {
        let did = env("MIJIA_TRUSTED_HUB_DID").ok_or("reader requires verified hub")?;
        let file = std::path::Path::new(&path);
        if connector.is_none() || address.is_none() || !file.is_absolute() {
            return Err("reader requires a live pinned hub and private file");
        }
        let raw = crate::account::read_bounded(file, 131072)
            .map_err(|_| "cannot read private reader settings")?;
        let adapter = mijia_gateway::reader::LocalReader::new(&raw, &did)
            .map_err(|_| "invalid private reader settings")?;
        Some(std::sync::Arc::new(adapter) as std::sync::Arc<dyn mijia_service::telemetry::Reader>)
    } else {
        None
    };
    let renewal = match env("MIJIA_MIPS_AUTO_RENEW").as_deref() {
        Some("1") => true,
        Some("0" | "") | None => false,
        _ => return Err("invalid MIJIA_MIPS_AUTO_RENEW"),
    };
    let vrf = env("MIJIA_VRF_FILE").filter(|v| !v.is_empty());
    let mips = env("MIJIA_MIPS_IDENTITY_DIR").filter(|v| !v.is_empty());
    if renewal && mips.is_none() {
        return Err("MIPS renewal requires an independent identity");
    }
    let reader = if vrf.is_some() || mips.is_some() || reader.is_some() {
        use mijia_gateway::{
            local::{Central, Local},
            vrf::Vrf,
        };
        use std::{path::Path, sync::Arc};
        let trusted =
            env("MIJIA_TRUSTED_HUB_DID").ok_or("direct local access requires a verified hub")?;
        if connector.is_none() || address.is_none() {
            return Err("direct local access requires explicit live gateway");
        }
        let read = |path: &Path| {
            if !path.is_absolute() {
                return Err("native configuration requires absolute path");
            }
            crate::account::read_bounded(path, 256 * 1024)
                .map_err(|_| "cannot read private local settings")
        };
        let vrf = vrf
            .map(|path| {
                Vrf::new(&read(Path::new(&path))?, &trusted)
                    .map(Arc::new)
                    .map_err(|_| "invalid VRF binding")
            })
            .transpose()?;
        let mips = mips
            .map(|path| {
                let dir = std::path::PathBuf::from(path);
                Central::new(&read(&dir.join("hub.json"))?, dir, &trusted)
                    .map(|c| Arc::new(c.with_renewal(renewal)))
                    .map_err(|_| "invalid native MIPS binding")
            })
            .transpose()?;
        Some(Arc::new(
            Local::new(mips, vrf, reader).map_err(|_| "incompatible local transport settings")?,
        ) as Arc<dyn mijia_service::telemetry::Reader>)
    } else {
        reader
    };
    let days = env("OH_MY_SAGE_HISTORY_DAYS")
        .map_or(Ok(0), |s| s.parse::<u32>())
        .ok()
        .filter(|n| *n <= 365)
        .ok_or("invalid OH_MY_SAGE_HISTORY_DAYS")?;
    let rows = env("OH_MY_SAGE_HISTORY_MAX_ROWS")
        .map_or(Ok(200_000), |s| s.parse::<u32>())
        .ok()
        .filter(|n| (1000..=1_000_000).contains(n))
        .ok_or("invalid OH_MY_SAGE_HISTORY_MAX_ROWS")?;
    let activity = match env("MIJIA_ACTIVITY_LOG").as_deref() {
        None | Some("0") => false,
        Some("1") if days > 0 => true,
        _ => return Err("MIJIA_ACTIVITY_LOG requires 0 or 1 and enabled history"),
    };
    let monitoring = if let Some(file) = env("MIJIA_HEALTH_POLICY_FILE") {
        let path = std::path::Path::new(&file);
        if !path.is_absolute() {
            return Err("private health policy requires an absolute path");
        }
        let data = crate::account::read_bounded(path, 65536)
            .map_err(|_| "cannot read private health policy")?;
        mijia_mcp::tools::Monitoring::parse(&data).map_err(|_| "invalid private health policy")?
    } else {
        Default::default()
    };
    let gateway = Gateway {
        monitoring,
        activity,
        history: (days, rows),
        network: mijia_gateway::network::Policy::parse(&env)?,
        bridge: env("MIJIA_BRIDGE_FILE"),
        automation: (env("MIJIA_AUTOMATION_FILE"), env("MIJIA_TRUSTED_HUB_DID")),
        reader,
        automatic: crate::account::configured(&env, address.as_deref(), connector.is_some())?,
        address,
        connector,
        camera: crate::camera::configured(&env)?,
    };
    if http || env("MCP_TRANSPORT").is_some_and(|v| v.eq_ignore_ascii_case("http")) {
        return Ok(Command::Http(Options::parse(env)?, gateway));
    }
    Ok(Command::Stdio(gateway))
}

// Read only the installer's literal fields without process-wide environment
// mutation, shell expansion, inherited bearer tokens or arbitrary .env keys.
fn service_settings(input: &str) -> Result<HashMap<&str, &str>, &'static str> {
    let mut settings = HashMap::new();
    for line in input.trim_start_matches('\u{feff}').lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, value) = line
            .split_once('=')
            .ok_or("invalid local service setting")?;
        if !matches!(
            name,
            "MCP_HTTP_HOST"
                | "MCP_HTTP_PORT"
                | "GATEWAY_URL"
                | "MCP_AUTH_TOKEN"
                | "MIJIA_AUTO_LOGIN"
                | "MIJIA_ACCOUNT_FILE"
                | "MIJIA_BRIDGE_FILE"
                | "MIJIA_ACCESS_DIR"
                | "MIJIA_LOCAL_API"
                | "MIJIA_ACTIVITY_LOG"
                | "MIJIA_HEALTH_POLICY_FILE"
                | "OH_MY_SAGE_HISTORY_DAYS"
                | "OH_MY_SAGE_HISTORY_MAX_ROWS"
                | "MIJIA_STRICT_LOCAL"
                | "MIJIA_ALLOW_LOGIN"
                | "MIJIA_ALLOW_MODELS"
                | "MIJIA_ALLOW_CERT"
                | "MIJIA_ALLOW_CAMERA"
                | "MIJIA_AUTOMATION_FILE"
                | "MIJIA_VRF_FILE"
                | "MIJIA_MIPS_IDENTITY_DIR"
                | "MIJIA_MIPS_AUTO_RENEW"
                | "MIJIA_LOCAL_READER_FILE"
                | "MIJIA_LIVE_GATEWAY"
                | "MIJIA_TRUSTED_HUB_DID"
                | "MIJIA_CAMERA_CALIBRATION"
                | "MIJIA_CAMERA_ZOOM_DID"
                | "MIJIA_CAMERA_MAX_DID"
                | "MIJIA_CAMERA_RELAY_KEY"
                | "MIJIA_CAMERA_WIFI_KEY"
                | "MIJIA_CAMERA_WIFI_DIDS"
                | "MIJIA_CAMERA_TRAFFIC_KEY"
                | "MIJIA_CAMERA_PREWARM"
                | "MIJIA_CAMERA_RETURN_GRAPH"
                | "MIJIA_CAMERA_VISION_FILE"
                | "MIJIA_CAMERA_AUTO_ALIGN"
                | "MIJIA_CAMERA_CREDENTIALS"
                | "MIJIA_CAMERA_DID"
        ) || settings.insert(name, value).is_some()
        {
            return Err("unexpected or duplicate service setting");
        }
    }
    if settings.get("MCP_HTTP_HOST") != Some(&"127.0.0.1")
        || !settings.contains_key("MCP_HTTP_PORT")
    {
        return Err("local services require loopback and port settings");
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn options_do_not_start_the_server_or_require_login() {
        assert!(matches!(
            parse(&[], |_| None),
            Ok(Command::Stdio(Gateway {
                address: None,
                connector: None,
                camera: None,
                reader: None,
                automatic: None,
                ..
            }))
        ));
        assert!(matches!(
            parse(&["--http".into()], |_| None),
            Ok(Command::Http(
                _,
                Gateway {
                    address: None,
                    connector: None,
                    camera: None,
                    reader: None,
                    automatic: None,
                    ..
                }
            ))
        ));
        assert!(matches!(
            parse(&[], |key| (key == "MCP_TRANSPORT").then(|| "http".into())),
            Ok(Command::Http(
                _,
                Gateway {
                    address: None,
                    connector: None,
                    camera: None,
                    reader: None,
                    automatic: None,
                    ..
                }
            ))
        ));
        assert!(matches!(
            parse(&["--version".into()], |_| panic!()),
            Ok(Command::Version)
        ));
        assert!(matches!(
            parse(&["--help".into()], |_| panic!()),
            Ok(Command::Help)
        ));
        assert!(parse(&[], |key| (key == "GATEWAY_URL").then(|| "invalid".into())).is_err());
        let bare = |key: &str| (key == "GATEWAY_URL").then(|| "127.0.0.1:4321/".into());
        assert!(
            matches!(parse(&[],bare),Ok(Command::Stdio(Gateway {address:Some(s), connector:None, camera:None, reader:None,automatic:None,..})) if s=="http://127.0.0.1:4321")
        );
        assert!(
            matches!(parse(&["--http".into()],bare),Ok(Command::Http(_,Gateway {address:Some(s), connector:None, camera:None, reader:None,automatic:None,..})) if s=="http://127.0.0.1:4321")
        );
        for bad in [
            "http:///missing",
            "hub.invalid:80",
            "127.0.0.1:0",
            "ftp://hub.invalid",
        ] {
            assert!(parse(&[], |key| (key == "GATEWAY_URL").then(|| bad.to_owned())).is_err());
        }
    }

    #[test]
    fn real_gateway_requires_exact_opt_in_and_never_reads_a_login_code() {
        for value in ["1", "0", "", "true", "yes", " 1", "1 "] {
            let env = |key: &str| match key {
                "MIJIA_LIVE_GATEWAY" => Some(value.to_string()),
                "GATEWAY_URL" => Some("http://test.invalid".into()),
                "MIJIA_TRUSTED_HUB_DID" => None,
                "MIJIA_CAMERA_ZOOM_DID"
                | "MIJIA_CAMERA_MAX_DID"
                | "MIJIA_CAMERA_RELAY_KEY"
                | "MIJIA_CAMERA_WIFI_KEY"
                | "MIJIA_CAMERA_WIFI_DIDS"
                | "MIJIA_CAMERA_TRAFFIC_KEY"
                | "MIJIA_CAMERA_PREWARM"
                | "MIJIA_CAMERA_RETURN_GRAPH"
                | "MIJIA_CAMERA_VISION_FILE"
                | "MIJIA_CAMERA_AUTO_ALIGN"
                | "MIJIA_CAMERA_CREDENTIALS"
                | "MIJIA_CAMERA_DID"
                | "MIJIA_CAMERA_CALIBRATION"
                | "MIJIA_BRIDGE_FILE"
                | "MIJIA_ACCESS_DIR"
                | "MIJIA_LOCAL_API"
                | "MIJIA_ACTIVITY_LOG"
                | "MIJIA_HEALTH_POLICY_FILE"
                | "OH_MY_SAGE_HISTORY_DAYS"
                | "OH_MY_SAGE_HISTORY_MAX_ROWS"
                | "MIJIA_STRICT_LOCAL"
                | "MIJIA_ALLOW_LOGIN"
                | "MIJIA_ALLOW_MODELS"
                | "MIJIA_ALLOW_CERT"
                | "MIJIA_ALLOW_CAMERA"
                | "MIJIA_AUTOMATION_FILE"
                | "MIJIA_VRF_FILE"
                | "MIJIA_MIPS_IDENTITY_DIR"
                | "MIJIA_MIPS_AUTO_RENEW"
                | "MIJIA_LOCAL_READER_FILE"
                | "MIJIA_AUTO_LOGIN" => None,
                other if other.starts_with("MCP_") => None,
                _ => panic!("unexpected gateway setting"),
            };
            let Command::Stdio(stdio) = parse(&[], env).unwrap() else {
                panic!()
            };
            let Command::Http(_, http) = parse(&["--http".into()], env).unwrap() else {
                panic!()
            };
            for gateway in [stdio, http] {
                assert_eq!(gateway.connector.is_some(), value == "1");
                assert_eq!(gateway.address.as_deref(), Some("http://test.invalid"));
            }
        }
    }

    #[test]
    fn installer_requires_its_own_live_opt_in() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("service.env");
        let args = [
            "--env-file".into(),
            path.to_str().unwrap().into(),
            "--http".into(),
        ];
        for extra in ["", "MIJIA_LIVE_GATEWAY=0", "MIJIA_LIVE_GATEWAY=1"] {
            std::fs::write(
                &path,
                format!("MCP_HTTP_HOST=127.0.0.1\nMCP_HTTP_PORT=3790\n{extra}\n"),
            )
            .unwrap();
            let Command::Http(_, gateway) =
                parse(&args, |_| panic!("read process settings")).unwrap()
            else {
                panic!()
            };
            assert_eq!(gateway.connector.is_some(), extra == "MIJIA_LIVE_GATEWAY=1");
        }
    }

    #[test]
    fn camera_settings_are_scoped_to_the_selected_configuration() {
        let temp = tempfile::tempdir().unwrap();
        let input = temp
            .path()
            .join("fixture.json")
            .to_string_lossy()
            .into_owned();
        let env = |key: &str| match key {
            "MIJIA_CAMERA_CREDENTIALS" => Some(input.clone()),
            "MIJIA_CAMERA_DID" => Some("101".into()),
            _ => None,
        };
        assert!(matches!(
            parse(&[], env),
            Ok(Command::Stdio(Gateway {
                camera: Some(_),
                ..
            }))
        ));
        let path = temp.path().join("service.env");
        let args = [
            "--env-file".into(),
            path.to_str().unwrap().into(),
            "--http".into(),
        ];
        let base = "MCP_HTTP_HOST=127.0.0.1\nMCP_HTTP_PORT=3790\n";
        for (extra, enabled) in [
            ("", false),
            (
                &format!("MIJIA_CAMERA_CREDENTIALS={input}\nMIJIA_CAMERA_DID=101"),
                true,
            ),
        ] {
            std::fs::write(&path, format!("{base}{extra}")).unwrap();
            let Command::Http(_, gateway) = parse(&args, env).unwrap() else {
                panic!()
            };
            assert_eq!(gateway.camera.is_some(), enabled);
        }
        std::fs::write(path, format!("{base}MIJIA_CAMERA_DID=101")).unwrap();
        assert!(parse(&args, env).is_err());
    }

    #[test]
    fn activity_settings_use_only_the_selected_service_file() {
        let input = "MCP_HTTP_HOST=127.0.0.1\nMCP_HTTP_PORT=3790\nMIJIA_ACTIVITY_LOG=1\nOH_MY_SAGE_HISTORY_DAYS=7\nOH_MY_SAGE_HISTORY_MAX_ROWS=12345";
        let settings = service_settings(input).unwrap();
        let Command::Http(_, g) = server(true, |k| settings.get(k).map(|s| s.to_string())).unwrap()
        else {
            panic!()
        };
        assert_eq!(g.history, (7, 12345));
        assert!(g.activity);
        assert!(server(true, |k| (k == "MIJIA_ACTIVITY_LOG").then(|| "1".into())).is_err());
    }

    #[test]
    fn installer_settings_are_literal_and_scoped() {
        let settings = "MCP_HTTP_HOST=127.0.0.1\r\nMCP_HTTP_PORT=3790\r\n";
        assert!(service_settings(settings).is_ok());
        assert!(service_settings(&format!("{settings}MCP_HTTP_PORT=3791")).is_err());
        assert!(service_settings(&format!("{settings}OTHER=value")).is_err());
    }

    #[test]
    fn installer_skips_blank_lines_and_whole_line_comments_only() {
        let input = concat!(
            "\u{feff}# service settings\r\n\r\nMCP_HTTP_HOST=127.0.0.1\r\n",
            " \t\n#MCP_HTTP_PORT=3791\nMCP_HTTP_PORT=3790\n",
            "MCP_AUTH_TOKEN=sample#literal=value\n# end",
        );
        let settings = service_settings(input).unwrap();
        assert_eq!(settings.len(), 3);
        assert_eq!(settings["MCP_HTTP_PORT"], "3790");
        assert_eq!(settings["MCP_AUTH_TOKEN"], "sample#literal=value");
        assert!(service_settings(&format!("{input}\nMCP_HTTP_PORT=3792")).is_err());
        assert!(service_settings(&format!("{input}\nno assignment")).is_err());
        assert!(service_settings("#MCP_HTTP_HOST=127.0.0.1\nMCP_HTTP_PORT=3790").is_err());
    }
}
