use super::*;

const ME: Who = Who::Actor(0);
const OTHER: Who = Who::Resident(3);

fn point(x: i32) -> PositionMm {
    PositionMm([x, 0, 0])
}

// Independent single-body oracle for the pre-PCHIP clock and linear sampler.
#[derive(Default)]
struct Linear {
    cursor: f64,
    latest: Option<u64>,
    refill: f64,
    knots: VecDeque<Knot>,
}

impl Linear {
    fn frame(&mut self, elapsed: Duration, tick: u64, at: PositionMm) -> PositionMm {
        let initial = self.latest.is_none();
        if self.latest.is_none_or(|last| tick > last) {
            self.latest = Some(tick);
            if self.knots.len() == 16 {
                self.knots.pop_front();
            }
            self.knots.push_back(Knot { tick, at });
        }
        if initial {
            self.cursor = tick as f64 - 3.;
        } else {
            let latest = self.latest.unwrap() as f64;
            let elapsed = elapsed.as_secs_f64() / TICK.as_secs_f64();
            let wait = elapsed.min(self.refill);
            self.refill -= wait;
            self.cursor = (self.cursor + (elapsed - wait)).clamp(latest - 4., latest);
            if self.cursor >= latest {
                self.refill = 3.;
            }
        }
        while self.knots.len() > 1 && self.knots[1].tick as f64 <= self.cursor {
            self.knots.pop_front();
        }
        let a = self.knots[0];
        let Some(b) = self.knots.get(1) else {
            return a.at;
        };
        let t = (self.cursor - a.tick as f64) / (b.tick - a.tick) as f64;
        lerp(a.at, b.at, t.clamp(0., 1.) as f32)
    }

    fn compare(
        &mut self,
        remote: &mut RemotePoses,
        elapsed: Duration,
        tick: u64,
        x: i32,
    ) -> [i32; 2] {
        let expected = self.frame(elapsed, tick, point(x));
        remote.frame(elapsed, tick, ME, &[(OTHER, point(x))].into());
        assert_eq!(remote.cursor.to_bits(), self.cursor.to_bits());
        assert_eq!(remote.latest, self.latest);
        assert_eq!(remote.refill_ticks.to_bits(), self.refill.to_bits());
        let actual = remote.sample(OTHER).unwrap();
        if self.knots.len() == 1 || self.cursor <= self.knots[0].tick as f64 {
            assert_eq!(actual, expected);
        }
        [expected.0[0], actual.0[0]]
    }
}

#[test]
fn clock_matches_linear_through_stalls_stale_ticks_and_refills() {
    let mut remote = RemotePoses::default();
    let mut baseline = Linear::default();
    for (tick, elapsed) in [
        (0, TICK),
        (1, TICK * 10),
        (1, TICK / 3),
        (0, TICK / 7),
        (3, TICK),
        (4, TICK * 2),
        (19, Duration::ZERO),
        (20, Duration::from_millis(7)),
        (20, Duration::from_secs(1)),
        (21, TICK / 2),
    ] {
        baseline.compare(&mut remote, elapsed, tick, tick as i32 * 71);
    }
}

