use crate::Filter;
use std::f64::consts::PI;

/// Weights this small cannot change an 8-bit result.
const NEGLIGIBLE: f64 = 1e-6;

struct Span {
    start: usize,
    offset: usize,
    len: usize,
}

/// Precomputed source range and normalised weights for every output position along one axis.
pub(crate) struct Axis {
    spans: Vec<Span>,
    weights: Vec<f32>,
}

impl Axis {
    /// `from` and `to` must be non-zero.
    pub(crate) fn new(from: u32, to: u32, filter: Filter) -> Self {
        let scale = f64::from(from) / f64::from(to);
        let stretch = scale.max(1.0);
        let last = from as usize - 1;
        let mut spans = Vec::with_capacity(to as usize);
        let mut weights = Vec::new();
        let mut taps: Vec<f64> = Vec::new();

        for i in 0..to {
            let center = (f64::from(i) + 0.5) * scale;
            let reach = match filter {
                Filter::Nearest | Filter::Box => scale * 0.5,
                Filter::Bilinear => stretch,
                Filter::Lanczos3 => 3.0 * stretch,
            };
            let (lo, hi) = (center - reach, center + reach);
            let mut start = (lo.floor().max(0.0) as usize).min(last);
            let end = (hi.ceil() as usize).clamp(start + 1, from as usize);

            taps.clear();
            taps.extend((start..end).map(|j| {
                let j = j as f64;
                let x = (j + 0.5 - center) / stretch;
                match filter {
                    Filter::Nearest | Filter::Box => (hi.min(j + 1.0) - lo.max(j)).max(0.0),
                    Filter::Bilinear => (1.0 - x.abs()).max(0.0),
                    Filter::Lanczos3 => lanczos3(x),
                }
            }));

            let limit = NEGLIGIBLE * taps.iter().sum::<f64>().abs();
            let keep = |w: &f64| w.abs() > limit;
            let kept = match (taps.iter().position(keep), taps.iter().rposition(keep)) {
                (Some(a), Some(b)) => {
                    start += a;
                    &taps[a..=b]
                }
                _ => {
                    start = (center as usize).min(last);
                    &[1.0][..]
                }
            };
            let total: f64 = kept.iter().sum();
            spans.push(Span { start, offset: weights.len(), len: kept.len() });
            weights.extend(kept.iter().map(|w| (w / total) as f32));
        }
        Self { spans, weights }
    }

    /// First source index and weights for output position `i`.
    #[inline]
    pub(crate) fn taps(&self, i: usize) -> (usize, &[f32]) {
        let s = &self.spans[i];
        (s.start, &self.weights[s.offset..s.offset + s.len])
    }

    pub(crate) fn max_taps(&self) -> usize {
        self.spans.iter().map(|s| s.len).max().unwrap_or(1)
    }
}

fn lanczos3(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        1.0
    } else if x.abs() >= 3.0 {
        0.0
    } else {
        let p = PI * x;
        3.0 * p.sin() * (p / 3.0).sin() / (p * p)
    }
}
