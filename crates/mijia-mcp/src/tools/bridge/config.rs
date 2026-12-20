//! A separate, explicit grant per Geek graph. MIPS authorization is not
//! accepted in its place: the fallback can work with an expired MIPS identity.
use super::{BAD, Error, Result};
use mijia_rules::{ContentRevision, GraphId};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, io::Read, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    pub hub_did: String,
    pub bindings: Vec<Binding>,
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Light,
    Switch,
    Mute,
    Contact,
    Occupancy,
    Motion,
    Humidity,
    Battery,
    Brightness,
    ColorTemperature,
    Volume,
    Temperature,
    Event,
}

#[derive(Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Extra {
    pub kind: Kind,
    pub siid: u32,
    pub piid: u32,
}
#[derive(Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    #[serde(default)]
    pub extra: Vec<Extra>,
    pub name: String,
    pub kind: Kind,
    pub graph: GraphId,
    pub hash: ContentRevision,
    pub did: String,
    pub siid: u32,
    pub piid: Option<u32>,
    pub eiid: Option<u32>,
    #[serde(default)]
    pub writable: bool,
    #[serde(default)]
    pub levels: Option<[u32; 2]>,
}

const LIMIT: u64 = 65536;
fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.chars().all(|c| c.is_alphanumeric() || " -_".contains(c))
        && s.trim() == s
}
impl Policy {
    pub fn parse(data: &[u8], trusted: &str) -> Result<Self> {
        if data.len() > LIMIT as usize {
            return Err(BAD);
        }
        let p: Policy = serde_json::from_slice(data).map_err(|_| BAD)?;
        let mut graphs = HashSet::new();
        let mut names = HashSet::new();
        let mut ports = HashSet::new();
        if trusted.is_empty()
            || trusted.len() > 32
            || !trusted.bytes().all(|c| c.is_ascii_digit())
            || p.hub_did != trusted
            || !(1..=32).contains(&p.bindings.len())
            || !p.bindings.iter().all(|b| {
                label(&b.name)
                    && names.insert(&b.name)
                    && b.graph.as_str().len() <= 128
                    && graphs.insert(&b.graph)
                    && !b.did.is_empty()
                    && b.did.len() <= 256
                    && !b.did.starts_with("proxy.")
                    && b.did != p.hub_did
                    && b.did
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b".:-_".contains(&c))
                    && b.siid != 0
                    && ports.insert((&b.did, b.siid, b.piid, b.eiid))
                    && b.valid_grant()
                    && (b.extra.is_empty()
                        || !b.writable
                            && b.kind != Kind::Event
                            && b.extra.len() <= 7
                            && b.extra.iter().all(|p| {
                                p.kind != Kind::Event
                                    && p.siid > 0
                                    && p.piid > 0
                                    && ports.insert((&b.did, p.siid, Some(p.piid), None))
                            }))
                    && match b.kind {
                        Kind::Event => b.piid.is_none() && b.eiid.is_some_and(|n| n > 0),
                        _ => b.eiid.is_none() && b.piid.is_some_and(|n| n > 0),
                    }
            })
        {
            return Err(BAD);
        }
        Ok(p)
    }
    pub fn load(path: &Path, trusted: &str) -> Result<Self> {
        const FILE: Error = Error::Storage("private Geek bridge policy");
        let meta = path.symlink_metadata().map_err(|_| FILE)?;
        if !path.is_absolute() || !meta.is_file() || meta.len() > LIMIT {
            return Err(FILE);
        }
        let f = std::fs::File::open(path).map_err(|_| FILE)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let m = f.metadata().map_err(|_| FILE)?;
            if m.mode() & 0o077 != 0
                || m.nlink() != 1
                || m.dev() != meta.dev()
                || m.ino() != meta.ino()
            {
                return Err(FILE);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(FILE);
            }
        }
        let mut buf = vec![];
        f.take(LIMIT + 1).read_to_end(&mut buf).map_err(|_| FILE)?;
        Self::parse(&buf, trusted)
    }
}
