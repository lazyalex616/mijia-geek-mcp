//! A remote, non-human camera relay shares the router's upload path.
//! Compare independent cumulative readings over time rather than subtracting
//! instantaneous bitrates, which change sharply on each video keyframe.
use crate::viewers::State;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const WINDOW: u64 = 24_000;
const GAP: u64 = 10_000;
const MIN_SPAN: u64 = 17_000;
type Pair = [(u64, u64); 2];

// A short transfer remains visible in many overlapping 24 s measurements.
// Keep vetoing movement while it is present. Only independent new bytes
// beyond the opening seconds can turn it into a sustained viewing signal.
const MIN_EXTRA: u64 = 7 * 1024;
const STEP: u64 = 48 * 1024;
const OPEN_MS: u64 = 8_000;
const MIN_TAIL: u64 = 12_000;

#[derive(Clone, Copy)]
struct Burst {
    start: Instant,
    first_ms: u64,
    tail: Pair,
    tail_at: Instant,
}

#[derive(Clone, Copy)]
pub(crate) struct Isolated {
    pub start: Instant,
    pub end: Instant,
}

impl Isolated {
    // A very short app visit can look identical to a background upload.
    // At dispatch, a matching visit must protect the entire burst, even
    // when its open time has just fallen outside the idle interval.
    pub fn visit_age(&self, now: Instant, age: Duration) -> Duration {
        if now.checked_sub(age).is_some_and(|opened| {
            opened <= self.end
                && self.start.saturating_duration_since(opened) <= Duration::from_secs(15)
        }) {
            now.saturating_duration_since(self.end)
        } else {
            age
        }
    }
}

fn extra(wan: u64, relay: u64, zoom: bool) -> u64 {
    let overhead = if zoom {
        (relay / 7).min(16 * 1024)
    } else {
        (relay / 14).min(14 * 1024)
    };
    wan.saturating_sub(relay.saturating_add(overhead))
}

fn residual(old: Pair, new: Pair, min: u64, zoom: bool) -> Option<u64> {
    let wan = delta(old[0], new[0], min)?;
    let relay = delta(old[1], new[1], min)?;
    (relay != 0 && wan >= relay / 2).then(|| extra(wan, relay, zoom))
}

#[derive(Default)]
pub(crate) struct RelayGuard {
    samples: VecDeque<Pair>,
    seen: Option<Instant>,
    pub(crate) rates: Option<(u64, u64)>,
    last: State,
    pub(crate) end: crate::viewers::StreamEnd,
    pub(crate) tentative: bool,
    burst: Option<Burst>,
    pub(crate) isolated: Option<Isolated>,
}

fn delta(old: (u64, u64), new: (u64, u64), min_ms: u64) -> Option<u64> {
    let ms = new.0.checked_sub(old.0)?;
    if !(min_ms..=WINDOW + GAP).contains(&ms) {
        return None;
    }
    let bytes = new.1.checked_sub(old.1)?;
    u64::try_from(u128::from(bytes) * 1000 / u128::from(ms)).ok()
}

impl RelayGuard {
    pub(crate) fn update(
        &mut self,
        pair: Option<Pair>,
        raw: State,
        now: Instant,
        zoom_relay: bool,
    ) -> State {
        let Some(point) = pair else {
            *self = Self::default();
            // A missing relay cannot discount any of the WAN bytes.
            return raw;
        };
        if self
            .seen
            .is_some_and(|t| now < t || now.duration_since(t) > Duration::from_millis(GAP))
            || self.samples.back().is_some_and(|old| {
                old.iter().zip(point).any(|(a, b)| {
                    b.0 < a.0 || b.0 - a.0 > GAP || b.1 < a.1 || (a.0 == b.0 && a.1 != b.1)
                })
            })
        {
            *self = Self::default();
        }
        self.seen = Some(now);
        if let Some(old) = self.samples.back()
            && (old[0].0 == point[0].0 || old[1].0 == point[1].0)
        {
            return self.last;
        }
        if point[0].0.abs_diff(point[1].0) > 4000 {
            self.end = Default::default();
            self.last = State::Unknown;
            self.rates = None;
            self.burst = None;
            self.tentative = false;
            return self.last;
        }
        let short = self.samples.back().and_then(|old| {
            if (0..2).any(|i| point[i].0 - old[i].0 > 6500) {
                return None;
            }
            residual(*old, point, 1500, zoom_relay)
        });
        self.end.observe(now, short.map(|v| v >= MIN_EXTRA));
        self.samples.push_back(point);
        while self.samples.len() > 2
            && self
                .samples
                .get(1)
                .is_some_and(|old| (0..2).all(|i| point[i].0 - old[i].0 >= WINDOW))
        {
            self.samples.pop_front();
        }
        if self.samples.len() > 32 {
            self.samples.pop_front();
        }
        let old = self.samples.front().expect("current pair");
        let rates = delta(old[0], point[0], MIN_SPAN).zip(delta(old[1], point[1], MIN_SPAN));
        self.rates = rates;
        self.last = self.classify(point, now, zoom_relay, short, raw);
        self.last
    }

