use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{BufWriter, ErrorKind, Read, Write},
    path::Path,
};

use mijia_service::{Error, Result};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

const MAX_STORE: u64 = 64 * 1024 * 1024;

// Windows 的 ACL 继承自用户选择的私有目录。拒绝重解析点，避免通过目录联接转向其它路径。
fn check_access(meta: &fs::Metadata) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(Error::Storage("state directory and files must be private"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Error::Storage("state path must not be a reparse point"));
        }
    }
    Ok(())
}

pub(super) fn directory(path: &Path) -> Result<()> {
    let mut create = fs::DirBuilder::new();
    create.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        create.mode(0o700);
    }
    create
        .create(path)
        .map_err(|_| Error::Storage("cannot create private directory"))?;
    let meta = path
        .symlink_metadata()
        .map_err(|_| Error::Storage("cannot inspect state directory"))?;
    if !meta.is_dir() {
        return Err(Error::Storage("state directory must be a local directory"));
    }
    check_access(&meta)
}

fn regular_file(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(info) if info.is_file() => check_access(&info).map(|()| true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        _ => Err(Error::Storage("not a regular state file")),
    }
}

// The lock lives on a stable sibling. Never replace or unlink an active lock.
pub(super) fn lock(path: &Path, wait: bool) -> Result<File> {
    regular_file(path)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(path)
        .map_err(|_| Error::Storage("cannot open lock file"))?;
    if wait {
        file.lock()
            .map_err(|_| Error::Storage("cannot lock document"))?;
    } else {
        file.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::Busy("draft commit"),
            TryLockError::Error(_) => Error::Storage("cannot lock draft"),
        })?;
    }
    Ok(file)
}

pub(super) fn load(path: &Path) -> Result<Value> {
    if !regular_file(path)? {
        return Ok(json!({}));
    }
    let file = File::open(path).map_err(|_| Error::Storage("cannot read document"))?;
    let mut bytes = Vec::new();
    file.take(MAX_STORE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Storage("incomplete read"))?;
    if bytes.len() as u64 > MAX_STORE {
        return Err(Error::Storage("document too large"));
    }
    let value: Value =
        serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
            .map_err(|_| Error::Storage("invalid state JSON"))?;
    if !value.is_object() {
        return Err(Error::Storage("invalid state document"));
    }
    Ok(value)
}

fn stage(parent: &Path, value: &Value) -> Result<NamedTempFile> {
    if !value.is_object() {
        return Err(Error::Storage("invalid replacement"));
    }
    let mut temp = NamedTempFile::new_in(parent)
        .map_err(|_| Error::Storage("cannot create temporary file"))?;
    // 数组元素和 JSON 标点会触发大量短写，先合并，仍在替换之前完整同步。
    {
        let mut writer = BufWriter::with_capacity(64 * 1024, &mut temp);
        serde_json::to_writer(&mut writer, value)
            .map_err(|_| Error::Storage("cannot serialize document"))?;
        writer
            .flush()
            .map_err(|_| Error::Storage("cannot flush document"))?;
    }
    if temp
        .as_file()
        .metadata()
        .map_err(|_| Error::Storage("cannot inspect document"))?
        .len()
        > MAX_STORE
    {
        return Err(Error::Storage("document too large"));
    }
    temp.as_file()
        .sync_all()
        .map_err(|_| Error::Storage("cannot sync document"))?;
    Ok(temp)
}

fn persist(temp: NamedTempFile, path: &Path) -> Result<()> {
    // Windows 上扫描器短暂持有目标文件时，只重试原子替换，不删旧文件。
    #[cfg(windows)]
    let mut temp = temp;
    #[cfg(windows)]
    for delay in [10, 25, 50, 100] {
        match temp.persist(path) {
            Ok(_) => return Ok(()),
            Err(error) if matches!(error.error.raw_os_error(), Some(5 | 32 | 33)) => {
                temp = error.file;
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            Err(_) => return Err(Error::Storage("cannot replace document")),
        }
    }
    temp.persist(path)
        .map_err(|_| Error::Storage("cannot replace document"))?;
    Ok(())
}

pub(super) fn replace(path: &Path, value: &Value) -> Result<()> {
    let parent = path
        .parent()
        .ok_or(Error::Storage("missing state directory"))?;
    persist(stage(parent, value)?, path)?;
    sync_parent(parent)
}

/// Only called with the stable document lock held after an exact update
/// removed the final entry. A missing journal and an empty object are identical.
pub(super) fn remove_empty_journal(path: &Path) -> Result<()> {
    let parent = path
        .parent()
        .ok_or(Error::Storage("missing state directory"))?;
    if regular_file(path)? {
        fs::remove_file(path).map_err(|_| Error::Storage("cannot remove empty journal"))?;
        sync_parent(parent)?;
    }
    Ok(())
}

fn sync_parent(_parent: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(_parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| Error::Storage("document replaced but directory sync failed"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interruption_after_sync_preserves_old_document() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("private");
        directory(&parent).unwrap();
        let path = parent.join("drafts.json");
        replace(&path, &json!({"revision":1})).unwrap();
        let before = fs::read(&path).unwrap();
        let next = json!({"revision":2});
        let pending = stage(&parent, &next).unwrap();
        assert_eq!(pending.path().parent(), Some(parent.as_path()));
        assert_eq!(load(pending.path()).unwrap(), next);
        assert_eq!(fs::read(&path).unwrap(), before);
        // 模拟同步完成、重命名前中止。Unix 上同时验证重命名源消失的错误路径。
        #[cfg(unix)]
        {
            fs::remove_file(pending.path()).unwrap();
            assert!(matches!(persist(pending, &path), Err(Error::Storage(_))));
        }
        #[cfg(not(unix))]
        drop(pending);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
        replace(&path, &next).unwrap();
        assert_eq!(load(&path).unwrap(), next);
    }
}
