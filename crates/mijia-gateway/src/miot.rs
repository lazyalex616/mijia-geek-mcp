//! The public model client accepts one model URN. It cannot access hub
//! sessions, tool arguments, device names or device identifiers.
use std::{path::PathBuf, sync::Arc, time::Duration};

use mijia_service::{
    Error, Result,
    ports::{Models, Operation},
};
use reqwest::{Client, StatusCode, Url, redirect::Policy};
use serde_json::Value;

const SERVICE: &str = "https://miot-spec.org/miot-spec-v2/instance";
const MAX_DEFINITION: usize = 4 * 1024 * 1024;

pub struct Miot {
    client: Client,
    cache: Option<PathBuf>,
}

fn definition_url(urn: &str) -> Result<Url> {
    if !urn.starts_with("urn:miot-spec-v2:device:")
        || urn.len() > 512
        || !urn
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_:".contains(&b))
    {
        return Err(Error::Invalid("MIOT model URN"));
    }
    let mut url = Url::parse(SERVICE).map_err(|_| Error::Invalid("MIOT provider"))?;
    url.query_pairs_mut().append_pair("type", urn);
    Ok(url)
}

impl Miot {
    /// Directory is the existing private state root, never a caller-supplied path.
    pub fn with_cache(mut self, dir: PathBuf) -> Self {
        self.cache = Some(dir);
        self
    }

    pub fn new() -> Result<Self> {
        let client = Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(10))
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| Error::Unavailable("MIOT client"))?;
        Ok(Self {
            client,
            cache: None,
        })
    }
}

impl Models for Miot {
    fn cached(&self, urn: String) -> Operation<'_, Arc<Value>> {
        Box::pin(async move {
            definition_url(&urn)?;
            let root = self
                .cache
                .clone()
                .ok_or(Error::Unavailable("model cache"))?;
            tokio::task::spawn_blocking(move || cache::load(&root, &urn))
                .await
                .map_err(|_| Error::Storage("offline model unavailable"))?
                .map(Arc::new)
                .ok_or(Error::Unavailable("model not cached"))
        })
    }
    fn definition(&self, urn: String) -> Operation<'_, Arc<Value>> {
        Box::pin(async move {
            let url = definition_url(&urn)?;
            let cache = self.cache.as_ref().filter(|_| cache::versioned(&urn));
            if let Some(root) = cache {
                let (dir, key) = (root.clone(), urn.clone());
                if let Ok(Some(model)) =
                    tokio::task::spawn_blocking(move || cache::load(&dir, &key)).await
                {
                    return Ok(Arc::new(model));
                }
            }
            crate::network::Purpose::Model
                .begin()
                .map_err(Error::Unavailable)?;
            let mut response = self.client.get(url).send().await.map_err(|error| {
                if error.is_timeout() {
                    Error::Timeout("MIOT provider")
                } else {
                    Error::Unavailable("MIOT provider")
                }
            })?;
            if response.status() == StatusCode::NOT_FOUND {
                return Err(Error::Unavailable("MIOT definition not found"));
            }
            if !response.status().is_success() {
                return Err(Error::Unavailable("MIOT definition"));
            }
            let mut data = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| Error::Unavailable("MIOT definition"))?
            {
                if chunk.len() > MAX_DEFINITION - data.len() {
                    return Err(Error::Protocol("oversized MIOT definition"));
                }
                data.extend_from_slice(&chunk);
            }
            let value: Value =
                serde_json::from_slice(&data).map_err(|_| Error::Protocol("MIOT definition"))?;
            if value.get("type").is_some_and(|kind| kind != &urn) {
                return Err(Error::Protocol("MIOT model mismatch"));
            }
            if value["services"].as_array().is_none_or(Vec::is_empty) {
                return Err(Error::Protocol("missing services"));
            }
            let value = Arc::new(value);
            if let Some(root) = cache {
                let (dir, model) = (root.clone(), value.clone());
                let _ = tokio::task::spawn_blocking(move || cache::save(&dir, &urn, &model)).await;
            }
            Ok(value)
        })
    }
}

// Optional, best-effort disk tier beneath Inventory's per-URN OnceCell.
// The application can always use the ordinary HTTPS model lookup on a miss.
mod cache {
    use super::{MAX_DEFINITION, Value, definition_url};
    use sha2::{Digest, Sha256};
    use std::{
        fs::{self, File, Metadata},
        io::{ErrorKind, Read, Write},
        path::{Component, Path, PathBuf},
        sync::Mutex,
    };
    use tempfile::NamedTempFile;

    const MAX_ENTRIES: usize = 512;
    const MAX_BYTES: u64 = 64 * 1024 * 1024;
    const MAX_FILE: u64 = MAX_DEFINITION as u64 + 1024;
    const FOLDER: &str = "miot-models-v1";
    static WRITER: Mutex<()> = Mutex::new(());

    pub(super) fn versioned(urn: &str) -> bool {
        let Some(rest) = urn.strip_prefix("urn:miot-spec-v2:device:") else {
            return false;
        };
        let mut parts = rest.split(':');
        (0..3).all(|_| parts.next().is_some_and(|s| !s.is_empty()))
            && parts
                .next()
                .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
    }

