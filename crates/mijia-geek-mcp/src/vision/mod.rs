//! Camera observations use a credential-free private frame source.
//! The client cannot supply URLs, landmarks or a synthetic observation.
mod matcher;

use matcher::{Example, Matcher};
use mijia_gateway::camera::frame::FrameSource;
use mijia_mcp::tools::{
    GraphId,
    alignment::{AlignmentPort, Measurement},
};
use mijia_service::{Error, commit::camera::MODEL, ports::Operation};
use serde::Deserialize;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    io::Read,
    path::Path,
    sync::Arc,
};

const BAD: &str = "invalid private visual reference";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    model: String,
    did: String,
    graph: String,
    source: String,
    origin: [usize; 2],
    angle: i32,
    elevation: i32,
    samples: Vec<Example>,
}

pub struct Vision {
    source: FrameSource,
    matcher: Arc<Matcher>,
    pub graph: GraphId,
    pub automatic: bool,
    pub angle: i32,
    pub elevation: i32,
}

impl Vision {
    pub fn configured(
        env: &impl Fn(&str) -> Option<String>,
        did: &str,
    ) -> Result<Option<Arc<Self>>, &'static str> {
        let file = env("MIJIA_CAMERA_VISION_FILE").unwrap_or_default();
        let automatic = match env("MIJIA_CAMERA_AUTO_ALIGN").as_deref() {
            None | Some("" | "0") => false,
            Some("1") => true,
            _ => return Err("MIJIA_CAMERA_AUTO_ALIGN must be 0 or 1"),
        };
        if file.is_empty() && !automatic {
            return Ok(None);
        }
        let path = Path::new(&file);
        if !path.is_absolute() || did.is_empty() || path.is_symlink() {
            return Err(BAD);
        }
        let f = std::fs::File::open(path).map_err(|_| BAD)?;
        let meta = f.metadata().map_err(|_| BAD)?;
        if !meta.is_file() || meta.len() > 512 * 1024 {
            return Err(BAD);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(BAD);
            }
        }
        let mut buf = Vec::new();
        f.take(512 * 1024 + 1)
            .read_to_end(&mut buf)
            .map_err(|_| BAD)?;
        let cfg: Reference = serde_json::from_slice(&buf).map_err(|_| BAD)?;
        if cfg.model != MODEL
            || cfg.did != did
            || !(1..=101).contains(&cfg.angle)
            || !(1..=101).contains(&cfg.elevation)
        {
            return Err(BAD);
        }
        Ok(Some(Arc::new(Self {
            graph: cfg.graph.parse().map_err(|_| BAD)?,
            source: FrameSource::new(&cfg.source)?,
            matcher: Arc::new(Matcher::new(cfg.origin, cfg.samples)?),
            automatic,
            angle: cfg.angle,
            elevation: cfg.elevation,
        })))
    }
}

impl AlignmentPort for Vision {
    fn target(&self) -> (i32, i32) {
        (self.angle, self.elevation)
    }

    fn sample(&self) -> Operation<'_, Option<Measurement>> {
        Box::pin(async move {
            let bytes = self.source.capture().await.map_err(Error::Unavailable)?;
            let matcher = self.matcher.clone();
            tokio::task::spawn_blocking(move || {
                let mut hash = DefaultHasher::new();
                bytes.hash(&mut hash);
                let frame_hash = hash.finish();
                matcher
                    .jpeg(&bytes)
                    .map(|(dx, dy)| Measurement { dx, dy, frame_hash })
            })
            .await
            .map_err(|_| Error::Unavailable("local frame processing failed"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_default_vision_or_automatic_action() {
        assert!(Vision::configured(&|_| None, "101").unwrap().is_none());
        for value in ["1", "yes", "true"] {
            assert!(
                Vision::configured(
                    &|k| (k == "MIJIA_CAMERA_AUTO_ALIGN").then(|| value.to_owned()),
                    "101"
                )
                .is_err()
            );
        }
    }
}
