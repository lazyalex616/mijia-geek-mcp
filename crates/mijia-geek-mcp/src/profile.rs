//! The optional short-name client can use the user's existing OpenCode bearer.
//! No fallback from a partial explicit environment and no search of the cwd.
use mijia_mcp::client::Client;
use mijia_mcp::http::access::{private, read_private, valid_name};
use mijia_service::{Error, Result};
use serde::Deserialize;
use std::{
    env, fs,
    path::{Path, PathBuf},
};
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
    opencode_server: Option<String>,
    token_file: Option<PathBuf>,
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
        .get(profile.opencode_server.as_deref().ok_or_else(bad)?)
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
        .filter(|s| {
            !s.starts_with("mg1.")
                || reqwest::Url::parse(&profile.endpoint).is_ok_and(|u| u.path() == "/mcp")
        })
        .map(str::to_owned)
        .ok_or_else(bad)
}

fn profile_path(root: &Path, home: Option<&str>) -> Result<PathBuf> {
    match home {
        None => Ok(root.join("mijia/profile.json")),
        Some(s) if valid_name(s) => Ok(root.join("mijia/homes").join(format!("{s}.json"))),
        _ => Err(Error::Invalid("invalid MIJIA_HOME")),
    }
}
fn read_profile(path: &Path) -> Result<Profile> {
    let bad = || Error::Invalid("invalid mijia profile");
    let meta = path.symlink_metadata().map_err(|_| bad())?;
    if !meta.is_file() || meta.len() > 64 * 1024 {
        return Err(bad());
    }
    let cfg: Profile =
        serde_json::from_slice(&fs::read(path).map_err(|_| bad())?).map_err(|_| bad())?;
    let url = reqwest::Url::parse(&cfg.endpoint).map_err(|_| bad())?;
    let (_, authority) = cfg.endpoint.split_once("://").ok_or_else(bad)?;
    let raw_path = &authority[authority.find('/').ok_or_else(bad)?..];
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        // Only an existing OpenCode credential pinned to the matching lite
        // URL may use an owner reverse-proxy prefix. Reject normalized paths.
        || raw_path != url.path()
        || !url.path().ends_with("/mcp")
        || (cfg.token_file.is_some() && url.path() != "/mcp")
        || cfg.opencode_server.is_some() == cfg.token_file.is_some()
    {
        return Err(bad());
    }
    if let Some(f) = cfg.token_file.as_ref()
        && (!private(path, false) || !private(f, false))
    {
        return Err(bad());
    }
    Ok(cfg)
}

pub(crate) fn homes() -> Result<serde_json::Value> {
    let root = env::home_dir()
        .ok_or(Error::Storage("missing home"))?
        .join(".config");
    let folder = root.join("mijia/homes");
    let mut names = Vec::new();
    if folder
        .try_exists()
        .map_err(|_| Error::Storage("managed homes"))?
    {
        if !folder.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err(Error::Storage("managed homes"));
        }
        for f in fs::read_dir(folder).map_err(|_| Error::Storage("managed homes"))? {
            let p = f.map_err(|_| Error::Storage("managed homes"))?.path();
            if let Some(n) = p
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_suffix(".json"))
                .filter(|s| valid_name(s))
            {
                names.push(serde_json::json!({"name":n,"selected":env::var("MIJIA_HOME").as_deref()==Ok(n),"valid":read_profile(&p).is_ok()}));
            }
        }
    }
    names.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok(
        serde_json::json!({"homes":names,"explicitEndpoint":env::var_os("OH_MY_SAGE_URL").is_some()}),
    )
}

pub async fn connect() -> Result<Client> {
    let reason = env::var_os("MIJIA_CHANGE_REASON")
        .map(|s| {
            s.into_string()
                .ok()
                .filter(|word| mijia_mcp::http::access::reason_code(word))
                .ok_or(Error::Invalid("MIJIA_CHANGE_REASON"))
        })
        .transpose()?;
    let client = open_client().await?;
    match reason {
        Some(code) => client.with_reason(code),
        None => Ok(client),
    }
}

