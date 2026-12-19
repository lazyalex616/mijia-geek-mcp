use mijia_mcp::{http::Options, tools::gateway_url};
use std::collections::HashMap;
use zeroize::Zeroizing;

pub enum Command {
    Version,
    Help,
    Stdio(Option<String>),
    Http(Options, Option<String>),
    Files(crate::files::Command),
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
        .iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        return Ok(Command::Help);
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
    if args.iter().any(|arg| arg != "--http") {
        return Err("unsupported argument; see --help");
    }
    server(!args.is_empty(), env)
}

fn server(http: bool, env: impl Fn(&str) -> Option<String>) -> Result<Command, &'static str> {
    let gateway = env("GATEWAY_URL")
        .filter(|s| !s.trim().is_empty())
        .as_deref()
        .map(gateway_url)
        .transpose()
        .map_err(|_| "invalid GATEWAY_URL")?;
    if http || env("MCP_TRANSPORT").is_some_and(|v| v.eq_ignore_ascii_case("http")) {
        return Ok(Command::Http(Options::parse(env)?, gateway));
    }
    Ok(Command::Stdio(gateway))
}

// Read the installer's four literal fields without process-wide environment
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
            "MCP_HTTP_HOST" | "MCP_HTTP_PORT" | "GATEWAY_URL" | "MCP_AUTH_TOKEN"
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
        assert!(matches!(parse(&[], |_| None), Ok(Command::Stdio(None))));
        assert!(matches!(
            parse(&["--http".into()], |_| None),
            Ok(Command::Http(_, None))
        ));
        assert!(matches!(
            parse(&[], |key| (key == "MCP_TRANSPORT").then(|| "http".into())),
            Ok(Command::Http(_, None))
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
            matches!(parse(&[],bare),Ok(Command::Stdio(Some(s))) if s=="http://127.0.0.1:4321")
        );
        assert!(
            matches!(parse(&["--http".into()],bare),Ok(Command::Http(_,Some(s))) if s=="http://127.0.0.1:4321")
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
