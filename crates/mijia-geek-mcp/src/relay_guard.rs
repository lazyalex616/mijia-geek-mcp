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

#[derive(Default)]
pub(crate) struct RelayGuard {
    samples: VecDeque<Pair>,
    seen: Option<Instant>,
    pub(crate) rates: Option<(u64, u64)>,
    last: State,
    pub(crate) end: crate::viewers::StreamEnd,
    pub(crate) tentative: bool,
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
            return self.last;
        }
        let extra = |wan: u64, relay: u64| {
            let overhead = if zoom_relay {
                (relay / 7).min(16 * 1024)
            } else {
                (relay / 14).min(14 * 1024)
            };
            wan.saturating_sub(relay.saturating_add(overhead))
        };
        let recent = self.samples.back().and_then(|old| {
            if (0..2).any(|i| point[i].0 - old[i].0 > 6500) {
                return None;
            }
            let wan = delta(old[0], point[0], 1500)?;
            let relay = delta(old[1], point[1], 1500)?;
            if relay == 0 || wan < relay / 2 {
                return None;
            }
            Some(extra(wan, relay) >= 7 * 1024)
        });
        self.end.observe(now, recent);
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
        let previous = std::mem::take(&mut self.tentative);
        self.last = match rates {
            None => State::Unknown,
            // If the machine is not pulling video, retain all protection from
            // the unadjusted meter. No count or rate implies viewer identity.
            Some((_, 0)) => raw,
            Some((wan, relay)) => {
                // Local HTTP bytes omit packet/relay overhead. Bound the
                // allowance so a large relay never masks an extra full stream.
                // The low-rate zoom relay consistently carries a higher
                // transport share. Bind its allowance to its own model.
                let residual = extra(wan, relay);
                // A single small residual during a bitrate change can be
                // counter skew. Veto dispatch now, but require two distinct
                // readings to restart the timer. Large streams hold at once.
                if residual < 7 * 1024 {
                    State::Quiet
                } else if residual >= 32 * 1024 || previous || self.last != State::Quiet {
                    State::Viewing
                } else {
                    self.tentative = true;
                    State::Quiet
                }
            }
        };
        self.last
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
        assert_eq!(feed(&mut guard, t, 11, 4030000, 3498000), State::Viewing);
        assert!(!guard.tentative);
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
}