async fn open_client() -> Result<Client> {
    let selected = env::var_os("MIJIA_HOME");
    let explicit =
        env::var_os("OH_MY_SAGE_URL").is_some() || env::var_os("OH_MY_SAGE_TOKEN").is_some();
    if selected.is_some() && explicit {
        return Err(Error::Invalid(
            "MIJIA_HOME conflicts with explicit credentials",
        ));
    }
    if let Ok(endpoint) = env::var("OH_MY_SAGE_URL") {
        return Client::connect(&endpoint, env::var("OH_MY_SAGE_TOKEN").ok()).await;
    }
    let missing = || Error::Invalid("missing OH_MY_SAGE_URL");
    if (!is_alias() && selected.is_none()) || explicit {
        return Err(missing());
    }
    let dir = env::home_dir().ok_or_else(missing)?.join(".config");
    let home = selected
        .as_ref()
        .map(|s| s.to_str().ok_or_else(missing))
        .transpose()?;
    let path = profile_path(&dir, home)?;
    if home.is_some()
        && !path
            .parent()
            .is_some_and(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
    {
        return Err(missing());
    }
    if !path.is_file() {
        return Err(missing());
    }
    let profile = read_profile(&path)?;
    let token = if let Some(f) = profile.token_file.as_deref() {
        let raw = read_private(f, 8192).ok_or_else(missing)?;
        let value = std::str::from_utf8(&raw)
            .map_err(|_| missing())?
            .trim_end_matches(['\r', '\n']);
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(missing());
        }
        value.to_owned()
    } else {
        let raw = Zeroizing::new(
            fs::read(dir.join("opencode/opencode.jsonc"))
                .map_err(|_| Error::Invalid("OpenCode config"))?,
        );
        credential(&profile, &raw)?
    };
    Client::connect(&profile.endpoint, Some(token)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proxy_prefix_requires_matching_legacy_owner_profile() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("profile.json");
        let endpoint = "https://example.invalid/nas/services/mcp";
        let cfg = serde_json::json!({"endpoint":endpoint,"opencode_server":"demo"});
        fs::write(&file, cfg.to_string()).unwrap();
        let profile = read_profile(&file).unwrap();
        let server = |url: &str, token: &str| {
            serde_json::json!({"mcp":{"servers":{
                "demo":{"url":url, "headers":{"Authorization":format!("Bearer {token}")}}
            }}})
            .to_string()
        };
        let lite = format!("{endpoint}/lite");
        assert!(credential(&profile, server(&lite, "fixture").as_bytes()).is_ok());
        assert!(
            credential(
                &profile,
                server("https://example.invalid/mcp/lite", "fixture").as_bytes()
            )
            .is_err()
        );
        assert!(credential(&profile, server(&lite, "mg1.test.fixture").as_bytes()).is_err());

        let token = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        let secret_profile = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        for (path, ok) in [
            ("/mcp", true),
            ("/nas/mcp", false),
            ("/mcp/lite", false),
            ("/nas/../mcp", false),
        ] {
            let config = serde_json::json!({"endpoint":format!("https://example.invalid{path}"),"token_file":token.path()});
            fs::write(secret_profile.path(), config.to_string()).unwrap();
            assert_eq!(read_profile(secret_profile.path()).is_ok(), ok);
        }
    }

    #[test]
    fn require_exact_pinned_lite_authority() {
        let raw=br#"{"mcp":{"servers":{"demo":{"url":"http://localhost:3333/mcp/lite","headers":{"Authorization":"Bearer fixture"}}}}}"#;
        let mut p = Profile {
            endpoint: "http://localhost:3333/mcp".into(),
            opencode_server: Some("demo".into()),
            token_file: None,
        };
        assert!(credential(&p, raw).is_ok());
        p.endpoint = "http://other.invalid/mcp".into();
        assert!(credential(&p, raw).is_err());
    }
}
#[test]
fn named_profiles_must_choose_one_credential_and_exact_path() {
    let t = tempfile::tempdir().unwrap();
    assert!(profile_path(t.path(), Some("../a")).is_err());
    assert!(
        profile_path(t.path(), Some("house-a"))
            .unwrap()
            .ends_with("mijia/homes/house-a.json")
    );
    let file = t.path().join("test.json");
    for (json, ok) in [
        (
            serde_json::json!({"endpoint":"http://localhost:1234/mcp","opencode_server":"demo"}),
            true,
        ),
        (
            serde_json::json!({"endpoint":"http://localhost:1234/mcp?test","opencode_server":"demo"}),
            false,
        ),
        (
            serde_json::json!({"endpoint":"http://localhost:1234/mcp","opencode_server":"demo","token_file":file}),
            false,
        ),
        (
            serde_json::json!({"endpoint":"http://localhost:1234/mcp"}),
            false,
        ),
    ] {
        fs::write(&file, json.to_string()).unwrap();
        assert_eq!(read_profile(&file).is_ok(), ok)
    }
}