#[test]
fn jitter_and_loss_reduce_p95_visual_velocity_jumps_by_at_least_thirty_percent() {
    // Repeated acceleration and braking. Each surviving packet arrives zero
    // to three render frames late. Include holds and linear fallbacks in p95.
    const STEPS_MM: [i32; 10] = [24, 40, 56, 72, 88, 104, 88, 72, 56, 40];
    for loss in [5, 10] {
        let mut seed = 0x54abc1_u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed
        };
        let mut remote = RemotePoses::default();
        let mut baseline = Linear::default();
        let mut jumps = [Vec::new(), Vec::new()];
        let mut last = [0; 2];
        let mut velocity = [0; 2];
        let (mut x, mut tick, mut received, mut dropped) = (0, 0, 0, 0);
        for sent in 0..4096 {
            x += STEPS_MM[sent % STEPS_MM.len()];
            let lost = random() % 100 < loss && sent != 0;
            let delay = random() >> 30;
            dropped += usize::from(lost);
            for frame in 0..4 {
                if sent == 0 || (!lost && frame == delay) {
                    tick = sent as u64;
                    received = x;
                }
                // Use all nanoseconds of the tick across its four subframes.
                let dt = TICK * (frame + 1) / 4 - TICK * frame / 4;
                let positions = baseline.compare(&mut remote, dt, tick, received);
                for i in 0..2 {
                    let speed = (positions[i] - last[i]) * 4;
                    if sent != 0 || frame >= 2 {
                        jumps[i].push((speed - velocity[i]).abs());
                    }
                    last[i] = positions[i];
                    velocity[i] = speed;
                }
            }
        }
        let [linear, cubic] = jumps.map(|mut values| {
            values.sort_unstable();
            values[(95 * values.len()).div_ceil(100) - 1]
        });
        eprintln!("loss {loss}% ({dropped}/4096), p95 jumps {linear} -> {cubic} mm/tick");
        assert!(linear > 0 && cubic * 10 <= linear * 7);
    }
}

fn stencil(ticks: [u64; 4], positions: [PositionMm; 4]) -> Track {
    let mut track = Track::default();
    for (tick, at) in ticks.into_iter().zip(positions) {
        track.push(Knot { tick, at });
    }
    track.seek(ticks[1] as f64 + 0.25);
    track
}

#[test]
fn nonuniform_knots_share_the_same_velocity_across_a_ring_wrap() {
    let mut track = Track::default();
    // Fill through the last slot, then straddle the wrap with P, A, B, N.
    for tick in 0..14 {
        track.push(Knot { tick, at: point(0) });
        track.seek(tick as f64);
    }
    for (tick, x) in [(15, 20), (18, 80), (19, 105), (21, 145)] {
        track.push(Knot { tick, at: point(x) });
    }
    track.seek(16.);
    let Some(Segment::Cubic { left, right }) = track.segment else {
        panic!()
    };
    // At tick 15 the secants are 10 and 20 mm/tick with weights 8 and 7.
    assert!((left[0] / 3. - 15. / (8. / 10. + 7. / 20.)).abs() < 1e-12);
    assert_ne!(track.sample(16.), point(40));
    track.seek(18.);
    assert_eq!(track.sample(18.), point(80));
    track.seek(18.5);
    let Some(Segment::Cubic { left, .. }) = track.segment else {
        panic!()
    };
    assert!((right[0] / 3. - left[0]).abs() < 1e-12);
}

#[test]
fn straight_strokes_stay_in_component_ranges_and_within_five_mm_of_chord() {
    let mut max_lateral_sq: f64 = 0.;
    for direction in [[2, -1, 3], [-3, 2, 0], [1, 0, -2]] {
        let positions = [0, 25, 65, 81].map(|s| PositionMm(direction.map(|d| s * d)));
        let track = stencil([0, 2, 5, 6], positions);
        assert!(matches!(track.segment, Some(Segment::Cubic { .. })));
        let axis = direction.map(f64::from);
        let mut last = positions[1];
        for step in 0..=1024 {
            let at = track.sample(2. + 3. * f64::from(step) / 1024.);
            for (i, &start) in last.0.iter().enumerate() {
                let end = positions[2].0[i];
                assert!((start.min(end)..=start.max(end)).contains(&at.0[i]));
            }
            let v = at.0.map(f64::from);
            let lateral_sq = dot(v, v) - dot(v, axis).powi(2) / dot(axis, axis);
            max_lateral_sq = max_lateral_sq.max(lateral_sq);
            last = at;
        }
        assert_eq!(last, positions[2]);
    }
    eprintln!("3075 samples, max lateral {:.6} mm", max_lateral_sq.sqrt());
    assert!(max_lateral_sq <= 25.);
}

