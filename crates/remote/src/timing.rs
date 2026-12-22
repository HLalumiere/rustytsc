//! Timing a stage of the session's work, for its debug statistics.

/// Time spent in one stage (of drawing, of sending input): sums since the last `take`.
#[derive(Default)]
pub struct Timing {
    n: std::sync::atomic::AtomicU64,
    ns: std::sync::atomic::AtomicU64,
    max_ns: std::sync::atomic::AtomicU64,
}

impl Timing {
    pub fn add(&self, d: std::time::Duration) {
        let ns = u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        self.n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.ns.fetch_add(ns, std::sync::atomic::Ordering::Relaxed);
        self.max_ns.fetch_max(ns, std::sync::atomic::Ordering::Relaxed);
    }

    /// "average/most ms ×count" since the last call, and start again.
    pub fn take(&self) -> String {
        let n = self.n.swap(0, std::sync::atomic::Ordering::Relaxed);
        let ns = self.ns.swap(0, std::sync::atomic::Ordering::Relaxed);
        let max = self.max_ns.swap(0, std::sync::atomic::Ordering::Relaxed);
        if n == 0 {
            return "-".into();
        }
        format!("{:.2}/{:.2} ms ×{n}", ns as f64 / n as f64 / 1e6, max as f64 / 1e6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn take_gives_the_average_and_the_most_then_starts_again() {
        let t = Timing::default();
        assert_eq!(t.take(), "-");
        t.add(Duration::from_millis(1));
        t.add(Duration::from_millis(3));
        assert_eq!(t.take(), "2.00/3.00 ms ×2");
        assert_eq!(t.take(), "-");
    }
}
