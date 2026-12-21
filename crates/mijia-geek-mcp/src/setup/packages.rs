//! Fetch only pinned fork releases. Validate the digest and regular-file
//! inventory before extracting any payload. No shell, npm, or elevated helper.
use super::*;
use std::{
    process::{Command, Stdio},
    time::Duration,
};

const PACKAGE: &str = "Invalid package, platform, version, or SHA-256. No update applied.";
const FETCH: &str = "Unable to retrieve the versioned release. Download the archive, checksum and signature together and retry with --archive.";
const BINARY: usize = 180 * 1024 * 1024;
const ARCHIVE: usize = 96 * 1024 * 1024;
const EXE: &str = if cfg!(windows) {
    "mijia-geek-mcp.exe"
} else {
    "mijia-geek-mcp"
};

pub(super) fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Cannot start local runtime.".into())
}

pub(super) fn platform() -> Result<&'static str> {
    match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") if cfg!(target_env = "msvc") => Ok("x86_64-pc-windows-msvc"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("linux", "x86_64") if cfg!(target_env = "gnu") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") if cfg!(target_env = "gnu") => Ok("aarch64-unknown-linux-gnu"),
        _ => Err(
            "No release archive for this platform. Build the checked-out revision locally.".into(),
        ),
    }
}

fn version(text: &str) -> Result<[u32; 3]> {
    let mut fields = text.split('.');
    let mut v = [0; 3];
    for number in &mut v {
        let part = fields.next().ok_or(PACKAGE)?;
        *number = part.parse().map_err(|_| PACKAGE)?;
        if number.to_string() != part {
            return Err(PACKAGE.into());
        }
    }
    if fields.next().is_some() {
        return Err(PACKAGE.into());
    }
    Ok(v)
}

