use crate::model::{Collector, Experiment, Metrics, Policy, Scenario, VERIFIED, median};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Pair {
    pub gain_pct: f64,
    pub noise_pct: Option<f64>,
    low_pct: Option<f64>,
    worst_ms: Option<f64>,
    pub verdict: Verdict,
}

#[derive(Serialize, Deserialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Faster,
    Slower,
    Equivalent,
    Inconclusive,
    Mixed,
}

#[derive(Serialize)]
pub struct Assessment {
    machines: usize,
    gain_pct: f64,
    noise_pct: Option<f64>,
    interval_pct: Option<[f64; 2]>,
    verdict: Verdict,
    pub stop: bool,
}

fn change(a: f64, b: f64) -> Option<f64> {
    let value = (b / a - 1.) * 100.;
    (a > 0. && b > 0. && value.is_finite()).then_some(value)
}

impl Verdict {
    fn conflicts(self, pair: &Pair) -> bool {
        let (Some(low), Some(worst)) = (pair.low_pct, pair.worst_ms) else {
            return self != Self::Inconclusive;
        };
        match self {
            Self::Faster => low < -3. || worst > 50.,
            Self::Slower => low > 3. || worst < -50.,
            Self::Equivalent => low.abs() > 3. || worst.abs() > 50.,
            _ => false,
        }
    }
}

impl Pair {
    pub fn measure(metrics: &[Metrics]) -> Option<Self> {
        let [a, b] = metrics else { return None };
        let gain_pct = change(a.fps?, b.fps?)?;
        let spread = |m: &Metrics| {
            let fps = m.fps?;
            (m.fps_values.len() >= 2).then(|| 100. * m.fps_mad.unwrap_or_default() / fps)
        };
        let noise_pct = spread(a).zip(spread(b)).map(|(a, b)| a + b);
        let low_pct = a.low1.zip(b.low1).and_then(|(a, b)| change(a, b));
        let worst_ms = a.max_ms.zip(b.max_ms).map(|(a, b)| b - a);
        let verdict = match noise_pct {
            Some(noise) if gain_pct.abs() > noise.max(1.) => {
                if gain_pct > 0. {
                    Verdict::Faster
                } else {
                    Verdict::Slower
                }
            }
            _ => Verdict::Inconclusive,
        };
        let mut pair = Self {
            gain_pct,
            noise_pct,
            low_pct,
            worst_ms,
            verdict,
        };
        if verdict.conflicts(&pair) {
            pair.verdict = Verdict::Mixed;
        }
        Some(pair)
    }
}

fn interval(sorted: &[f64]) -> Option<[f64; 2]> {
    let n = sorted.len();
    if n < 8 || n > 500 {
        return None;
    }
    let look = (n - 7) as f64;
    let tail = 0.025 / (look * (look + 1.));
    let mut probability = 0.5_f64.powi(n as i32);
    let mut cumulative = 0.;
    let mut bounds = None;
    for i in 0..n / 2 {
        cumulative += probability;
        if cumulative > tail {
            break;
        }
        bounds = Some([sorted[i], sorted[n - 1 - i]]);
        probability *= (n - i) as f64 / (i + 1) as f64;
    }
    bounds
}

impl Experiment {
    fn fps_only(&self) -> bool {
        let [a, b] = self.plan.variants.as_slice() else {
            return false;
        };
        let s = &self.settings;
        self.min_protocol >= VERIFIED
            && a.build.content != b.build.content
            && a.config == b.config
            && self.target.distribution.is_empty()
            && self.target.machines.is_empty()
            && self.sample.max_per_gpu.is_none()
            && matches!(
                s.scenario,
                Scenario::Downtown | Scenario::Spin | Scenario::Streaming
            )
            && s.cache == Policy::Warm
            && s.radv.is_none()
            && s.metrics.is_empty()
            && s.collect.contains(&Collector::Frames)
            && s.collect
                .iter()
                .all(|c| matches!(c, Collector::Frames | Collector::Memory))
    }

    pub fn assess(&self, pairs: &[Pair]) -> Option<Assessment> {
        let mut gains: Vec<_> = pairs.iter().map(|p| p.gain_pct).collect();
        gains.sort_by(f64::total_cmp);
        let machines = gains.len();
        let gain_pct = median(gains.iter().copied())?;
        let noise_pct = median(pairs.iter().filter_map(|p| p.noise_pct));
        let floor = noise_pct.unwrap_or_default().max(1.);
        let interval_pct = interval(&gains);
        let mut verdict = match interval_pct {
            Some([lo, _]) if lo > floor => Verdict::Faster,
            Some([_, hi]) if hi < -floor => Verdict::Slower,
            Some([lo, hi]) if lo >= -1. && hi <= 1. && floor <= 1. => Verdict::Equivalent,
            _ => Verdict::Inconclusive,
        };
        if pairs.iter().any(|p| verdict.conflicts(p)) {
            verdict = Verdict::Mixed;
        }
        let stop = machines < self.sample.machines as usize
            && self.fps_only()
            && matches!(
                verdict,
                Verdict::Faster | Verdict::Slower | Verdict::Equivalent
            );
        Some(Assessment {
            machines,
            gain_pct,
            noise_pct,
            interval_pct,
            verdict,
            stop,
        })
    }
}
