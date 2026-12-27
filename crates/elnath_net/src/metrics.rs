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

pub(crate) struct Meter {
    durations: [u64; WINDOW],
    next: usize,
    elapsed: Duration,
    baseline: [u64; 2],
    metrics: ServerMetrics,
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            durations: [0; WINDOW],
            next: 0,
            elapsed: Duration::ZERO,
            baseline: [0; 2],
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

    fn finish_frame(&mut self, delta: Duration) {
        self.elapsed += delta;
        if self.elapsed >= Duration::from_secs(1) {
            let m = &mut self.metrics;
            let rate =
                |bytes: u64| (u128::from(bytes) * 1_000_000_000 / self.elapsed.as_nanos()) as u64;
            m.sent_bytes_per_second = rate(m.total_sent_bytes - self.baseline[0]);
            m.received_bytes_per_second = rate(m.total_received_bytes - self.baseline[1]);
            self.baseline = [m.total_sent_bytes, m.total_received_bytes];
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
}