    fn filename(urn: &str) -> String {
        format!("{}.json", hex::encode(Sha256::digest(urn.as_bytes())))
    }

    fn private(meta: &Metadata) -> bool {
        if meta.file_type().is_symlink() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.mode() & 0o077 != 0 || (meta.is_file() && meta.nlink() != 1) {
                return false;
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return false;
            } // also reject junctions
        }
        true
    }

    fn folder(root: &Path, create: bool) -> Option<PathBuf> {
        if !root.is_absolute() || root.components().any(|c| c == Component::ParentDir) {
            return None;
        }
        let dir = root.join(FOLDER);
        for p in [root, dir.as_path()] {
            if create {
                let mut builder = fs::DirBuilder::new();
                builder.recursive(false); // never invent a missing parent directory
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                if let Err(error) = builder.create(p)
                    && error.kind() != ErrorKind::AlreadyExists
                {
                    return None;
                }
            }
            let meta = p.symlink_metadata().ok()?;
            if !meta.is_dir() || !private(&meta) {
                return None;
            }
        }
        Some(dir)
    }

    fn public(value: &Value) -> bool {
        match value {
            Value::Array(a) => a.iter().all(public),
            Value::Object(o) => o.iter().all(|(key, v)| {
                !matches!(
                    key.to_ascii_lowercase().as_str(),
                    "did"
                        | "device_id"
                        | "deviceid"
                        | "hub_did"
                        | "token"
                        | "access_token"
                        | "password"
                        | "authorization"
                        | "mac"
                        | "localip"
                ) && public(v)
            }),
            _ => true,
        }
    }

    fn valid(urn: &str, model: &Value) -> bool {
        versioned(urn)
            && definition_url(urn).is_ok()
            && model["type"] == urn
            && public(model)
            && mijia_service::inventory::normalize(model).is_ok()
    }

    pub(super) fn load(root: &Path, urn: &str) -> Option<Value> {
        let path = folder(root, false)?.join(filename(urn));
        let meta = path.symlink_metadata().ok()?;
        if !private(&meta) || !meta.is_file() || meta.len() > MAX_FILE {
            return None;
        }
        let file = File::open(&path).ok()?;
        let opened = file.metadata().ok()?;
        if !private(&opened) || !opened.is_file() || opened.len() != meta.len() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if opened.dev() != meta.dev() || opened.ino() != meta.ino() {
                return None;
            }
        }
        let mut raw = Vec::with_capacity(meta.len() as usize);
        file.take(MAX_FILE + 1).read_to_end(&mut raw).ok()?;
        if raw.len() as u64 != meta.len() {
            return None;
        }
        let mut doc: Value = serde_json::from_slice(&raw).ok()?;
        let model = doc.get_mut("model")?.take();
        let bytes = serde_json::to_vec(&model).ok()?;
        if bytes.len() > MAX_DEFINITION
            || doc["sha256"] != hex::encode(Sha256::digest(&bytes))
            || !valid(urn, &model)
        {
            return None;
        }
        Some(model)
    }

    fn room(dir: &Path, path: &Path, additional: u64) -> Option<()> {
        let mut bytes = additional;
        let mut count = 1;
        for item in fs::read_dir(dir).ok()?.take(MAX_ENTRIES + 1) {
            let item = item.ok()?;
            if item.path() != path {
                let meta = item.path().symlink_metadata().ok()?;
                if !private(&meta) || !meta.is_file() {
                    return None;
                }
                bytes = bytes.checked_add(meta.len())?;
                count += 1;
                if count > MAX_ENTRIES || bytes > MAX_BYTES {
                    return None;
                }
            }
        }
        Some(())
    }

    pub(super) fn save(root: &Path, urn: &str, model: &Value) -> Option<()> {
        if !valid(urn, model) {
            return None;
        }
        let bytes = serde_json::to_vec(model).ok()?;
        if bytes.len() > MAX_DEFINITION {
            return None;
        }
        let sha = hex::encode(Sha256::digest(&bytes));
        let _guard = WRITER.lock().ok()?;
        let dir = folder(root, true)?;
        let path = dir.join(filename(urn));
        match path.symlink_metadata() {
            Ok(info) if info.is_file() && private(&info) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            _ => return None,
        }
        let head = format!(r#"{{"sha256":"{sha}","model":"#);
        room(&dir, &path, (head.len() + bytes.len() + 1) as u64)?;
        let mut temp = NamedTempFile::new_in(&dir).ok()?;
        temp.write_all(head.as_bytes()).ok()?;
        temp.write_all(&bytes).ok()?;
        temp.write_all(b"}").ok()?;
        temp.as_file().sync_all().ok()?;
        temp.persist(&path).ok()?;
        #[cfg(unix)]
        File::open(&dir).ok()?.sync_all().ok()?;
        Some(())
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::miot::Miot;
        use mijia_service::ports::Models;
        use serde_json::json;

        const MODEL: &str = "urn:miot-spec-v2:device:light:0000A001:fixture:1";
        fn spec() -> Value {
            json!({"type":MODEL,"services":[{"iid":2,"type":"urn:miot-spec-v2:service:light:00007802:fixture:1",
                "properties":[{"iid":1,"type":"urn:miot-spec-v2:property:on:00000006:fixture:1",
                    "description":"开关","format":"bool","access":["read","write"]}]}]})
        }

        #[tokio::test]
        async fn offline_first_after_reopening_root() {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("private");
            let model = spec();
            assert!(load(&root, MODEL).is_none());
            save(&root, MODEL, &model).unwrap();
            // No HTTP fallback can succeed in this test.
            let mut second = Miot::new().unwrap().with_cache(root.clone());
            second.client = reqwest::Client::builder()
                .proxy(reqwest::Proxy::all("http://127.0.0.1:1").unwrap())
                .build()
                .unwrap();
            assert_eq!(*second.definition(MODEL.into()).await.unwrap(), model);
            let path = root.join(FOLDER).join(filename(MODEL));
            let other = format!("{MODEL}:revision");
            fs::rename(&path, root.join(FOLDER).join(filename(&other))).unwrap();
            assert!(load(&root, &other).is_none());
            assert!(load(&root, MODEL).is_none());
        }

        #[test]
        fn invalid_or_private_records_are_not_saved() {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("private");
            for (ptr, v) in [
                ("/type", json!("different")),
                ("/services", json!([])),
                ("/services/0/iid", json!(-1)),
                ("/services/0/properties", json!([{"iid":1},{"iid":1}])),
                (
                    "/services/0/properties/0/format",
                    json!({"token":"private"}),
                ),
            ] {
                let mut model = spec();
                *model.pointer_mut(ptr).unwrap() = v;
                assert!(save(&root, MODEL, &model).is_none());
            }
            let mut missing = spec();
            missing.as_object_mut().unwrap().shift_remove("type");
            assert!(save(&root, MODEL, &missing).is_none());
            let unversioned = MODEL.trim_end_matches(":1");
            missing["type"] = json!(unversioned);
            assert!(save(&root, unversioned, &missing).is_none());
            assert!(save(Path::new("relative"), MODEL, &spec()).is_none());
            assert!(!root.exists());
        }

        #[test]
        fn tampered_and_truncated_models_are_misses_and_can_be_repaired() {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("private");
            save(&root, MODEL, &spec()).unwrap();
            let path = root.join(FOLDER).join(filename(MODEL));
            let bytes = fs::read_to_string(&path).unwrap();
            fs::write(&path, bytes.replace("开关", "corrupt")).unwrap();
            assert!(load(&root, MODEL).is_none());
            fs::write(&path, b"{").unwrap();
            assert!(load(&root, MODEL).is_none());
            File::create(&path).unwrap().set_len(MAX_FILE + 1).unwrap();
            assert!(load(&root, MODEL).is_none());
            save(&root, MODEL, &spec()).unwrap();
            assert_eq!(load(&root, MODEL), Some(spec()));
            // A full cache must not delete a working definition.
            assert!(room(path.parent().unwrap(), &root.join("new"), MAX_BYTES).is_none());
            assert_eq!(load(&root, MODEL), Some(spec()));
        }

        #[test]
        fn concurrent_saves_leave_one_valid_private_file() {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("private");
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| save(&root, MODEL, &spec()).unwrap());
                }
            });
            assert_eq!(fs::read_dir(root.join(FOLDER)).unwrap().count(), 1);
            assert_eq!(load(&root, MODEL), Some(spec()));
        }

        #[cfg(unix)]
        #[test]
        fn links_and_non_private_files_cannot_be_used_as_models() {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("private");
            let redirected = tmp.path().join("redirect");
            save(&root, MODEL, &spec()).unwrap();
            symlink(&root, &redirected).unwrap();
            assert!(load(&redirected, MODEL).is_none());
            assert!(save(&redirected, MODEL, &spec()).is_none());
            let path = root.join(FOLDER).join(filename(MODEL));
            let original = tmp.path().join("regular");
            fs::rename(&path, &original).unwrap();
            symlink(&original, &path).unwrap();
            assert!(load(&root, MODEL).is_none());
            assert!(save(&root, MODEL, &spec()).is_none());
            fs::remove_file(&path).unwrap();
            fs::hard_link(&original, &path).unwrap();
            assert!(load(&root, MODEL).is_none());
            assert!(save(&root, MODEL, &spec()).is_none());
            fs::remove_file(&path).unwrap();
            fs::rename(&original, &path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(load(&root, MODEL).is_none());
            assert!(save(&root, MODEL, &spec()).is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_sees_only_the_complete_model_identifier() {
        let model = "urn:miot-spec-v2:device:light:0000A001:fixture:1";
        let url = definition_url(model).unwrap();
        assert_eq!(url.host_str(), Some("miot-spec.org"));
        assert!(url.query_pairs().eq([("type".into(), model.into())]));
        for invalid in [
            "demo",
            "urn:miot-spec-v2:device:test?extra",
            "urn:miot-spec-v2:device:a&b",
        ] {
            assert!(definition_url(invalid).is_err());
        }
    }
}
