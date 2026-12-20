//! Nearest-rank latency summaries, with sub-microsecond precision for cache hits.
use std::hint::black_box;
use std::time::{Duration, Instant};

pub struct Latency {
    pub p50_us: f64,
    pub p95_us: f64,
    pub max_us: f64,
}

#[derive(Default)]
pub struct Samples(Vec<Duration>);
impl Samples {
    pub fn measure<T>(&mut self, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = black_box(f());
        self.0.push(start.elapsed());
        result
    }
    pub fn latency(&mut self) -> Latency {
        assert!(!self.0.is_empty());
        self.0.sort_unstable();
        let us = |pct: usize| self.0[(pct * self.0.len()).div_ceil(100) - 1].as_secs_f64() * 1e6;
        Latency {
            p50_us: us(50),
            p95_us: us(95),
            max_us: us(100),
        }
    }

    pub fn report(&mut self, count: usize, op: &str, bytes: usize) -> f64 {
        let latency = self.latency();
        println!(
            "{count:2} {op:8} {bytes:7} {:9.3} {:9.3} {:9.3}",
            latency.p50_us, latency.p95_us, latency.max_us
        );
        latency.p50_us
    }
}
