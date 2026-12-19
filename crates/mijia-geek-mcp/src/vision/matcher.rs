//! Register small stationary landmarks, never a full reference photograph.
//! Match a wider search for the secondary patch, then require independent
//! agreement near the predicted primary patch. Ambiguity always abstains.
use serde::Deserialize;
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;
const W: usize = 1480;
const H: usize = 833;
const BAD: &str = "invalid alignment reference";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Example {
    home: bool,
    anchor: [usize; 2],
    check: [usize; 2],
    mark: Vec<u8>,
    seal: Vec<u8>,
}
struct Pair {
    home: bool,
    anchor: [usize; 2],
    check: [usize; 2],
    mark: Patch,
    seal: Patch,
}
pub struct Matcher {
    origin: [usize; 2],
    samples: Vec<Pair>,
}
struct Patch {
    offsets: Vec<usize>,
    coefficients: Vec<f32>,
}
fn features(raw: &[u8], w: usize, h: usize) -> Vec<f32> {
    // Difference of two local means removes slow exposure changes.
    let stride = w + 1;
    let mut sum = vec![0u32; stride * (h + 1)];
    for y in 0..h {
        let mut row = 0;
        for x in 0..w {
            row += u32::from(raw[y * w + x]);
            sum[(y + 1) * stride + x + 1] = sum[y * stride + x + 1] + row;
        }
    }
    let mut v = vec![0.; w * h];
    for y in 5..h - 5 {
        for x in 5..w - 5 {
            let avg = |r: usize| {
                let x0 = x - r;
                let x1 = x + r + 1;
                let y0 = (y - r) * stride;
                let y1 = (y + r + 1) * stride;
                (sum[y1 + x1] + sum[y0 + x0] - sum[y1 + x0] - sum[y0 + x1]) as f32
                    / ((2 * r + 1) * (2 * r + 1)) as f32
            };
            v[y * w + x] = avg(1) - avg(5);
        }
    }
    v
}
impl Patch {
    fn new(raw: &[u8], h: usize) -> Result<Self, &'static str> {
        const WIDTH: usize = 42;
        if raw.len() != h * WIDTH {
            return Err(BAD);
        }
        let im = features(raw, WIDTH, h);
        let mut offsets = Vec::new();
        let mut coefficients = Vec::new();
        for y in (5..h - 5).step_by(2) {
            for x in (5..WIDTH - 5).step_by(2) {
                offsets.push(y * W + x);
                coefficients.push(im[y * WIDTH + x])
            }
        }
        let mean = coefficients.iter().sum::<f32>() / coefficients.len() as f32;
        let norm = coefficients
            .iter()
            .map(|v| (v - mean).powi(2))
            .sum::<f32>()
            .sqrt();
        if norm < coefficients.len() as f32 * 0.06 {
            return Err(BAD);
        }
        for v in &mut coefficients {
            *v = (*v - mean) / norm
        }
        Ok(Self {
            offsets,
            coefficients,
        })
    }
    fn score(&self, im: &[f32], base: usize) -> f32 {
        let mut dot = 0.;
        let mut mean = 0.;
        let mut sq = 0.;
        for (&off, &coeff) in self.offsets.iter().zip(&self.coefficients) {
            let p = im[base + off];
            mean += p;
            sq += p * p;
            dot += p * coeff;
        }
        let count = self.offsets.len() as f32;
        let energy = sq - mean * mean / count;
        if energy < 1.5 * count {
            return 0.;
        }
        dot / energy.sqrt()
    }
    fn find(
        &self,
        im: &[f32],
        point: [usize; 2],
        span: [usize; 2],
        half: usize,
    ) -> Option<([usize; 2], f32)> {
        let [x, y] = point;
        let left = x.saturating_sub(span[0]).max(21);
        let right = (x + span[0]).min(W - 21);
        let top = y.saturating_sub(span[1]).max(half);
        let bottom = (y + span[1]).min(H - half);
        let mut best = 0.;
        let mut at = [0, 0];
        for step in [2, 1] {
            let (x1, x2, y1, y2) = if step == 2 {
                (left, right, top, bottom)
            } else {
                if best < 0.36 {
                    return None;
                }
                (
                    left.max(at[0] - 2),
                    right.min(at[0] + 2),
                    top.max(at[1] - 2),
                    bottom.min(at[1] + 2),
                )
            };
            for iy in (y1..=y2).step_by(step) {
                for ix in (x1..=x2).step_by(step) {
                    let s = self.score(im, (iy - half) * W + ix - 21);
                    if s > best {
                        best = s;
                        at = [ix, iy];
                    }
                }
            }
        }
        (best >= 0.56).then_some((at, best))
    }
}
impl Matcher {
    /// Work on a fixed half-resolution grid. Report full 2960x1666 units.
    pub fn new(origin: [usize; 2], examples: Vec<Example>) -> Result<Self, &'static str> {
        let valid = |p: [usize; 2]| (21..=W - 21).contains(&p[0]) && (29..=H - 29).contains(&p[1]);
        if !valid(origin)
            || !(2..=12).contains(&examples.len())
            || !examples.iter().any(|e| e.home && e.anchor == origin)
            || !examples.iter().any(|e| !e.home)
        {
            return Err(BAD);
        }
        let mut samples = Vec::new();
        for e in examples {
            if !valid(e.anchor)
                || !valid(e.check)
                || (e.anchor[0].abs_diff(e.check[0]) < 50 && e.anchor[1].abs_diff(e.check[1]) < 60)
            {
                return Err(BAD);
            }
            samples.push(Pair {
                home: e.home,
                anchor: e.anchor,
                check: e.check,
                mark: Patch::new(&e.mark, 50)?,
                seal: Patch::new(&e.seal, 58)?,
            });
        }
        Ok(Self { origin, samples })
    }
    pub fn jpeg(&self, bytes: &[u8]) -> Option<(i32, i32)> {
        let options = DecoderOptions::default()
            .set_max_width(4096)
            .set_max_height(2304)
            .jpeg_set_out_colorspace(ColorSpace::Luma);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
        decoder.decode_headers().ok()?;
        let (w, h) = decoder.dimensions()?;
        if w < 1280 || h < 720 || (9 * w).abs_diff(16 * h) > h / 5 {
            return None;
        }
        let raw = decoder.decode().ok()?;
        if raw.len() != w * h {
            return None;
        }
        // Bilinear, pixel-centre aligned. No frame leaves the process.
        let axis = |n, m| {
            (0..n)
                .map(|i| {
                    let z =
                        ((i as f32 + 0.5) * m as f32 / n as f32 - 0.5).clamp(0., (m - 1) as f32);
                    (z as usize, (z as usize + 1).min(m - 1), z.fract())
                })
                .collect::<Vec<_>>()
        };
        let xs = axis(W, w);
        let mut gray = Vec::with_capacity(W * H);
        for (y0, y1, a) in axis(H, h) {
            for &(x0, x1, b) in &xs {
                let line =
                    |y: usize| (1. - b) * raw[y * w + x0] as f32 + b * raw[y * w + x1] as f32;
                gray.push(((1. - a) * line(y0) + a * line(y1)).round() as u8)
            }
        }
        self.measure(&gray)
    }
    fn measure(&self, gray: &[u8]) -> Option<(i32, i32)> {
        if gray.len() != W * H {
            return None;
        }
        let im = features(gray, W, H);
        let mut best = 0.;
        let mut found: Option<[usize; 2]> = None;
        for pair in &self.samples {
            let Some(([u, v], a)) = pair.seal.find(&im, pair.check, [71, 124], 29) else {
                continue;
            };
            let px = (u + pair.anchor[0]).saturating_sub(pair.check[0]);
            let py = (v + pair.anchor[1]).saturating_sub(pair.check[1]);
            let Some(([x, y], b)) = pair.mark.find(&im, [px, py], [15, 16], 25) else {
                continue;
            };
            if x.abs_diff(px) > 12 || y.abs_diff(py) > 14 {
                continue;
            }
            if !pair.home || found.is_some_and(|p| p[0].abs_diff(x) > 8 || p[1].abs_diff(y) > 8) {
                return None;
            }
            if a.min(b) > best {
                best = a.min(b);
                found = Some([x, y]);
            }
        }
        let [x, y] = found?;
        Some((
            (x as i32 - self.origin[0] as i32) * 2,
            (y as i32 - self.origin[1] as i32) * 2,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(h: usize, seed: usize) -> Vec<u8> {
        (0..42 * h)
            .map(|i| ((i.wrapping_mul(47 + seed) ^ ((i / 42) * 75 + seed * 311)) % 223 + 16) as u8)
            .collect()
    }
    fn example(home: bool) -> Example {
        let n = if home { 1 } else { 2 };
        Example {
            home,
            anchor: [700, 410],
            check: [830, 545],
            mark: patch(50, n),
            seal: patch(58, n + 8),
        }
    }
    fn stamp(frame: &mut [u8], p: &[u8], x: usize, y: usize) {
        for (i, row) in p.as_chunks::<42>().0.iter().enumerate() {
            let idx = (y + i - p.len() / 84) * W + x - 21;
            frame[idx..idx + 42].copy_from_slice(row);
        }
    }
    #[test]
    fn two_separate_landmarks_recover_translation_and_reject_occlusion() {
        let m = Matcher::new([700, 410], vec![example(true), example(false)]).unwrap();
        let mut frame = vec![100; W * H];
        let a = example(true);
        stamp(&mut frame, &a.mark, 708, 360);
        assert!(m.measure(&frame).is_none());
        stamp(&mut frame, &a.seal, 838, 495);
        assert_eq!(m.measure(&frame), Some((16, -100)));
        let b = example(false);
        frame.fill(100);
        stamp(&mut frame, &b.mark, 708, 360);
        stamp(&mut frame, &b.seal, 838, 495);
        assert!(m.measure(&frame).is_none());
        assert!(m.jpeg(&[255, 216, 255, 217]).is_none());
    }
    #[test]
    fn refuse_invalid_or_ambiguous_references() {
        assert!(Matcher::new([0, 0], vec![example(true), example(false)]).is_err());
        assert!(Matcher::new([700, 410], vec![example(true), example(true)]).is_err());
        let mut a = example(true);
        a.mark.fill(43);
        assert!(Matcher::new([700, 410], vec![a, example(false)]).is_err());
    }
}