async fn fetch(url: &str, limit: usize) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .user_agent("mijia-geek-mcp-update")
        .timeout(Duration::from_secs(120))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() <= 3
                && attempt.url().scheme() == "https"
                && matches!(
                    attempt.url().host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| FETCH)?;
    let mut response = client.get(url).send().await.map_err(|_| FETCH)?;
    if response.status() != reqwest::StatusCode::OK
        || response.content_length().is_some_and(|n| n > limit as u64)
    {
        return Err(FETCH.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| FETCH)? {
        if bytes.len() + chunk.len() > limit {
            return Err(PACKAGE.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn verify(data: &[u8], checksum: &[u8], name: &str) -> Result<()> {
    let mut fields = std::str::from_utf8(checksum)
        .map_err(|_| PACKAGE)?
        .split_ascii_whitespace();
    let digest = fields.next().ok_or(PACKAGE)?;
    let file = fields.next().ok_or(PACKAGE)?;
    if digest.len() != 64
        || !digest.eq_ignore_ascii_case(&sha(data))
        || file.strip_prefix('*').unwrap_or(file) != name
        || fields.next().is_some()
    {
        return Err(PACKAGE.into());
    }
    Ok(())
}

#[cfg(not(test))]
const RELEASE_KEY: &str = "87224677c0b7540634396f27bce3f0f9f20db3fee8495d1635ed80732b8442a7";
#[cfg(test)]
pub(super) fn fixture_key() -> &'static ring::signature::Ed25519KeyPair {
    static KEY: std::sync::OnceLock<ring::signature::Ed25519KeyPair> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        use ring::signature::Ed25519KeyPair;
        let rng = ring::rand::SystemRandom::new();
        let material = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        Ed25519KeyPair::from_pkcs8(material.as_ref()).unwrap()
    })
}
fn signature(checksum: &[u8], sig: &[u8]) -> Result<()> {
    #[cfg(not(test))]
    let key = hex::decode(RELEASE_KEY).map_err(|_| PACKAGE)?;
    #[cfg(test)]
    let key = ring::signature::KeyPair::public_key(fixture_key()).as_ref();
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(checksum, sig)
        .map_err(|_| "Invalid release signature. No files were installed.".into())
}
fn local_signature(path: &Path, name: &str, checksum: &[u8]) -> Result<()> {
    let sig=regular(&path.with_file_name(format!("{name}.sha256.sig")),64)
      .map_err(|_|"Missing release signature. Keep the .sha256 and .sha256.sig files next to the archive.")?;
    signature(checksum, &sig)
}
pub(super) fn verify_archive(a: &Args) -> Result<Value> {
    a.allow(&["--archive"])?;
    let path = Path::new(a.get("--archive").ok_or(BAD)?);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| s.ends_with(".tar.gz"))
        .ok_or(PACKAGE)?;
    let checksum = regular(&path.with_file_name(format!("{name}.sha256")), 1024)?;
    local_signature(path, name, &checksum)?;
    verify(&regular(path, ARCHIVE)?, &checksum, name)?;
    Ok(json!({"asset":name,"verified":true,"algorithm":"Ed25519","applied":false}))
}
pub(super) fn load(a: &Args, v: &str, name: &str) -> Result<Vec<u8>> {
    version(v)?;
    let (digest, archive) = if let Some(f) = a.get("--archive") {
        let path = Path::new(f);
        if path.file_name().and_then(|n| n.to_str()) != Some(name) {
            return Err(PACKAGE.into());
        }
        let sum = regular(&path.with_file_name(format!("{name}.sha256")), 1024)?;
        local_signature(path, name, &sum)?;
        (sum, regular(path, ARCHIVE)?)
    } else {
        if env::var("MIJIA_STRICT_LOCAL").is_ok_and(|v| v == "1") {
            return Err(
                "Strict local mode. Supply an offline archive with SHA-256 and signature.".into(),
            );
        }
        let url =
            format!("https://github.com/lazyalex616/mijia-geek-mcp/releases/download/v{v}/{name}");
        let checksum_url = format!("{url}.sha256");
        runtime()?.block_on(async {
            let signature_url = format!("{checksum_url}.sig");
            let (sum, sig) =
                tokio::try_join!(fetch(&checksum_url, 1024), fetch(&signature_url, 64))?;
            signature(&sum, &sig)?;
            Ok::<_, String>((sum, fetch(&url, ARCHIVE).await?))
        })?
    };
    verify(&archive, &digest, name)?;
    Ok(archive)
}

// No general archive extraction. In particular we never follow tar paths,
// special files, hard links, owner IDs or permissions from a release.
pub(super) fn unpack(data: &[u8], limit: usize) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut archive =
        tar::Archive::new(flate2::read::GzDecoder::new(data).take(limit as u64 + 1024 * 1024));
    let mut files = BTreeMap::new();
    let mut remaining = limit;
    for (idx, item) in archive.entries().map_err(|_| PACKAGE)?.enumerate() {
        if idx >= 240 {
            return Err(PACKAGE.into());
        }
        let mut item = item.map_err(|_| PACKAGE)?;
        let path = item.path().map_err(|_| PACKAGE)?.into_owned();
        if path.as_os_str().is_empty()
            || path
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            || path
                .to_str()
                .is_none_or(|p| p.contains(['\\', ':']) || p.chars().any(char::is_control))
        {
            return Err(PACKAGE.into());
        }
        if item.header().entry_type().is_dir() {
            continue;
        }
        if !item.header().entry_type().is_file() || item.size() > remaining as u64 {
            return Err(PACKAGE.into());
        }
        let mut buf = Vec::new();
        item.read_to_end(&mut buf).map_err(|_| PACKAGE)?;
        if buf.len() as u64 != item.size() || files.contains_key(&path) {
            return Err(PACKAGE.into());
        }
        remaining -= buf.len();
        files.insert(path, buf);
    }
    Ok(files)
}

