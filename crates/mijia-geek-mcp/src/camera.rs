//! Camera credentials are private deployment inputs. Read only on demand,
//! never from a tool argument, and keep out of command lines and responses.
use mijia_service::{
    Error, Result,
    commit::camera::{CalibrationPort, Camera, Status},
    ports::Operation,
};
use mijia_state::FileState;
use std::{
    io::Read,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub struct Settings {
    path: PathBuf,
    did: String,
}
struct DirectCamera {
    path: PathBuf,
    state: FileState,
}
impl Settings {
    pub fn bind(self, state: FileState) -> Result<Camera> {
        Camera::new(
            self.did,
            Box::new(DirectCamera {
                path: self.path,
                state,
            }),
        )
    }
}

pub fn configured(
    env: impl Fn(&str) -> Option<String>,
) -> std::result::Result<Option<Settings>, &'static str> {
    let path = env("MIJIA_CAMERA_CREDENTIALS").unwrap_or_default();
    let did = env("MIJIA_CAMERA_DID").unwrap_or_default();
    if path.is_empty() && did.is_empty() {
        return Ok(None);
    }
    if !Path::new(&path).is_absolute()
        || path.chars().any(char::is_control)
        || !did
            .parse::<u64>()
            .is_ok_and(|n| n != 0 && n.to_string() == did)
    {
        return Err(
            "set MIJIA_CAMERA_CREDENTIALS to an absolute file and MIJIA_CAMERA_DID to its decimal device ID",
        );
    }
    Ok(Some(Settings {
        path: PathBuf::from(path),
        did,
    }))
}

fn read(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let fail = || Error::Storage("private camera credentials unavailable");
    let meta = path.symlink_metadata().map_err(|_| fail())?;
    if !meta.is_file() || meta.len() > 8192 {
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
    let mut data = Zeroizing::new(Vec::with_capacity(8193));
    f.take(8193).read_to_end(&mut data).map_err(|_| fail())?;
    if data.is_empty() || data.len() > 8192 {
        return Err(fail());
    }
    Ok(data)
}

impl CalibrationPort for DirectCamera {
    fn request<'a>(&'a self, did: &'a str, execute: bool) -> Operation<'a, Status> {
        Box::pin(async move {
            let path = self.path.clone();
            let data = tokio::task::spawn_blocking(move || read(&path))
                .await
                .map_err(|_| Error::Storage("camera credential reader stopped"))??;
            let result = mijia_gateway::camera::connect(&data, did).await;
            drop(data);
            let session = result.map_err(Error::Unavailable)?;
            if !execute {
                return Ok(Status::Ready);
            }
            if !self.state.reserve_calibration().await? {
                return Ok(Status::Cooldown);
            }
            Ok(match session.calibrate().await {
                Ok(()) => Status::Sent,
                Err(_) => Status::Unknown,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_camera_settings_only() {
        assert!(configured(|_| None).unwrap().is_none());
        assert!(configured(|_| Some("123".into())).is_err());
        let temp = tempfile::tempdir().unwrap();
        for did in ["0", "1", "123", "001", "x", ""] {
            let result = configured(|k| {
                Some(if k == "MIJIA_CAMERA_DID" {
                    did.into()
                } else {
                    temp.path()
                        .join("camera.json")
                        .to_string_lossy()
                        .into_owned()
                })
            });
            assert_eq!(result.is_ok(), matches!(did, "1" | "123"));
        }
    }
    #[test]
    fn private_input_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let secret = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        assert!(read(secret.path()).is_err());
        std::fs::write(secret.path(), b"dummy").unwrap();
        assert_eq!(&**read(secret.path()).unwrap(), b"dummy");
        std::fs::write(secret.path(), vec![0; 8193]).unwrap();
        assert!(read(secret.path()).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let link = dir.path().join("link");
            std::fs::write(secret.path(), b"dummy").unwrap();
            symlink(secret.path(), &link).unwrap();
            assert!(read(&link).is_err());
            std::fs::set_permissions(secret.path(), std::fs::Permissions::from_mode(0o644))
                .unwrap();
            assert!(read(secret.path()).is_err());
        }
    }
}
