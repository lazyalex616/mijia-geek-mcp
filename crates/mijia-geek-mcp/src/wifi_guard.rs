//! Extra traffic on the access point after accounting for local recordings
//! and all WAN egress. No phone identifiers or media enter the estimator.
use crate::viewers::State;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

type Point = [(u64, u64); 3];
const GAP: u64 = 10_000;
const KIB: u64 = 1024;
#[derive(Default)]
pub(crate) struct WifiGuard {
    points: VecDeque<Point>,
    seen: Option<Instant>,
    pub(crate) rate: Option<u64>,
    pub(crate) frozen: bool,
    last: State,
    pub(crate) end: crate::viewers::StreamEnd,
}

// Median across overlapping intervals reduces the effect of independent
// clock phases, keyframes and delayed delivery of an AP counter.
fn residual(a: Point, b: Point, min_ms: u64) -> Option<(u64, u64)> {
    let rate = |i: usize| {
        let ms = b[i].0.checked_sub(a[i].0)?;
        if !(min_ms..=36_000).contains(&ms) {
            return None;
        }
        let count = b[i].1.checked_sub(a[i].1)?;
        u64::try_from(u128::from(count) * 1000 / u128::from(ms)).ok()
    };
    let ap = rate(0)?;
    let nas = rate(1)?;
    let wan = rate(2)?;
    // The AP includes transport headers. Cap the margin so large file
    // transfers cannot arbitrarily increase the minimum detectable rate.
    let other = nas.checked_add(wan)?;
    let margin = (nas / 20 + wan / 50).min(40 * KIB);
    let local = ap.saturating_sub(other).saturating_sub(margin);
    Some((local, other))
}

// A remaining low-rate viewer can dip below the entry threshold during
// recording uploads. Keep the same lower floor for dating the last active
// interval, so these dips cannot be counted as quiet before the actual exit.
fn threshold(previous: State, other: u64, ceiling: u64) -> u64 {
    let entry = (other / 5).clamp(10 * KIB, ceiling);
    if previous == State::Viewing {
        (entry / 2).clamp(8 * KIB, 18 * KIB)
    } else {
        entry
    }
}

