//! Monotonic quiet-time gate for returning a stationary camera to a preset.

use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_secs(90);
// Even a slow reconnect must leave time for fresh, stable motor samples.
const MAX_RECOVERY_CREDIT: Duration = Duration::from_secs(70);
const MAX_GAP: Duration = Duration::from_secs(15);
const REFRESH_HOME: Duration = Duration::from_secs(31);
const FRESH: Duration = Duration::from_secs(8);

#[derive(PartialEq, Eq)]
struct Pose {
    position: (i32, i32),
    zoom: Option<u8>,
    target: (i32, i32, u8),
    index: u8,
}

struct Observation {
    pose: Pose,
    sampled: Instant,
    since: Instant,
    last_event: Instant,
    sent: bool,
}

#[derive(Default)]
pub(crate) struct Quiet {
    shared: bool,
    viewing_hold: bool,
    observation: Option<Observation>,
}

impl Quiet {
    // A rolling traffic window may remain busy after the last packet.
    // Preserve the independent motion clock while suppressing dispatch.
    pub(crate) fn hold(&mut self, held: bool) {
        self.viewing_hold = held;
    }

    pub(crate) fn share_slot(&mut self) {
        self.shared = true;
    }
    // A cached home observation can never trigger a preset return. A
    // scheduled calibration separately reads and compares the live position.
    fn max_gap(&self) -> Duration {
        if self.shared && self.home() {
            Duration::from_secs(39)
        } else {
            MAX_GAP
        }
    }
    pub(crate) fn observe(
        &mut self,
        now: Instant,
        position: (i32, i32),
        zoom: Option<u8>,
        target: (i32, i32, u8),
        index: u8,
    ) {
        let allowed = self.max_gap();
        let pose = Pose {
            position,
            zoom,
            target,
            index,
        };
        if let Some(o) = &mut self.observation
            && o.pose == pose
        {
            // A gap invalidates continuity, but cannot prove that the camera
            // moved. Preserve the dispatch latch for this unchanged pose.
            if now < o.last_event || now.saturating_duration_since(o.sampled) > allowed {
                o.since = now;
            }
            o.sampled = now;
            o.last_event = now;
            return;
        }
        self.observation = Some(Observation {
            pose,
            sampled: now,
            since: now,
            last_event: now,
            sent: false,
        });
    }

    // Only the first real pose after yielding a motor slot can use an exit
    // timestamp. The new position may differ from the pre-viewing position.
    // Preserve any newer visit or marker, and never reuse a stale exit.
    pub(crate) fn recover(
        &mut self,
        now: Instant,
        position: (i32, i32),
        zoom: Option<u8>,
        target: (i32, i32, u8),
        index: u8,
        exit: Option<Instant>,
    ) {
        let since = exit.and_then(|exit| {
            let age = now.checked_duration_since(exit)?;
            if age > QUIET {
                return None;
            }
            let bounded = now - age.min(MAX_RECOVERY_CREDIT);
            let Some(old) = self.observation.as_ref() else {
                // First motor read: the caller requires a complete new
                // viewing window and an unchanged target since startup.
                return Some(bounded);
            };
            if old.sampled >= exit
                || old.last_event > now
                || old.pose.index != index
                || old.pose.target != target
            {
                return None;
            }
            Some(old.since.max(bounded))
        });
        // Normal pose comparison preserves the sent latch on an unchanged
        // lens. A gap with no qualified release starts a full new interval.
        self.observe(now, position, zoom, target, index);
        if let Some(o) = &mut self.observation {
            o.since = since.unwrap_or(now);
        }
    }

    pub(crate) fn visit(&mut self, now: Instant, age: Duration) {
        let Some(o) = &mut self.observation else {
            return;
        };
        if now < o.last_event {
            o.since = now;
        } else if let Some(opened) = now.checked_sub(age) {
            // Re-reading a visit advances its age, not its original timestamp.
            o.since = o.since.max(opened);
        }
        o.last_event = now;
    }

    pub(crate) fn remaining(&self, now: Instant) -> u64 {
        if self.viewing_hold {
            return QUIET.as_secs();
        }
        let Some(o) = &self.observation else {
            return QUIET.as_secs();
        };
        if now < o.last_event || now.saturating_duration_since(o.sampled) > self.max_gap() {
            return QUIET.as_secs();
        }
        // Round the time left up so a fractional second cannot fire early.
        QUIET
            .as_secs()
            .saturating_sub(now.saturating_duration_since(o.since).as_secs())
    }

