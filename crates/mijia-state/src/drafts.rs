use std::{
    fs::{self, File},
    path::PathBuf,
};

use mijia_service::{
    Error, Result,
    ports::{Document, Operation, Owner, State, Update},
};
use serde_json::Value;
use uuid::Uuid;

use crate::atomic;

#[derive(Clone)]
pub struct FileState {
    root: PathBuf,
}

struct Reservation {
    _file: File,
}
impl Owner for Reservation {}

fn blocking<T: Send + 'static>(
    op: impl FnOnce() -> Result<T> + Send + 'static,
) -> Operation<'static, T> {
    Box::pin(async move {
        tokio::task::spawn_blocking(op)
            .await
            .map_err(|_| Error::Storage("state worker stopped"))?
    })
}

impl FileState {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn access(&self, document: Document, edit: Option<Update>) -> Operation<'static, Value> {
        let root = self.root.clone();
        blocking(move || {
            atomic::directory(&root)?;
            let (root, filename) = match document {
                Document::Drafts => (root, "graph-drafts.json"),
                Document::Pending => (crate::pending::directory(&root)?, "pending-writes.json"),
            };
            let _guard = atomic::lock(&root.join(format!("{filename}.lock")), true)?;
            let path = root.join(filename);
            let mut current = atomic::load(&path)?;
            if document == Document::Pending {
                crate::pending::validate(&current)?;
            }
            let Some(edit) = edit else {
                return Ok(current);
            };
            let had_pending = document == Document::Pending
                && current
                    .as_object()
                    .is_some_and(|records| !records.is_empty());
            let previous: Vec<Uuid> = if document == Document::Drafts {
                current
                    .as_object()
                    .into_iter()
                    .flat_map(|map| map.keys())
                    .filter_map(|key| Uuid::parse_str(key).ok())
                    .collect()
            } else {
                vec![]
            };
            let reply = edit(&mut current)?;
            if document == Document::Pending {
                crate::pending::validate(&current)?;
                if had_pending
                    && current
                        .as_object()
                        .is_some_and(|records| records.is_empty())
                {
                    // Keep the sibling lock. Never unlink a nonempty or malformed journal.
                    atomic::remove_empty_journal(&path)?;
                    return Ok(reply);
                }
            }
            atomic::replace(&path, &current)?;
            // Claims also take the store lock before opening a per-draft file.
            // A removed record can only retire its own unused lock file.
            for id in previous {
                if current.get(id.to_string()).is_some() {
                    continue;
                }
                let lock = root.join(format!("draft-{id}.lock"));
                if lock.is_file()
                    && let Ok(guard) = atomic::lock(&lock, false)
                {
                    drop(guard);
                    let _ = fs::remove_file(lock);
                }
            }
            Ok(reply)
        })
    }
}

impl State for FileState {
    fn claim_writer(&self) -> Operation<'_, Box<dyn Owner>> {
        let root = self.root.clone();
        blocking(move || {
            atomic::directory(&root)?;
            let file =
                atomic::lock(&root.join("writer.lock"), false).map_err(|error| match error {
                    Error::Busy(_) => Error::Busy("another writer owns the state directory"),
                    other => other,
                })?;
            Ok(Box::new(Reservation { _file: file }) as Box<dyn Owner>)
        })
    }

    fn read(&self, document: Document) -> Operation<'_, Value> {
        self.access(document, None)
    }

    fn update(&self, document: Document, edit: Update) -> Operation<'_, Value> {
        self.access(document, Some(edit))
    }

    fn claim(&self, draft: Uuid) -> Operation<'_, Box<dyn Owner>> {
        let root = self.root.clone();
        blocking(move || {
            atomic::directory(&root)?;
            let _guard = atomic::lock(&root.join("graph-drafts.json.lock"), true)?;
            if atomic::load(&root.join("graph-drafts.json"))?
                .get(draft.to_string())
                .is_none()
            {
                return Err(Error::Unavailable("draft missing or expired"));
            }
            let file = atomic::lock(&root.join(format!("draft-{draft}.lock")), false)?;
            Ok(Box::new(Reservation { _file: file }) as Box<dyn Owner>)
        })
    }
}