    pub(crate) fn burst_pending(&self) -> bool {
        self.burst.is_some()
    }

    fn classify(
        &mut self,
        point: Pair,
        now: Instant,
        zoom: bool,
        short: Option<u64>,
        raw: State,
    ) -> State {
        let previous = std::mem::take(&mut self.tentative);
        let Some((wan, relay)) = self.rates else {
            self.burst = None;
            return State::Unknown;
        };
        if relay == 0 {
            self.burst = None;
            return raw;
        }
        let rate = extra(wan, relay, zoom);
        if let Some(mut pulse) = self.burst.take() {
            let span = point[0].0.saturating_sub(pulse.first_ms);
            // No exemptions on a gap, an ambiguous reading or a continuing
            // transfer. For weak streams compare a whole new tail as well.
            let Some(step) = short else {
                return State::Viewing;
            };
            if span > WINDOW + GAP || (span > OPEN_MS && step >= STEP) {
                return State::Viewing;
            }
            if span <= OPEN_MS && step >= MIN_EXTRA {
                pulse.tail = point;
                pulse.tail_at = now;
            }
            let tail_ms = point[0].0.saturating_sub(pulse.tail[0].0);
            let tail = residual(pulse.tail, point, 5_000, zoom);
            if tail_ms >= 8_000 && tail.is_none_or(|v| v >= MIN_EXTRA) {
                return State::Viewing;
            }
            if rate < MIN_EXTRA {
                if tail_ms < MIN_TAIL || tail.is_none() || step >= MIN_EXTRA {
                    return State::Viewing;
                }
                self.isolated = Some(Isolated {
                    start: pulse.start,
                    end: pulse.tail_at,
                });
                return State::Quiet;
            }
            self.burst = Some(pulse);
            self.tentative = true;
            return State::Quiet;
        }
        if rate < MIN_EXTRA {
            return State::Quiet;
        }
        if self.last == State::Quiet && !previous && short.is_some_and(|v| v >= STEP) {
            self.burst = Some(Burst {
                start: now,
                first_ms: point[0].0,
                tail: point,
                tail_at: now,
            });
            self.tentative = true;
            return State::Quiet;
        }
        if rate >= 32 * 1024 || previous || self.last != State::Quiet {
            State::Viewing
        } else {
            self.tentative = true;
            State::Quiet
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn feed(g: &mut RelayGuard, at: Instant, i: u64, wan: u64, relay: u64) -> State {
        g.update(
            Some([(5000 + i * 3000, wan), (5500 + i * 3000, relay)]),
            State::Viewing,
            at + Duration::from_secs(i * 3),
            false,
        )
    }
    #[test]
    fn one_relay_and_an_extra_phone_then_only_relay() {
        let mut g = RelayGuard::default();
        let t = Instant::now();
        for i in 0..80 {
            let viewers = i.min(37u64).saturating_sub(18);
            let state = feed(&mut g, t, i, 330000 * i + viewers * 80000, 318000 * i);
            if i < 6 {
                assert_eq!(state, State::Unknown);
            }
            if (8..=18).contains(&i) || i >= 46 {
                assert_eq!(state, State::Quiet);
            }
            if (23..=39).contains(&i) {
                assert_eq!(state, State::Viewing);
            }
        }
    }
    #[test]
    fn missing_meter_and_discontinuity_cannot_clear_a_busy_wan() {
        let mut g = RelayGuard::default();
        let t = Instant::now();
        for i in 0..10 {
            feed(&mut g, t, i, 60000 * i, 58000 * i);
        }
        assert_eq!(g.last, State::Quiet);
        assert_eq!(feed(&mut g, t, 10, 600000, 200), State::Unknown);
        assert_eq!(
            g.update(None, State::Viewing, t + Duration::from_secs(31), false),
            State::Viewing
        );
        assert!(g.rates.is_none());
    }
    #[test]
    fn zoom_transport_margin_is_bounded_and_specific_to_the_zoom_relay() {
        let start = Instant::now();
        for (zoom, rate, expected) in [
            (true, 72000, State::Quiet),
            (false, 72000, State::Viewing),
            (true, 85000, State::Viewing),
        ] {
            let mut g = RelayGuard::default();
            for i in 1..=15 {
                let pair = [(3000 * i, 3 * i * rate), (3000 * i, 3 * i * 60000)];
                g.update(
                    Some(pair),
                    State::Viewing,
                    start + Duration::from_secs(3 * i),
                    zoom,
                );
            }
            assert_eq!(g.last, expected);
        }
    }
    #[test]
    fn a_small_single_burst_suspends_dispatch_without_restarting_the_timer() {
        let mut guard = RelayGuard::default();
        let t = Instant::now();
        for i in 0..10 {
            feed(&mut guard, t, i, 330000 * i, 318000 * i);
        }
        assert_eq!(guard.last, State::Quiet);
        assert_eq!(feed(&mut guard, t, 10, 3700000, 3180000), State::Quiet);
        assert!(guard.tentative);
        assert_eq!(feed(&mut guard, t, 10, 3700000, 3180000), State::Quiet);
        assert!(guard.tentative);
        // The 24 s sum still contains the same burst. A duplicate step
        // cannot promote it to a viewer, but dispatch remains blocked.
        assert_eq!(feed(&mut guard, t, 11, 4030000, 3498000), State::Quiet);
        assert!(guard.tentative);
    }
    #[test]
    fn no_relay_bytes_does_not_disable_base_detection() {
        let mut g = RelayGuard::default();
        let t = Instant::now();
        for i in 0..12 {
            feed(&mut g, t, i, i * 1000, 0);
        }
        assert_eq!(g.last, State::Viewing);
        assert_eq!(g.update(None, State::Unknown, t, false), State::Unknown);
    }
    #[test]
    fn three_heavy_deltas_stay_pending_until_the_whole_window_clears() {
        let mut g = RelayGuard::default();
        let t = Instant::now();
        for i in 0..30u64 {
            let burst = i.saturating_sub(10u64).min(3) * 700_000;
            let state = feed(&mut g, t, i, 330000 * i + burst, 318000 * i);
            if (11..21).contains(&i) {
                assert_eq!(state, State::Quiet);
                assert!(g.tentative && g.burst_pending());
            }
            if i >= 21 {
                assert_eq!(state, State::Quiet);
                assert!(!g.tentative);
            }
        }
        let episode = g.isolated.unwrap();
        assert_eq!(episode.start, t + Duration::from_secs(33));
        assert_eq!(episode.end, t + Duration::from_secs(39));
        let now = t + Duration::from_secs(100);
        assert_eq!(
            episode.visit_age(now, Duration::from_secs(71)),
            Duration::from_secs(61)
        );
        assert_eq!(
            episode.visit_age(now, Duration::from_secs(95)),
            Duration::from_secs(95)
        );
        assert_eq!(
            episode.visit_age(now, Duration::from_secs(10)),
            Duration::from_secs(10)
        );
    }

    #[test]
    fn sustained_or_interrupted_traffic_is_not_exempt() {
        let t = Instant::now();
        // 12 kB/s gross leaves 8429 B/s after the known relay margin.
        for step in [36_000u64, 300_000] {
            let mut g = RelayGuard::default();
            for i in 0..35u64 {
                let more = if i >= 11 {
                    720_000 + step * (i - 11)
                } else {
                    0
                };
                let s = feed(&mut g, t, i, 330000 * i + more, 318000 * i);
                if i >= 11 {
                    assert!(g.tentative || s == State::Viewing);
                    if i >= 18 {
                        assert_eq!(s, State::Viewing)
                    }
                }
            }
            assert!(g.isolated.is_none());
        }
        let mut g = RelayGuard::default();
        for i in 0..=11u64 {
            feed(
                &mut g,
                t,
                i,
                330000 * i + if i == 11 { 700_000 } else { 0 },
                318000 * i,
            );
        }
        assert!(g.burst_pending());
        assert_eq!(
            g.update(None, State::Unknown, t + Duration::from_secs(36), false),
            State::Unknown
        );
        assert!(!g.burst_pending() && g.isolated.is_none());
    }
}