    pub(crate) fn idle(&self, now: Instant) -> bool {
        self.observation.as_ref().is_some_and(|o| {
            now.checked_duration_since(o.sampled).is_some_and(|age| {
                age <= FRESH || (self.shared && self.home() && age <= REFRESH_HOME)
            }) && self.remaining(now) == 0
        })
    }

    pub(crate) fn home(&self) -> bool {
        self.observation.as_ref().is_some_and(|o| {
            let p = &o.pose;
            p.position.0.abs_diff(p.target.0) < 2
                && p.position.1.abs_diff(p.target.1) < 2
                && p.zoom.is_none_or(|zoom| zoom == p.target.2)
        })
    }

    pub(crate) fn due(&self, now: Instant) -> bool {
        self.idle(now) && !self.home() && self.observation.as_ref().is_some_and(|o| !o.sent)
    }

    pub(crate) fn sent(&mut self) {
        if let Some(o) = &mut self.observation {
            o.sent = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: (i32, i32, u8) = (40, 45, 1);
    const AWAY: (i32, i32) = (42, 45);

    fn tick(q: &mut Quiet, now: Instant) {
        q.observe(now, AWAY, Some(1), TARGET, 1);
    }

    fn hold(q: &mut Quiet, t: Instant) {
        for sec in (0..=90).step_by(15) {
            tick(q, t + Duration::from_secs(sec));
        }
    }

    #[test]
    fn boundaries_are_inclusive_and_require_fresh_telemetry() {
        let mut q = Quiet::default();
        let t = Instant::now();
        assert!(!q.home() && !q.idle(t) && !q.due(t));
        assert_eq!(q.remaining(t), 90);
        for sec in (0..=82).step_by(2) {
            tick(&mut q, t + Duration::from_secs(sec));
        }
        let end = t + QUIET;
        let early = end - Duration::from_nanos(1);
        assert_eq!(q.remaining(early), 1);
        assert!(!q.due(early));
        assert!(q.due(end)); // Last sample is exactly 8 seconds old.
        assert!(!q.idle(end + Duration::from_nanos(1)));
        tick(&mut q, end + Duration::from_secs(1));
        assert!(q.due(end + Duration::from_secs(1)));
    }

    #[test]
    fn tolerance_is_per_axis_and_unknown_zoom_is_not_a_mismatch() {
        let t = Instant::now();
        let mut q = Quiet::default();
        for (pos, zoom, home) in [
            ((39, 46), None, true),
            ((41, 44), Some(1), true),
            ((38, 45), None, false),
            ((40, 47), Some(1), false),
            ((40, 45), Some(2), false),
            ((i32::MIN, i32::MAX), None, false),
        ] {
            for sec in (0..=90).step_by(10) {
                q.observe(t + Duration::from_secs(sec), pos, zoom, TARGET, 1);
            }
            assert_eq!(q.home(), home);
            assert!(q.idle(t + QUIET));
            assert_eq!(q.due(t + QUIET), !home);
        }
    }

    #[test]
    fn sharing_a_slot_does_not_weaken_away_pose_freshness() {
        let mut q = Quiet::default();
        q.share_slot();
        let t = Instant::now();
        for step in 0..=3 {
            q.observe(
                t + Duration::from_secs(30 * step),
                (40, 45),
                None,
                TARGET,
                1,
            );
        }
        assert!(q.idle(t + Duration::from_secs(101)));
        assert!(!q.due(t + Duration::from_secs(101)));
        let moved = t + Duration::from_secs(120);
        hold(&mut q, moved);
        assert!(q.due(moved + QUIET));
        assert!(!q.due(moved + QUIET + Duration::from_secs(9)));
        tick(&mut q, moved + QUIET + Duration::from_secs(16));
        assert!(!q.due(moved + QUIET + Duration::from_secs(16)));
    }
    #[test]
    fn every_pose_or_target_change_restarts_the_timer() {
        let t = Instant::now();
        for (pos, zoom, target, index) in [
            ((43, 45), Some(1), TARGET, 1),
            ((42, 46), Some(1), TARGET, 1),
            (AWAY, Some(2), TARGET, 1),
            (AWAY, None, TARGET, 1),
            (AWAY, Some(1), (41, 45, 1), 1),
            (AWAY, Some(1), (40, 46, 1), 1),
            (AWAY, Some(1), (40, 45, 2), 1),
            (AWAY, Some(1), TARGET, 2),
        ] {
            let mut q = Quiet::default();
            hold(&mut q, t);
            assert!(q.due(t + QUIET));
            q.observe(t + QUIET, pos, zoom, target, index);
            assert_eq!(q.remaining(t + QUIET), 90);
            assert!(!q.idle(t + QUIET));
        }
    }

    #[test]
    fn missed_sample_and_backwards_time_invalidate_continuity() {
        let t = Instant::now();
        let mut q = Quiet::default();
        hold(&mut q, t); // The 15 second gap itself is permitted.
        assert!(q.due(t + QUIET));
        let later = t + QUIET + MAX_GAP + Duration::from_nanos(1);
        tick(&mut q, later);
        assert_eq!(q.remaining(later), 90);
        hold(&mut q, later);
        assert!(q.due(later + QUIET));
        let earlier = later + QUIET - Duration::from_secs(1);
        assert!(!q.due(earlier));
        tick(&mut q, earlier);
        assert_eq!(q.remaining(earlier), 90);
    }

    #[test]
    fn visits_use_the_original_open_time_and_do_not_refresh_samples() {
        let t = Instant::now();
        let mut q = Quiet::default();
        hold(&mut q, t);
        let now = t + QUIET;
        q.visit(now, Duration::from_secs(60));
        assert_eq!(q.remaining(now), 30);
        for sec in [10, 20, 30] {
            let at = now + Duration::from_secs(sec);
            q.visit(at, Duration::from_secs(60 + sec));
            assert!(!q.idle(at)); // A visit is not a position sample.
            tick(&mut q, at);
            assert_eq!(q.remaining(at), 30 - sec);
        }
        let end = now + Duration::from_secs(30);
        q.visit(end, Duration::MAX);
        assert!(q.due(end));
        q.visit(end, Duration::ZERO);
        assert_eq!(q.remaining(end), 90);
    }

    #[test]
    fn recovery_credit_is_bounded_and_requires_fresh_stable_readings() {
        let t = Instant::now();
        let exit = t + Duration::from_secs(30);
        for (age, remaining) in [(22, 68), (70, 20), (80, 20), (91, 90)] {
            let mut q = Quiet::default();
            q.observe(t, (40, 45), Some(1), TARGET, 1);
            let now = exit + Duration::from_secs(age);
            q.recover(now, AWAY, Some(1), TARGET, 1, Some(exit));
            assert_eq!(q.remaining(now), remaining);
            assert!(!q.due(now + Duration::from_secs(remaining)));
            let moved = now + Duration::from_secs(2);
            q.observe(moved, (46, 45), Some(1), TARGET, 1);
            assert_eq!(q.remaining(moved), 90);
        }
    }

    #[test]
    fn recovery_keeps_the_latch_and_later_visit() {
        let mut q = Quiet::default();
        let start = Instant::now();
        hold(&mut q, start);
        let at = |s| start + Duration::from_secs(s);
        q.sent();
        q.visit(at(120), Duration::ZERO);
        q.recover(at(150), AWAY, Some(1), TARGET, 1, Some(at(110)));
        assert_eq!(q.remaining(at(150)), 60);
        for i in (150..=210).step_by(10) {
            tick(&mut q, at(i));
            assert!(!q.due(at(i)));
        }
        assert!(q.idle(at(210)));
    }

    #[test]
    fn no_replay_after_visit_or_gap_until_a_new_pose_settles() {
        let t = Instant::now();
        let mut q = Quiet::default();
        hold(&mut q, t);
        assert!(q.due(t + QUIET));
        q.sent();
        assert!(q.idle(t + QUIET) && !q.due(t + QUIET));
        q.visit(t + QUIET, Duration::ZERO);
        let restart = t + QUIET + Duration::from_secs(20);
        hold(&mut q, restart);
        let at = restart + QUIET;
        assert!(q.idle(at) && !q.due(at));
        for sec in (0..=90).step_by(10) {
            let now = at + Duration::from_secs(sec);
            q.observe(now, (43, 45), Some(1), TARGET, 1);
            assert_eq!(q.due(now), sec == 90);
        }
    }
}