fn binary(data: &[u8]) -> Result<Vec<u8>> {
    let mut files = unpack(data, BINARY + 1024 * 1024)?;
    let sums = files.remove(Path::new("SHA256SUMS")).ok_or(PACKAGE)?;
    let sums = std::str::from_utf8(&sums).map_err(|_| PACKAGE)?;
    let names = [EXE, "LICENSE", "go2rtc.txt"];
    if files.len() != 3 || sums.lines().count() != 3 {
        return Err(PACKAGE.into());
    }
    for name in names {
        let raw = files
            .get(Path::new(name))
            .filter(|s| !s.is_empty())
            .ok_or(PACKAGE)?;
        if raw.len() > BINARY
            || !sums
                .lines()
                .any(|l| verify(raw, l.as_bytes(), name).is_ok())
        {
            return Err(PACKAGE.into());
        }
    }
    files.remove(Path::new(EXE)).ok_or_else(|| PACKAGE.into())
}

fn previous(path: &Path) -> Result<PathBuf> {
    Ok(path.with_file_name(format!(
        ".{}.previous",
        path.file_name().and_then(|p| p.to_str()).ok_or(IO)?
    )))
}
fn stamp(path: &Path) -> Result<PathBuf> {
    let mut name = previous(path)?.into_os_string();
    name.push(".json");
    Ok(name.into())
}

fn candidate(path: &Path, data: &[u8], target: &str) -> Result<tempfile::TempPath> {
    let mut file = tempfile::Builder::new()
        .prefix(".mijia-next-")
        .suffix(env::consts::EXE_SUFFIX)
        .tempfile_in(path.parent().ok_or(IO)?)
        .map_err(|_| IO)?;
    file.write_all(data)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| IO)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))
            .map_err(|_| IO)?;
    }
    let temp = file.into_temp_path();
    let mut cmd = Command::new(&temp);
    cmd.arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
        if let Some(root) = env::var_os("SystemRoot") {
            cmd.env("SystemRoot", root);
        }
    }
    let response = cmd
        .output()
        .map_err(|_| "Could not start the candidate. Check OS and runtime compatibility.")?;
    if !response.status.success() || String::from_utf8_lossy(&response.stdout).trim() != target {
        return Err(PACKAGE.into());
    }
    Ok(temp)
}

fn switch(path: &Path, raw: &[u8], target: &str, undo: bool) -> Result<()> {
    let expected = regular(path, BINARY)?;
    let tmp = candidate(path, raw, target)?;
    replace(path, raw, &expected, tmp, undo)
}

fn replace(
    path: &Path,
    raw: &[u8],
    expected: &[u8],
    tmp: tempfile::TempPath,
    undo: bool,
) -> Result<()> {
    let old = previous(path)?;
    let mark = stamp(path)?;
    let dir = path.parent().ok_or(IO)?;
    let present = |p: &Path| match fs::symlink_metadata(p) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(IO),
    };
    let occupied = present(&old)? || present(&mark)?;
    if occupied {
        let (_, prior) = backup(path)?;
        if undo && prior != raw {
            return Err(PACKAGE.into());
        }
    } else if undo {
        return Err(PACKAGE.into());
    }
    let record = json!({"active":sha(raw),"saved":sha(expected),"version":VERSION});
    let stage = tempfile::tempdir_in(dir).map_err(|_| IO)?;
    let retired = stage.path().join("retired");
    let prior_stamp = stage.path().join("prior");
    let new_stamp = stage.path().join("next");
    write_new(&new_stamp, record.to_string().as_bytes())?;
    if regular(path, BINARY)? != expected || regular(&tmp, BINARY)? != raw {
        return Err("Local program changed. Verify it before another update.".into());
    }

    let mut moved_previous = false;
    let mut moved_stamp = false;
    let mut moved_active = false;
    let mut installed_stamp = false;
    let update = (|| -> io::Result<()> {
        if occupied {
            fs::rename(&old, &retired)?;
            moved_previous = true;
            fs::rename(&mark, &prior_stamp)?;
            moved_stamp = true;
        }
        // Avoid leaving a gap in the executable path on Unix. Windows
        // requires moving an executing image out of the destination first.
        #[cfg(unix)]
        fs::hard_link(path, &old)?;
        #[cfg(not(unix))]
        fs::rename(path, &old)?;
        moved_active = true;
        fs::rename(&new_stamp, &mark)?;
        installed_stamp = true;
        #[cfg(unix)]
        tmp.persist(path).map_err(|e| e.error)?;
        #[cfg(not(unix))]
        tmp.persist_noclobber(path).map_err(|e| e.error)?;
        Ok(())
    })();
    if update.is_ok() {
        return Ok(());
    }
    let restore = (|| -> io::Result<()> {
        if installed_stamp {
            fs::remove_file(&mark)?;
        }
        if moved_active {
            #[cfg(unix)]
            fs::remove_file(&old)?;
            #[cfg(not(unix))]
            {
                if path.try_exists()? {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                fs::rename(&old, path)?;
            }
        }
        if moved_previous {
            fs::rename(&retired, &old)?;
        }
        if moved_stamp {
            fs::rename(&prior_stamp, &mark)?;
        }
        Ok(())
    })();
    if restore.is_err() {
        let saved = stage.keep();
        return Err(format!(
            "Update interrupted. Keep the previous executable and {} for manual recovery.",
            saved.display()
        ));
    }
    Err(IO.into())
}
fn backup(path: &Path) -> Result<(String, Vec<u8>)> {
    let info: Value =
        serde_json::from_slice(&regular(&stamp(path)?, 4096)?).map_err(|_| PACKAGE)?;
    let old = regular(&previous(path)?, BINARY)?;
    if info["active"] != sha(&regular(path, BINARY)?) || info["saved"] != sha(&old) {
        return Err(PACKAGE.into());
    }
    let v = info["version"].as_str().ok_or(PACKAGE)?;
    version(v)?;
    Ok((v.to_owned(), old))
}

