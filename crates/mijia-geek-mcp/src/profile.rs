//! The optional short-name client can use the user's existing OpenCode bearer.
//! No fallback from a partial explicit environment and no search of the cwd.
use mijia_mcp::client::Client;
use mijia_service::{Error, Result};
use serde::Deserialize;
use std::{env, fs};
use zeroize::Zeroizing;

pub fn is_alias() -> bool {
    env::current_exe().is_ok_and(|p| {
        p.file_stem()
            .is_some_and(|n| n.eq_ignore_ascii_case("mijia"))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    endpoint: String,
    opencode_server: String,
}
#[derive(Deserialize)]
struct Config<'a> {
    #[serde(borrow)]
    mcp: Mcp<'a>,
}
#[derive(Deserialize)]
struct Mcp<'a> {
    #[serde(borrow)]
    servers: std::collections::HashMap<&'a str, Server<'a>>,
}
#[derive(Deserialize)]
struct Server<'a> {
    url: Option<&'a str>,
    #[serde(borrow)]
    headers: Option<Headers<'a>>,
}
#[derive(Deserialize)]
struct Headers<'a> {
    #[serde(rename = "Authorization")]
    authorization: Option<&'a str>,
}

fn credential(profile: &Profile, raw: &[u8]) -> Result<String> {
    let bad = || Error::Invalid("OpenCode profile or endpoint mismatch");
    let cfg: Config<'_> = serde_json::from_slice(raw).map_err(|_| bad())?;
    let server = cfg
        .mcp
        .servers
        .get(profile.opencode_server.as_str())
        .ok_or_else(bad)?;
    if !profile.endpoint.ends_with("/mcp")
        || server.url != Some(&format!("{}/lite", profile.endpoint))
    {
        return Err(bad());
    }
    server
        .headers
        .as_ref()
        .and_then(|h| h.authorization)
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic()))
        .map(str::to_owned)
        .ok_or_else(bad)
}

pub async fn connect() -> Result<Client> {
    if let Ok(endpoint) = env::var("OH_MY_SAGE_URL") {
        return Client::connect(&endpoint, env::var("OH_MY_SAGE_TOKEN").ok()).await;
    }
    let missing = || Error::Invalid("missing OH_MY_SAGE_URL");
    if !is_alias()
        || env::var_os("OH_MY_SAGE_URL").is_some()
        || env::var_os("OH_MY_SAGE_TOKEN").is_some()
    {
        return Err(missing());
    }
    let dir = env::home_dir().ok_or_else(missing)?.join(".config");
    let profile: Profile =
        serde_json::from_slice(&fs::read(dir.join("mijia/profile.json")).map_err(|_| missing())?)
            .map_err(|_| Error::Invalid("mijia profile"))?;
    let raw = Zeroizing::new(
        fs::read(dir.join("opencode/opencode.jsonc"))
            .map_err(|_| Error::Invalid("OpenCode config"))?,
    );
    let token = credential(&profile, &raw)?;
    Client::connect(&profile.endpoint, Some(token)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_exact_pinned_lite_authority() {
        let raw=br#"{"mcp":{"servers":{"demo":{"url":"http://localhost:3333/mcp/lite","headers":{"Authorization":"Bearer fixture"}}}}}"#;
        let mut p = Profile {
            endpoint: "http://localhost:3333/mcp".into(),
            opencode_server: "demo".into(),
        };
        assert!(credential(&p, raw).is_ok());
        p.endpoint = "http://other.invalid/mcp".into();
        assert!(credential(&p, raw).is_err());
    }
}
