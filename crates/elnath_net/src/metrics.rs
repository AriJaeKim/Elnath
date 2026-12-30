//! Observe encrypted Lightyear payloads between netcode and link IO.
//! Counts include retransmissions and handshake traffic, exclude IP/UDP headers
//! and cannot distinguish a socket send failure after handoff.
use crate::ZoneServer;
use bevy_app::{App, PostUpdate, PreUpdate};
use bevy_ecs::prelude::*;
use bevy_time::{Real, Time};
use lightyear::prelude::ConnectionSystems;
use lightyear_link::{Link, LinkSystems};
use std::time::Duration;

const WINDOW: usize = elnath_core::TICKS_PER_SECOND as usize;

#[derive(Debug, Copy, Clone, Default)]
pub struct ServerMetrics {
    /// Tick of the last successful whole-atlas digest, including off-cadence refreshes.
    pub digest_tick: Option<u64>,
    pub connected_clients: usize,
    /// Seated links closed by a revocation since startup.
    pub revoked_connections: u64,
    /// Number of step + publish durations in the rolling one-second sample.
    pub samples: usize,
    pub p50_us: u64,
    pub p95_us: u64,
    pub max_us: u64,
    /// Last completed real-time interval of at least one second.
    pub sent_bytes_per_second: u64,
    pub received_bytes_per_second: u64,
    pub total_sent_bytes: u64,
    pub total_received_bytes: u64,
}

/// The largest transport payloads seen since the previous take, so a burst that
/// ends before the next log line is still reported.
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct TrafficPeaks {
    /// Most bytes in one app frame, not averaged.
    pub sent_bytes_per_frame: u64,
    pub received_bytes_per_frame: u64,
    /// Highest rate of any interval completed since the previous take.
    pub sent_bytes_per_second: u64,
    pub received_bytes_per_second: u64,
}

pub(crate) struct Meter {
    durations: [u64; WINDOW],
    next: usize,
    elapsed: Duration,
    baseline: [u64; 2],
    /// Sent and received totals at the end of the previous frame.
    frame: [u64; 2],
    peaks: TrafficPeaks,
    metrics: ServerMetrics,
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            durations: [0; WINDOW],
            next: 0,
            elapsed: Duration::ZERO,
            baseline: [0; 2],
            frame: [0; 2],
            peaks: TrafficPeaks::default(),
            metrics: ServerMetrics::default(),
        }
    }
}

impl Meter {
    pub fn record(&mut self, duration: Duration) {
        self.durations[self.next] = duration.as_micros() as u64;
        self.next = (self.next + 1) % WINDOW;
        self.metrics.samples = WINDOW.min(self.metrics.samples + 1);
    }

    pub fn snapshot(&self, connected_clients: usize) -> ServerMetrics {
        let mut m = self.metrics;
        m.connected_clients = connected_clients;
        if m.samples > 0 {
            let mut sorted = self.durations;
            sorted[..m.samples].sort_unstable();
            m.p50_us = sorted[m.samples.div_ceil(2) - 1];
            m.p95_us = sorted[(95 * m.samples).div_ceil(100) - 1];
            m.max_us = sorted[m.samples - 1];
        }
        m
    }

    /// Returns the peaks and starts over. The interval still open counts
    /// toward the next take.
    pub fn take_peaks(&mut self) -> TrafficPeaks {
        std::mem::take(&mut self.peaks)
    }

    fn finish_frame(&mut self, delta: Duration) {
        let total = [
            self.metrics.total_sent_bytes,
            self.metrics.total_received_bytes,
        ];
        let p = &mut self.peaks;
        p.sent_bytes_per_frame = p.sent_bytes_per_frame.max(total[0] - self.frame[0]);
        p.received_bytes_per_frame = p.received_bytes_per_frame.max(total[1] - self.frame[1]);
        self.frame = total;
        self.elapsed += delta;
        if self.elapsed >= Duration::from_secs(1) {
            let m = &mut self.metrics;
            let rate =
                |bytes: u64| (u128::from(bytes) * 1_000_000_000 / self.elapsed.as_nanos()) as u64;
            m.sent_bytes_per_second = rate(m.total_sent_bytes - self.baseline[0]);
            m.received_bytes_per_second = rate(m.total_received_bytes - self.baseline[1]);
            p.sent_bytes_per_second = p.sent_bytes_per_second.max(m.sent_bytes_per_second);
            p.received_bytes_per_second =
                p.received_bytes_per_second.max(m.received_bytes_per_second);
            self.baseline = total;
            self.elapsed = Duration::ZERO;
        }
    }
}