pub(super) fn upgrade(a: &Args, v: &str) -> Result<Value> {
    a.allow(&["--archive", "--execute"])?;
    let requested = v.strip_prefix('v').unwrap_or(v);
    if version(requested)? <= version(VERSION)? {
        return Err("Choose a newer numeric release. For the previous build use rollback.".into());
    }
    let archive = format!("mijia-geek-mcp-{requested}-{}.tar.gz", platform()?);
    let apply = a.has("--execute");
    let mut verified = false;
    if apply || a.has("--archive") {
        let bytes = binary(&load(a, requested, &archive)?)?;
        verified = true;
        if apply {
            switch(&exe()?, &bytes, requested, false)?;
        }
    }
    Ok(
        json!({"from":VERSION,"to":requested,"asset":archive,"verified":verified,"applied":apply,
        "next":"Use mijia version to check client and server. Update the shared service separately."}),
    )
}

pub(super) fn rollback(a: &Args) -> Result<Value> {
    a.allow(&["--execute"])?;
    let path = exe()?;
    let (target, raw) = backup(&path)?;
    if a.has("--execute") {
        switch(&path, &raw, &target, true)?;
    }
    Ok(json!({"from":VERSION,"to":target,"verified":true,"applied":a.has("--execute")}))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_and_rollback_verify_both_slots_and_refuse_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("fixture");
        fs::write(&live, b"old").unwrap();
        let install = |next: &[u8], current: &[u8], undo: bool| {
            let mut file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
            file.write_all(next).unwrap();
            replace(&live, next, current, file.into_temp_path(), undo)
        };
        install(b"second", b"old", false).unwrap();
        assert_eq!(backup(&live).unwrap().1, b"old");
        install(b"third", b"second", false).unwrap();
        assert_eq!(backup(&live).unwrap().1, b"second");
        assert!(install(b"other", b"third", true).is_err());
        install(b"second", b"third", true).unwrap();
        assert_eq!(fs::read(&live).unwrap(), b"second");
        assert_eq!(backup(&live).unwrap().1, b"third");
        fs::write(previous(&live).unwrap(), b"edited").unwrap();
        assert!(install(b"third", b"second", true).is_err());
        assert!(install(b"fourth", b"second", false).is_err());
        assert_eq!(fs::read(&live).unwrap(), b"second");
    }
}
