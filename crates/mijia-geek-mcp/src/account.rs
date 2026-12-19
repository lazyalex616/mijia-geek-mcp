use mijia_gateway::session::LoginProvider;
use mijia_service::{
    Error, Result,
    ports::{LoginCode, Operation},
};
use std::{
    io::Read,
    net::Ipv4Addr,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;
pub(crate) fn read(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    read_bounded(path, 8192)
}

pub(crate) fn read_bounded(path: &Path, limit: usize) -> Result<Zeroizing<Vec<u8>>> {
    let fail = || Error::Storage("private Xiaomi credentials unavailable");
    let meta = path.symlink_metadata().map_err(|_| fail())?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(fail());
    }
    let f = std::fs::File::open(path).map_err(|_| fail())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let file = f.metadata().map_err(|_| fail())?;
        if file.mode() & 0o077 != 0 || file.dev() != meta.dev() || file.ino() != meta.ino() {
            return Err(fail());
        }
    }
    let mut data = Zeroizing::new(Vec::with_capacity(limit + 1));
    f.take((limit + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|_| fail())?;
    if data.is_empty() || data.len() > limit {
        return Err(fail());
    }
    Ok(data)
}

pub struct Automatic {
    path: PathBuf,
    did: String,
    ip: Ipv4Addr,
}

pub fn configured(
    env: impl Fn(&str) -> Option<String>,
    address: Option<&str>,
    live: bool,
) -> std::result::Result<Option<Automatic>, &'static str> {
    if env("MIJIA_AUTO_LOGIN").as_deref() != Some("1") {
        return Ok(None);
    }
    const INVALID: &str =
        "MIJIA_AUTO_LOGIN requires a live, pinned private IPv4 hub and absolute MIJIA_ACCOUNT_FILE";
    let path = env("MIJIA_ACCOUNT_FILE")
        .filter(|s| Path::new(s).is_absolute() && !s.chars().any(char::is_control))
        .ok_or(INVALID)?;
    let did = env("MIJIA_TRUSTED_HUB_DID").ok_or(INVALID)?;
    if !live || !(5..=18).contains(&did.len()) || !did.bytes().all(|b| b.is_ascii_digit()) {
        return Err(INVALID);
    }
    let (_, url) =
        mijia_service::gateway_url::parse(address.ok_or(INVALID)?).map_err(|_| INVALID)?;
    let ip = url
        .host_str()
        .and_then(|v| v.parse::<Ipv4Addr>().ok())
        .filter(Ipv4Addr::is_private)
        .ok_or(INVALID)?;
    Ok(Some(Automatic {
        path: PathBuf::from(path),
        did,
        ip,
    }))
}

impl LoginProvider for Automatic {
    fn fresh(&self) -> Operation<'_, LoginCode> {
        Box::pin(async move {
            let path = self.path.clone();
            let data = tokio::task::spawn_blocking(move || read(&path))
                .await
                .map_err(|_| Error::Storage("account reader stopped"))??;
            mijia_gateway::cloud::gateway_code(&data, &self.did, self.ip).await
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn auto_login_requires_independent_opt_in_and_matching_settings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("account.json");
        let env = |key: &str| match key {
            "MIJIA_ACCOUNT_FILE" => Some(file.to_string_lossy().into_owned()),
            "MIJIA_TRUSTED_HUB_DID" => Some("12345".into()),
            "MIJIA_AUTO_LOGIN" => Some("1".into()),
            _ => None,
        };
        let addr = Some("http://192.168.1.89");
        assert!(configured(env, addr, true).unwrap().is_some());
        assert!(configured(env, addr, false).is_err());
        assert!(configured(env, None, true).is_err());
        for url in [
            "http://example.org",
            "http://127.0.0.1",
            "http://8.8.8.8",
            "http://192.168.1.8#bad",
        ] {
            assert!(configured(env, Some(url), true).is_err());
        }
        for skip in ["MIJIA_ACCOUNT_FILE", "MIJIA_TRUSTED_HUB_DID"] {
            assert!(configured(|k| env(k).filter(|_| k != skip), addr, true).is_err());
        }
        assert!(
            configured(|k| env(k).filter(|_| k != "MIJIA_AUTO_LOGIN"), addr, true)
                .unwrap()
                .is_none()
        );
    }
}
