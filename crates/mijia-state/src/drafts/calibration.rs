use super::{FileState, Reservation, blocking};
use crate::atomic;
use mijia_service::{
    Error, Result,
    ports::{Clock, WallClock},
};
use serde_json::json;
use std::{io::ErrorKind, path::Path};

const RECORD: &str = "camera-calibration.json";
const COOLDOWN_MS: u64 = 5 * 60 * 1000;
const MIN_VISUAL_MS: u64 = 30 * 60 * 1000;
const MAX_VISUAL_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_EVENT_AGE_MS: u64 = 180_000;

struct Visual {
    event_ms: u64,
    cooldown_ms: u64,
}

impl FileState {
    /// Reserve before sending. Even an uncertain dispatch keeps the cooldown.
    pub async fn reserve_calibration(&self) -> Result<bool> {
        let root = self.root.clone();
        blocking(move || reserve(&root, None, || WallClock.millis())).await
    }

    /// Reserve only for a recent observation taken after the last calibration.
    /// Both entry points share the same lock and durable dispatch timestamp.
    pub async fn reserve_visual_calibration(
        &self,
        event_ms: u64,
        cooldown_ms: u64,
    ) -> Result<bool> {
        let root = self.root.clone();
        let visual = Visual {
            event_ms,
            cooldown_ms,
        };
        blocking(move || reserve(&root, Some(visual), || WallClock.millis())).await
    }
}

fn reserve(root: &Path, visual: Option<Visual>, now: impl FnOnce() -> u64) -> Result<bool> {
    if let Some(request) = &visual
        && !(MIN_VISUAL_MS..=MAX_VISUAL_MS).contains(&request.cooldown_ms)
    {
        return Err(Error::Invalid(
            "visual calibration cooldown must be 30 minutes to 24 hours",
        ));
    }
    atomic::directory(root)?;
    let file = atomic::lock(&root.join(format!("{RECORD}.lock")), false).map_err(|e| match e {
        Error::Busy(_) => Error::Busy("camera calibration"),
        other => other,
    })?;
    let _guard = Reservation { file, draft: None };
    let path = root.join(RECORD);
    // atomic::load treats a missing document as {}. An existing {} is corrupt.
    let last = match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(_) => return Err(Error::Storage("cannot inspect calibration record")),
        Ok(_) => {
            let record = atomic::load(&path)?;
            let last = record["reservedAtMs"]
                .as_u64()
                .filter(|&t| t > 0 && record == json!({"reservedAtMs": t}))
                .ok_or(Error::Storage("invalid calibration record"))?;
            Some(last)
        }
    };
    let now = now();
    if now == 0 || last.is_some_and(|t| now.saturating_sub(t) < COOLDOWN_MS) {
        return Ok(false);
    }
    if let Some(Visual {
        event_ms,
        cooldown_ms,
    }) = visual
        && (event_ms == 0
            || now
                .checked_sub(event_ms)
                .is_none_or(|age| age > MAX_EVENT_AGE_MS)
            || last.is_some_and(|t| event_ms <= t || now.saturating_sub(t) < cooldown_ms))
    {
        return Ok(false);
    }
    // Reserve at dispatch time, never at the earlier observation time.
    atomic::replace(&path, &json!({"reservedAtMs": now}))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn independent_stores_share_one_reservation_and_respect_the_lock() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("private");
        let state = FileState::new(root.clone());
        assert!(state.reserve_calibration().await.unwrap());
        let other = FileState::new(root.clone());
        assert!(!other.reserve_calibration().await.unwrap());
        assert!(
            !other
                .reserve_visual_calibration(WallClock.millis(), MIN_VISUAL_MS)
                .await
                .unwrap()
        );
        let _guard = atomic::lock(&root.join(format!("{RECORD}.lock")), false).unwrap();
        assert!(matches!(
            other.reserve_calibration().await,
            Err(Error::Busy(_))
        ));
        assert!(matches!(
            other
                .reserve_visual_calibration(WallClock.millis(), MIN_VISUAL_MS)
                .await,
            Err(Error::Busy(_))
        ));
    }

    #[test]
    fn rollback_and_early_calls_leave_the_original_deadline_intact() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("private");
        let start = 1_000_000;
        assert!(reserve(&root, None, || start).unwrap());
        for now in [0, start - 1, start, start + 299_999] {
            assert!(!reserve(&root, None, || now).unwrap());
        }
        assert_eq!(
            atomic::load(&root.join(RECORD)).unwrap(),
            json!({"reservedAtMs": start})
        );
        assert!(reserve(&root, None, || start + 300_000).unwrap());
        assert!(!reserve(&root, None, || start + 300_001).unwrap());
    }

    fn visual(root: &Path, event_ms: u64, cooldown_ms: u64, now: u64) -> Result<bool> {
        reserve(
            root,
            Some(Visual {
                event_ms,
                cooldown_ms,
            }),
            || now,
        )
    }

    #[test]
    fn visual_rejects_invalid_cooldowns_stale_events_and_future_timestamps() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("private");
        let now = 1_000_000;
        for cooldown in [0, MIN_VISUAL_MS - 1, MAX_VISUAL_MS + 1, u64::MAX] {
            assert!(matches!(
                visual(&root, now, cooldown, now),
                Err(Error::Invalid(_))
            ));
        }
        for event in [0, now - 180_001, now + 1, u64::MAX] {
            assert!(!visual(&root, event, MIN_VISUAL_MS, now).unwrap());
        }
        assert!(!root.join(RECORD).exists());
        assert!(visual(&root, now - 180_000, MIN_VISUAL_MS, now).unwrap());
        assert_eq!(
            atomic::load(&root.join(RECORD)).unwrap(),
            json!({"reservedAtMs": now})
        );
    }

    #[test]
    fn both_modes_measure_their_cooldown_from_the_latest_reservation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("private");
        let start = 1_000_000;
        assert!(visual(&root, start, MAX_VISUAL_MS, start).unwrap());
        // Simulate an uncertain send. No success callback or in-memory owner is required.
        for now in [start - 1, start, start + 1, start + 299_999] {
            assert!(!visual(&root, now, MIN_VISUAL_MS, now).unwrap());
            assert!(!reserve(&root, None, || now).unwrap());
        }
        let manual = start + 300_000;
        assert!(reserve(&root, None, || manual).unwrap());
        let next = manual + MIN_VISUAL_MS;
        assert!(!visual(&root, next - 1, MIN_VISUAL_MS, next - 1).unwrap());
        assert!(visual(&root, next, MIN_VISUAL_MS, next).unwrap());
        let day = next + MAX_VISUAL_MS;
        assert!(!visual(&root, day - 1, MAX_VISUAL_MS, day - 1).unwrap());
        assert!(visual(&root, day, MAX_VISUAL_MS, day).unwrap());
    }

    #[test]
    fn invalid_records_are_never_replaced_or_removed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("private");
        let path = root.join(RECORD);
        assert!(reserve(&root, None, || 1).unwrap());
        for invalid in [
            "{",
            "{}",
            r#"{"reservedAtMs":0}"#,
            r#"{"reservedAtMs":"1"}"#,
            r#"{"reservedAtMs":1,"reservedAtMs":2}"#,
            r#"{"reservedAtMs":1,"other":true}"#,
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(matches!(
                reserve(&root, None, || 1_000_000),
                Err(Error::Storage(_))
            ));
            assert!(matches!(
                visual(&root, 3_000_000, MIN_VISUAL_MS, 3_000_000),
                Err(Error::Storage(_))
            ));
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
    }
}
