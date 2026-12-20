//! Single-unit, bounded local history. Power/mode samples have independent
//! heartbeats. Estimate only between adjacent observations of the same property.
use mijia_service::samples::ArchivedPoint;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MIN: u64 = 60_000;
const GAP: u64 = 35 * MIN;
const DAY: u64 = 1440 * MIN;
const EAST: u64 = 480 * MIN;
const MAX_TS: u64 = 253_402_300_799_999 - EAST;
const FIELDS: [&str; 6] = [
    "power",
    "mode",
    "temperature",
    "fan",
    "roomTemperature",
    "fault",
];
fn local_day(at: u64) -> u64 {
    (at + EAST) / DAY
}
fn boundary(day: u64) -> u64 {
    (day * DAY).saturating_sub(EAST)
}
fn date(mut days: u64) -> String {
    let mut year = 1970 + 400 * (days / 146097);
    days %= 146097;
    loop {
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let length = if leap { 366 } else { 365 };
        if days >= length {
            days -= length;
            year += 1;
            continue;
        }
        for (month, size) in [
            31,
            if leap { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ]
        .iter()
        .enumerate()
        {
            if days < *size {
                return format!("{year:04}-{:02}-{:02}", month + 1, days + 1);
            }
            days -= size;
        }
    }
}
fn tenth(n: f64) -> f64 {
    (n * 10.).round() / 10.
}
fn minutes(ms: u64) -> f64 {
    tenth(ms as f64 / MIN as f64)
}
#[derive(Default)]
struct Totals {
    covered: u64,
    on: u64,
    cool: u64,
    heat: u64,
    room: Vec<f64>,
    changes: [usize; 6],
    faults: usize,
    starts: usize,
    clears: usize,
}
impl Totals {
    fn report(&self) -> Value {
        let t = &self.room;
        let avg = (!t.is_empty()).then(|| tenth(t.iter().sum::<f64>() / t.len() as f64));
        json!({"observedPowerMinutes":minutes(self.covered),"estimatedOnMinutes":minutes(self.on),
            "coolingMinutes":minutes(self.cool),"heatingMinutes":minutes(self.heat),
            "roomSamples":t.len(),"roomMin":t.iter().copied().reduce(f64::min),"roomMax":t.iter().copied().reduce(f64::max),
            "roomSampleMean":avg,"powerChanges":self.changes[0],"modeChanges":self.changes[1],
            "setpointChanges":self.changes[2],"fanChanges":self.changes[3],"faultSamples":self.faults,
            "faultStarts":self.starts,"faultClears":self.clears})
    }
}
struct Segment {
    start: u64,
    end: u64,
    mode: u8,
}
impl Segment {
    fn report(&self, temps: &[(u64, f64)]) -> Value {
        let slice = &temps[temps.partition_point(|(t, _)| *t < self.start)
            ..temps.partition_point(|(t, _)| *t <= self.end)];
        let valid = slice.len() >= 2 && slice.windows(2).all(|w| w[1].0 - w[0].0 <= GAP);
        let mut result = json!({"start":self.start,"end":self.end,"mode":if self.mode==0{"cool"}else{"heat"},
            "estimatedMinutes":minutes(self.end-self.start),"roomSamples":slice.len(),"temperatureCoverageLimited":!valid,
            "dropC":null,"riseC":null});
        if valid {
            let (t0, a) = slice[0];
            let (t1, b) = slice[slice.len() - 1];
            result["fromC"] = json!(a);
            result["toC"] = json!(b);
            result["firstObservation"] = json!(t0);
            result["lastObservation"] = json!(t1);
            if self.mode == 0 {
                result["dropC"] = json!(tenth(a - b))
            } else {
                result["riseC"] = json!(tenth(b - a))
            }
            result["temperatureCoverageLimited"] =
                json!(t0 - self.start > GAP || self.end - t1 > GAP);
        }
        result
    }
}
fn split_days(
    days: &mut BTreeMap<u64, Totals>,
    start: u64,
    end: u64,
    mut add: impl FnMut(&mut Totals, u64),
) {
    let mut pos = start;
    while pos < end {
        let day = local_day(pos);
        let next = end.min(boundary(day + 1));
        add(days.entry(day).or_default(), next - pos);
        pos = next;
    }
}
fn number(index: usize, value: &Value) -> Option<f64> {
    if index == 0 {
        return Some(if value.as_bool()? { 1. } else { 0. });
    }
    let n = value.as_f64()?;
    match index {
        1 | 3 if (0.0..=3.0).contains(&n) && n.fract() == 0. => Some(n),
        2 if (16.0..=32.0).contains(&n) => Some(n),
        4 if (-50.0..=100.0).contains(&n) => Some(n),
        5 if (0.0..=255.0).contains(&n) && n.fract() == 0. => Some(n),
        _ => None,
    }
}
pub(super) fn stats(rows: &[ArchivedPoint]) -> Value {
    let mut streams: [BTreeMap<u64, f64>; 6] = Default::default();
    let mut bad = 0usize;
    let mut unit = None;
    for p in rows {
        let Some(i) = FIELDS.iter().position(|&n| Some(n) == p.name.as_deref()) else {
            continue;
        };
        let Some(value) = number(i, &p.value).filter(|_| p.read_at <= MAX_TS) else {
            bad += 1;
            continue;
        };
        if unit.replace(&p.did).is_some_and(|id| id != &p.did) {
            return json!({"error":"mixed_units","coverageLimited":true,"days":[],"segments":[]});
        }
        // For duplicate timestamps use the last archive entry at that instant.
        streams[i].insert(p.read_at, value);
    }
    let last = streams
        .iter()
        .filter_map(|s| s.last_key_value().map(|(at, _)| *at))
        .max();
    let first = streams
        .iter()
        .filter_map(|s| s.first_key_value().map(|(at, _)| *at))
        .min();
    let until = last.unwrap_or(0);
    let cutoff = boundary(local_day(until).saturating_sub(179));
    let start = first.unwrap_or(0).max(cutoff);
    let mut daily: BTreeMap<u64, Totals> = BTreeMap::new();
    let mut all = Totals::default();
    if last.is_some() {
        for d in local_day(start)..=local_day(until) {
            daily.entry(d).or_default();
        }
    }
    let mut power = vec![];
    let mut modes = vec![];
    let mut temps = vec![];
    let mut gaps = 0;
    for (i, samples) in streams.iter().enumerate() {
        let mut prev = None;
        for (&at, &v) in samples {
            if at >= start {
                let d = daily.entry(local_day(at)).or_default();
                if i == 4 {
                    d.room.push(v);
                    all.room.push(v);
                    temps.push((at, v))
                }
                if i == 5 && v != 0. {
                    d.faults += 1;
                    all.faults += 1
                }
            }
            if let Some((from, old)) = prev
                && at >= start
            {
                let a = start.max(from);
                if at - from <= GAP {
                    if v != old && from >= start {
                        let d = daily.entry(local_day(at)).or_default();
                        for dest in [&mut all, d] {
                            dest.changes[i] += 1;
                            if i == 5 && old == 0. {
                                dest.starts += 1
                            }
                            if i == 5 && v == 0. {
                                dest.clears += 1
                            }
                        }
                    }
                    if i == 0 {
                        all.covered += at - a;
                        if old == 1. {
                            all.on += at - a;
                            power.push((a, at));
                        }
                        split_days(&mut daily, a, at, |d, n| {
                            d.covered += n;
                            if old == 1. {
                                d.on += n
                            }
                        });
                    } else if i == 1 && old <= 1. {
                        modes.push((a, at, old as u8))
                    }
                } else if i == 0 {
                    gaps += 1
                }
            }
            prev = Some((at, v));
        }
    }
    let mut segments: Vec<Segment> = vec![];
    let mut j = 0;
    for (a, b) in power {
        while j < modes.len() && modes[j].1 <= a {
            j += 1
        }
        for &(s, e, mode) in modes[j..].iter().take_while(|(s, _, _)| *s < b) {
            let lo = s.max(a);
            let hi = e.min(b);
            if lo >= hi {
                continue;
            }
            if let Some(last) = segments
                .last_mut()
                .filter(|seg| seg.mode == mode && seg.end == lo)
            {
                last.end = hi
            } else {
                segments.push(Segment {
                    start: lo,
                    end: hi,
                    mode,
                })
            }
            if mode == 0 {
                all.cool += hi - lo
            } else {
                all.heat += hi - lo
            }
            split_days(&mut daily, lo, hi, |d, n| {
                if mode == 0 { d.cool += n } else { d.heat += n }
            })
        }
    }
    let days = daily
        .into_iter()
        .map(|(day, d)| {
            let mut value = d.report();
            value["date"] = json!(date(day));
            value["coverageLimited"] = json!(d.covered < DAY || d.room.len() < 2);
            value
        })
        .collect::<Vec<_>>();
    let detail = segments
        .iter()
        .rev()
        .take(100)
        .map(|s| s.report(&temps))
        .collect::<Vec<_>>();
    let clipped = first.is_some_and(|t| t < cutoff);
    json!({"timezone":"Asia/Shanghai","estimated":true,"energyMeasured":false,"maxGapMinutes":35,
        "coverageLimited":clipped||bad>0||all.covered==0||all.covered<until-start||temps.len()<2,
        "observationStart":first.map(|_|start),"observationEnd":last,"windowTruncated":clipped,
        "powerGaps":gaps,"ignoredSamples":bad,"overview":all.report(),"days":days,
        "segments":detail,"segmentCount":segments.len(),"segmentsTruncated":segments.len()>100})
}
#[cfg(test)]
mod tests {
    use super::*;
    use mijia_service::samples::FaultMapping;
    fn point(at: u64, key: &str, v: Value) -> ArchivedPoint {
        ArchivedPoint {
            did: "vrf:demo".into(),
            siid: 2,
            piid: 1,
            read_at: at,
            observed_at: None,
            event: false,
            name: Some(key.into()),
            unit: None,
            value: v,
            fault_mapping: FaultMapping::None,
        }
    }
    #[test]
    fn midnight_cooling_and_faults() {
        let mut rows = vec![];
        for (i, temperature) in [28, 26, 25].into_iter().enumerate() {
            let t = (950 + 10 * i as u64) * MIN;
            rows.extend([
                point(t, "power", json!(i < 2)),
                point(t, "mode", json!(0)),
                point(t, "roomTemperature", json!(temperature)),
                point(t, "fault", json!(u32::from(i == 1))),
            ]);
        }
        rows.reverse();
        let s = stats(&rows);
        assert_eq!(s["days"][0]["date"], "1970-01-01");
        assert_eq!(s["days"][1]["date"], "1970-01-02");
        for d in s["days"].as_array().unwrap() {
            assert_eq!(d["estimatedOnMinutes"], 10.0);
        }
        assert_eq!(s["segments"][0]["dropC"], 3.0);
        assert_eq!(s["overview"]["faultStarts"], 1);
        assert_eq!(s["overview"]["faultClears"], 1);
        assert_eq!(s["overview"]["coolingMinutes"], 20.0);
    }
    #[test]
    fn sparse_power_is_unknown_and_modes_never_extrapolate() {
        let mut rows = vec![];
        for (i, at) in [0, 35, 71, 101].into_iter().enumerate() {
            rows.extend([
                point(at * MIN, "power", json!(true)),
                point(at * MIN, "mode", json!(1)),
                point(at * MIN, "roomTemperature", json!(20 + i)),
            ]);
        }
        let s = stats(&rows);
        assert_eq!(s["overview"]["estimatedOnMinutes"], 65.0);
        assert_eq!(s["powerGaps"], 1);
        assert_eq!(s["coverageLimited"], true);
        assert_eq!(s["segmentCount"], 2);
        assert_eq!(s["segments"][0]["riseC"], 1.0);
        assert_eq!(stats(&[])["days"], json!([]));
        assert_eq!(stats(&rows[..3])["coverageLimited"], true);
    }
    #[test]
    fn calendar_and_time_bounds() {
        assert_eq!(date(19782), "2024-02-29");
        let rows = [
            point(0, "power", json!(true)),
            point(200 * DAY, "power", json!(false)),
        ];
        let s = stats(&rows);
        assert_eq!(s["days"].as_array().unwrap().len(), 180);
        assert_eq!(s["windowTruncated"], true);
        assert_eq!(s["overview"]["estimatedOnMinutes"], 0.0);
    }
}
