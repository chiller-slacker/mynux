//! Descriptive statistics for benchmark samples.
//!
//! Percentile method (kept identical across every metric and documented in
//! `benchmarks/README.md`):
//!
//! 1. Samples are sorted ascending.
//! 2. Median: middle value for an odd sample count; average of the two middle
//!    values for an even count.
//! 3. p95 / p99 use the **nearest-rank** method:
//!    `rank = ceil(p / 100 * n)`, index = `rank - 1` (clamped to `n - 1`).
//!    With small sample counts p95/p99 therefore coincide with the maximum,
//!    which is expected and must not be "rounded" into a fake smoother tail.

/// Summary statistics for one recorded metric.
#[derive(Clone, Debug)]
pub struct Stats {
    /// Number of recorded samples.
    pub n: usize,
    /// Median sample.
    pub median: f64,
    /// 95th percentile (nearest-rank).
    pub p95: f64,
    /// 99th percentile (nearest-rank).
    pub p99: f64,
    /// Minimum recorded sample.
    pub min: f64,
    /// Maximum recorded sample.
    pub max: f64,
}

/// Nearest-rank percentile of an already-sorted ascending slice.
/// `p` is in `0..=100`.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let n = sorted.len();
    let rank = (p / 100.0 * n as f64).ceil() as usize;
    let idx = rank.clamp(1, n) - 1;
    sorted[idx]
}

/// Median: middle value for odd n; average of the two middles for even n.
fn median_of(sorted: &[f64]) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

/// Compute [`Stats`] from raw samples (clones and sorts internally).
pub fn summarize(samples: &[f64]) -> Stats {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len();
    Stats {
        n,
        median: median_of(&sorted),
        p95: percentile(&sorted, 95.0),
        p99: percentile(&sorted, 99.0),
        min: sorted.first().copied().unwrap_or(f64::NAN),
        max: sorted.last().copied().unwrap_or(f64::NAN),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_odd() {
        let mut v = vec![1.0, 3.0, 2.0];
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(median_of(&v), 2.0);
    }

    #[test]
    fn median_even() {
        let mut v = vec![1.0, 4.0, 2.0, 3.0];
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(median_of(&v), 2.5);
    }

    #[test]
    fn nearest_rank_clamps() {
        let v = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        assert_eq!(percentile(&v, 95.0), 5.0);
        assert_eq!(percentile(&v, 99.0), 5.0);
        assert_eq!(percentile(&v, 50.0), 3.0);
    }
}