fn inbound(mut zone: ResMut<ZoneServer>, links: Query<&Link>) {
    for link in &links {
        zone.meter.metrics.total_received_bytes +=
            link.recv.iter().map(|p| p.len() as u64).sum::<u64>();
    }
}

fn outbound(mut zone: ResMut<ZoneServer>, links: Query<&Link>, time: Res<Time<Real>>) {
    for link in &links {
        zone.meter.metrics.total_sent_bytes +=
            link.send.iter().map(|p| p.len() as u64).sum::<u64>();
    }
    zone.meter.finish_frame(time.delta());
}

pub(crate) fn register(app: &mut App) {
    app.add_systems(
        PreUpdate,
        inbound
            .after(LinkSystems::Receive)
            .before(ConnectionSystems::Receive),
    )
    .add_systems(
        PostUpdate,
        outbound
            .after(ConnectionSystems::Send)
            .before(LinkSystems::Send),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_evicts_old_ticks_and_rates_use_elapsed_time() {
        let mut meter = Meter::default();
        assert_eq!(meter.snapshot(0).samples, 0);
        meter.record(Duration::from_micros(999));
        assert_eq!(meter.snapshot(1).p95_us, 999);
        for us in (1..=60).rev() {
            meter.record(Duration::from_micros(us));
        }
        meter.metrics.total_sent_bytes = 1500;
        meter.metrics.total_received_bytes = 300;
        meter.finish_frame(Duration::from_millis(900));
        assert_eq!(meter.snapshot(1).sent_bytes_per_second, 0);
        meter.finish_frame(Duration::from_millis(600));
        let m = meter.snapshot(2);
        assert_eq!(
            (m.connected_clients, m.samples, m.p50_us, m.p95_us, m.max_us),
            (2, 60, 30, 57, 60)
        );
        assert_eq!(
            (m.sent_bytes_per_second, m.received_bytes_per_second),
            (1000, 200)
        );
        meter.finish_frame(Duration::from_secs(1));
        assert_eq!(meter.snapshot(0).received_bytes_per_second, 0);
    }

    #[test]
    fn peaks_keep_a_burst_that_the_last_interval_averages_away() {
        fn frame(meter: &mut Meter, sent: u64, received: u64, millis: u64) {
            meter.metrics.total_sent_bytes += sent;
            meter.metrics.total_received_bytes += received;
            meter.finish_frame(Duration::from_millis(millis));
        }
        let mut meter = Meter::default();
        assert_eq!(meter.take_peaks(), TrafficPeaks::default());
        frame(&mut meter, 100, 10, 500);
        frame(&mut meter, 9000, 700, 500);
        frame(&mut meter, 40, 4, 1000);
        assert_eq!(meter.snapshot(0).sent_bytes_per_second, 40);
        assert_eq!(
            meter.take_peaks(),
            TrafficPeaks {
                sent_bytes_per_frame: 9000,
                received_bytes_per_frame: 700,
                sent_bytes_per_second: 9100,
                received_bytes_per_second: 710,
            }
        );
        // A take resets the peaks and leaves the open interval counting.
        assert_eq!(meter.take_peaks(), TrafficPeaks::default());
        frame(&mut meter, 300, 30, 400);
        assert_eq!(
            meter.take_peaks(),
            TrafficPeaks {
                sent_bytes_per_frame: 300,
                received_bytes_per_frame: 30,
                ..TrafficPeaks::default()
            }
        );
        frame(&mut meter, 0, 0, 600);
        let peaks = meter.take_peaks();
        assert_eq!(
            (peaks.sent_bytes_per_second, peaks.received_bytes_per_second),
            (300, 30)
        );
        assert_eq!(peaks.sent_bytes_per_frame, 0);
    }
}