impl WifiGuard {
    pub(crate) fn update(&mut self, point: Option<Point>, now: Instant) -> State {
        let Some(p) = point.filter(|p| p[0].0 == p[1].0 && p[0].0.abs_diff(p[2].0) <= 4500) else {
            *self = Self::default();
            return State::Unknown;
        };
        if self
            .seen
            .is_some_and(|t| now < t || now.duration_since(t) > Duration::from_millis(GAP))
            || self.points.back().is_some_and(|last| {
                last.iter().zip(p).any(|(old, new)| {
                    new.0 < old.0
                        || new.0 - old.0 > GAP
                        || new.1 < old.1
                        || (new.0 == old.0 && new.1 != old.1)
                })
            })
        {
            *self = Self::default();
        }
        self.seen = Some(now);
        if self
            .points
            .back()
            .is_some_and(|last| last[0].0 == p[0].0 || last[2].0 == p[2].0)
        {
            return self.last;
        }
        // Timestamp the right edge of the last active interval. Compare
        // independent *new* samples only. Duplicate polls are not votes.
        let recent = self.points.back().and_then(|old| {
            if (0..3).any(|i| p[i].0 - old[i].0 > 6500) {
                return None;
            }
            let (extra, other) = residual(*old, p, 1500)?;
            let ap = u128::from(p[0].1 - old[0].1) * 1000 / u128::from(p[0].0 - old[0].0);
            if ap == 0 || ap * 2 < u128::from(other) {
                return None;
            }
            Some(extra >= threshold(self.last, other, 40 * KIB))
        });
        self.end.observe(now, recent);
        self.points.push_back(p);
        while self.points.len() > 20
            || self
                .points
                .front()
                .is_some_and(|old| p[0].0 - old[0].0 > 23_000)
        {
            self.points.pop_front();
        }
        self.rate = None;
        self.frozen = self
            .points
            .iter()
            .any(|old| p[0].0 - old[0].0 >= 6000 && old[0].1 == p[0].1);
        if self.frozen {
            self.end = Default::default();
            self.last = State::Unknown;
            return self.last;
        }
        // A new stream can start while an old idle timer is almost due.
        // Use a shorter window for large new bursts, never to clear a hold.
        let burst = self
            .points
            .iter()
            .rev()
            .find(|old| p[0].0 - old[0].0 >= 7500)
            .and_then(|old| residual(*old, p, 5000))
            .filter(|&(extra, other)| extra >= (other / 6).clamp(80 * KIB, 128 * KIB));
        let mut rates = Vec::new();
        for recent in self.points.iter().rev().take(2) {
            for old in &self.points {
                if recent[0].0.saturating_sub(old[0].0) < 12_000 {
                    break;
                }
                if let Some((rate, other)) = residual(*old, *recent, 5000) {
                    // A broken AP counter may report occasional control
                    // traffic even though it misses entire video streams.
                    let span = recent[0].0 - old[0].0;
                    let ap = u128::from(recent[0].1 - old[0].1) * 1000 / u128::from(span);
                    if other > 16 * KIB && ap * 2 < u128::from(other) {
                        continue;
                    }
                    rates.push((rate, other));
                }
            }
        }
        self.last = if let Some((extra, _)) = burst {
            self.rate = Some(extra);
            State::Viewing
        } else if rates.len() < 3 {
            State::Unknown
        } else {
            rates.sort_unstable();
            let (rate, other) = rates[rates.len() / 2];
            self.rate = Some(rate);
            if rate >= threshold(self.last, other, 36 * KIB) {
                State::Viewing
            } else {
                State::Quiet
            }
        };
        self.last
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sample(n: u64, local: u64) -> Point {
        let t = 1000 + n * 3000;
        // AP total includes NAS video, raw WAN and a possible extra LAN stream.
        [
            (t, n * 693000 + local),
            (t, n * 300000),
            (t + 500, n * 360000),
        ]
    }
    #[test]
    fn long_window_must_clear_before_counting_the_final_quiet_intervals() {
        let now = Instant::now();
        let mut g = WifiGuard::default();
        let mut previous = State::Unknown;
        let mut released = false;
        for i in 0..40 {
            let at = now + Duration::from_secs(i * 3);
            let state = g.update(Some(sample(i, i.min(18) * 600_000)), at);
            if i == 21 {
                assert_eq!(state, State::Viewing);
            }
            if previous == State::Viewing && state == State::Quiet {
                let last = g.end.confirmed(at, 18).unwrap();
                assert!(last >= now + Duration::from_secs(54));
                assert!(at.duration_since(last) >= Duration::from_secs(6));
                released = true;
            }
            previous = state;
        }
        assert!(released);
    }
    #[test]
    fn total_accounts_for_background_and_multiple_viewers() {
        let start = Instant::now();
        let mut g = WifiGuard::default();
        let mut bytes = 0;
        for i in 0..=110 {
            bytes += match i {
                20..=35 => 600000,
                36..=75 => 180000,
                _ => 0,
            };
            let p = sample(i, bytes);
            let t = start + Duration::from_secs(i * 3);
            let state = g.update(Some(p), t);
            if (10..20).contains(&i) || i >= 87 {
                assert_eq!(state, State::Quiet);
            }
            if (24..=75).contains(&i) {
                assert_eq!(state, State::Viewing);
            }
            assert_eq!(state, g.update(Some(p), t));
        }
    }
    #[test]
    fn a_dip_during_recording_neither_opens_a_view_nor_ends_an_existing_one() {
        let start = Instant::now();
        let mut g = WifiGuard::default();
        let mut bytes = 0;
        let mut released = false;
        for i in 0..=50 {
            // The fixture already has 3600 B/s overhead after subtraction.
            let rate = match i {
                1..=10 | 21..=36 => 27 * KIB,
                11..=20 => 60 * KIB,
                _ => 3600,
            };
            bytes += (rate - 3600) * 3;
            let now = start + Duration::from_secs(i * 3);
            let previous = g.last;
            let state = g.update(Some(sample(i, bytes)), now);
            if (7..=10).contains(&i) || i >= 45 {
                assert_eq!(state, State::Quiet);
            }
            if (19..=36).contains(&i) {
                assert_eq!(state, State::Viewing);
            }
            if previous == State::Viewing && state == State::Quiet {
                assert_eq!(
                    g.end.confirmed(now, 18),
                    Some(start + Duration::from_secs(108))
                );
                released = true;
            }
        }
        assert!(released);
        assert_eq!(threshold(State::Viewing, 0, 36 * KIB), 8 * KIB);
        assert_eq!(threshold(State::Unknown, 0, 36 * KIB), 10 * KIB);
    }

    #[test]
    fn never_deduct_a_relay_twice_or_assume_a_flat_station_is_idle() {
        let start = Instant::now();
        let mut g = WifiGuard::default();
        for i in 0..=20 {
            let mut p = sample(i, 0);
            p[0].1 = 342;
            assert_eq!(
                g.update(Some(p), start + Duration::from_secs(i * 3)),
                State::Unknown
            );
        }
        assert!(g.frozen);
        assert!(g.rate.is_none());
        for i in 21..=41 {
            g.update(Some(sample(i, 0)), start + Duration::from_secs(i * 3));
        }
        assert_eq!(g.last, State::Quiet);
        assert!(!g.frozen);
    }
    #[test]
    fn broken_or_stale_inputs_cannot_authorize_a_return() {
        let start = Instant::now();
        for b in 0..=4 {
            let mut g = WifiGuard::default();
            for i in 0..=20 {
                g.update(Some(sample(i, 0)), start + Duration::from_secs(i * 3));
            }
            assert_eq!(g.last, State::Quiet);
            let mut p = sample(21, 0);
            match b {
                0..=2 => p[b].1 = 0,
                3 => p[2].0 += 6000,
                _ => (),
            }
            assert_eq!(
                g.update((b != 4).then_some(p), start + Duration::from_secs(63)),
                State::Unknown
            );
            assert!(g.rate.is_none());
        }
    }
}
