//! One private scheduler per directory. The marker belongs to the directory,
//! not a process. OS locks are released even when the process is killed.
use super::*;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    fs::{self, File},
    io::Write,
    path::PathBuf,
};

const VERSION: &[u8] = b"mijia-observation-store-v1\n";
const PREFIX: &str = "observation-";
pub(super) const MAX_BYTES: usize = 32 << 20;
pub(super) struct Store<'a> {
    root: &'a Path,
    _lock: File,
}

fn private(path: &Path, dir: bool) -> Result<()> {
    let m = path.symlink_metadata().map_err(|_| STORE)?;
    if !(if dir {
        m.is_dir()
    } else {
        m.is_file() && m.len() <= MAX_BYTES as u64
    }) {
        return Err(STORE);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if m.permissions().mode() & 0o077 != 0 || !dir && m.nlink() != 1 {
            return Err(STORE);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(STORE);
        }
    }
    Ok(())
}
fn atomic(path: &Path, data: &[u8], new: bool) -> Result<()> {
    let dir = path.parent().ok_or(STORE)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| STORE)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| STORE)?;
    }
    tmp.write_all(data)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| STORE)?;
    if new {
        tmp.persist_noclobber(path).map_err(|_| STORE)?;
    } else {
        private(path, false)?;
        tmp.persist(path).map_err(|_| STORE)?;
    }
    #[cfg(unix)]
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| STORE)?;
    Ok(())
}
pub(super) fn new_id() -> Result<String> {
    let mut buf = [0u8; 16];
    SystemRandom::new().fill(&mut buf).map_err(|_| STORE)?;
    Ok(hex::encode(buf))
}
fn valid(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn digest_of(v: &Value) -> Result<String> {
    let buf = serde_json::to_vec(v).map_err(|_| STORE)?;
    Ok(hex::encode(digest::digest(&digest::SHA256, &buf)))
}
impl<'a> Store<'a> {
    pub(super) fn open(root: &'a Path) -> Result<Self> {
        private(root, true)?;
        let marker = root.join(".mijia-observation-store");
        if !marker.try_exists().map_err(|_| STORE)? {
            let created = atomic(&marker, VERSION, true);
            if created.is_err() && !marker.try_exists().map_err(|_| STORE)? {
                return Err(STORE);
            }
        }
        private(&marker, false)?;
        let mut f = File::options()
            .read(true)
            .write(true)
            .open(marker)
            .map_err(|_| STORE)?;
        f.try_lock()
            .map_err(|_| Error::Busy("another observation command is running"))?;
        let mut data = vec![];
        (&mut f)
            .take(64)
            .read_to_end(&mut data)
            .map_err(|_| STORE)?;
        if data != VERSION {
            return Err(STORE);
        }
        Ok(Self { root, _lock: f })
    }
    fn path(&self, id: &str) -> Result<PathBuf> {
        if !valid(id) {
            return Err(OPT);
        }
        Ok(self.root.join(format!("{PREFIX}{id}.json")))
    }
    pub(super) fn ids(&self) -> Result<Vec<String>> {
        let mut ids = vec![];
        for entry in fs::read_dir(self.root).map_err(|_| STORE)? {
            let name = entry.map_err(|_| STORE)?.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_prefix(PREFIX))
                .and_then(|s| s.strip_suffix(".json"))
                .filter(|s| valid(s))
            {
                ids.push(id.into())
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }
    pub(super) fn load(&self, id: &str) -> Result<Value> {
        let path = self.path(id)?;
        private(&path, false)?;
        let mut v = read(path.to_str().ok_or(STORE)?).map_err(|_| STORE)?;
        let check = v
            .as_object_mut()
            .and_then(|o| o.shift_remove("checksum"))
            .ok_or(STORE)?;
        if v["job"] != id || v["format"] != "mijia-observe-v1" || check != digest_of(&v)? {
            return Err(STORE);
        }
        Ok(v)
    }
    pub(super) fn save(&self, v: &mut Value, new: bool) -> Result<()> {
        let path = self.path(v["job"].as_str().ok_or(STORE)?)?;
        let hash = digest_of(v)?;
        v["checksum"] = json!(hash);
        let data = serde_json::to_vec(v).map_err(|_| STORE)?;
        v.as_object_mut().ok_or(STORE)?.shift_remove("checksum");
        if data.len() > MAX_BYTES {
            return Err(STORE);
        }
        atomic(&path, &data, new)
    }
}