#[test]
fn gap_and_teleport_limits_apply_to_each_edge_of_the_stencil() {
    for edge in 0..3 {
        for (gap, distance, allowed) in [
            (12, 720, true),
            (13, 780, false),
            (1, 1000, true),
            (1, 1001, false),
        ] {
            let mut ticks = [0; 4];
            let mut x = [0; 4];
            for i in 0..3 {
                ticks[i + 1] = ticks[i] + if i == edge { gap } else { 1 };
                x[i + 1] = x[i]
                    + if i == edge {
                        distance
                    } else {
                        (distance / gap as i32).min(1000)
                    };
            }
            let track = stencil(ticks, x.map(point));
            assert_eq!(
                matches!(track.segment, Some(Segment::Cubic { .. })),
                allowed
            );
        }
    }
}

#[test]
fn reversals_flat_axes_and_large_bends_are_safe_at_coordinate_extremes() {
    let ticks = [0, 1, 2, 3];
    let small = stencil(ticks, [0, 30, 10, 30].map(point));
    let Some(Segment::Cubic { left, right }) = small.segment else {
        panic!()
    };
    assert_eq!((left, right), ([0.; 3], [0.; 3]));
    assert_eq!(small.sample(1.25), point(27));
    for positions in [
        [0, 200, 100, 0].map(point), // excessive bend
        [
            point(0),
            point(100),
            PositionMm([200, 40, 0]),
            PositionMm([300, 40, 0]),
        ],
        [0, 0, 0, 0].map(point),
        [i32::MIN, i32::MIN, i32::MAX, i32::MAX].map(point),
        [i32::MAX, i32::MAX, i32::MIN, i32::MIN].map(point),
    ] {
        let track = stencil(ticks, positions);
        assert!(matches!(track.segment, Some(Segment::Linear)));
        assert_eq!(track.sample(1.5), lerp(positions[1], positions[2], 0.5));
    }
}

#[test]
fn a_late_neighbor_cannot_upgrade_a_displayed_line_or_leak_across_reentry() {
    let mut remote = RemotePoses::default();
    let poses = |x| BTreeMap::from([(OTHER, point(x)), (ME, point(99))]);
    remote.frame(Duration::ZERO, 0, ME, &poses(0));
    remote.frame(TICK * 4, 1, ME, &poses(20));
    remote.frame(TICK * 3 + TICK / 2, 2, ME, &poses(60));
    assert_eq!(remote.sample(OTHER), Some(point(40)));
    remote.frame(Duration::ZERO, 3, ME, &poses(140));
    assert_eq!(remote.sample(OTHER), Some(point(40)));
    assert!(matches!(remote.tracks[0].1.segment, Some(Segment::Linear)));
    remote.frame(Duration::ZERO, 2, ME, &BTreeMap::new());
    assert_eq!(remote.sample(OTHER), Some(point(40)));
    remote.frame(Duration::ZERO, 3, ME, &BTreeMap::new());
    assert_eq!(remote.sample(OTHER), None);
    remote.frame(TICK, 4, ME, &poses(-300));
    assert_eq!(remote.sample(OTHER), Some(point(-300)));
    assert!(remote.tracks[0].1.previous.is_none());
    assert_eq!(remote.sample(ME), None);
}

#[test]
fn full_aoi_frames_and_samples_allocate_nothing() {
    let mut remote = RemotePoses::default();
    let mut poses: BTreeMap<_, _> = (0..256)
        .map(Who::Actor)
        .chain((0..16).map(Who::Resident))
        .chain((0..8).map(Who::Wildlife))
        .map(|who| (who, point(0)))
        .collect();
    let allocations = crate::tx_store::count_allocations(|| {
        for frame in 0..4096 {
            let tick = frame / 2;
            for at in poses.values_mut() {
                *at = point(tick as i32 * 40);
            }
            remote.frame(TICK / 2, tick, ME, &poses);
            assert_eq!(remote.tracks.len(), 279);
            for &who in poses.keys().filter(|&&who| who != ME) {
                std::hint::black_box(remote.sample(who).unwrap());
            }
        }
    });
    assert_eq!(allocations, 0);
    assert!(matches!(
        remote.tracks[0].1.segment,
        Some(Segment::Cubic { .. })
    ));
}
