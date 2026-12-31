//! A short lag on the drive ahead of the springs, and the state both commit
//! together.
//!
//! A stop or a landing switches the drive within one tick, which the springs
//! turn into a sharp change of acceleration. A first-order lag over the mean of
//! the previous and current drive spreads that edge. Nothing here allocates or
//! reaches the simulation.
use super::{Drive, Node, REGIONS, SPECS, STEP_S};
use bevy::prelude::*;

/// Time constant of the drive lag, in seconds.
pub(super) const DRIVE_LAG_S: f32 = 0.015;
/// Ticks after which the lag holds less than 0.2% of an earlier drive.
const FLUSH_TICKS: u32 = 6;
/// Closer to its input than this, the lag stops exactly on it. Felt drive is in
/// m/s² and rest shift in metres. At rest the clock's interpolation leaves noise
/// near 1e-3 m/s², which would keep a tighter lag awake. This much moves the
/// softest spring about 1 µm, its own rest tolerance.
const SNAP_FELT_MPS2: f32 = 2e-3;
const SNAP_BIAS_M: f32 = 1e-7;

fn finite(drive: &Drive) -> bool {
    drive.iter().all(|(a, b)| a.is_finite() && b.is_finite())
}

#[derive(Clone, Copy)]
pub(super) struct DriveFilter {
    /// Zero passes the drive through.
    pub(super) lag_s: f32,
    /// Drive of the previous step.
    input: Drive,
    output: Drive,
}

impl Default for DriveFilter {
    fn default() -> Self {
        Self {
            lag_s: DRIVE_LAG_S,
            input: Drive::default(),
            output: Drive::default(),
        }
    }
}

impl DriveFilter {
    fn step(&mut self, input: &Drive, dt_s: f32) -> Drive {
        if self.lag_s <= 0. {
            self.hold(input);
            return self.output;
        }
        // Exact for a constant input over any step.
        let share = -(-dt_s / self.lag_s).exp_m1();
        for ((out, last), new) in self.output.iter_mut().zip(&self.input).zip(input) {
            out.0 += (last.0.midpoint(new.0) - out.0) * share;
            out.1 += (last.1.midpoint(new.1) - out.1) * share;
            if (new.0 - out.0).abs().max_element() <= SNAP_FELT_MPS2 {
                out.0 = new.0;
            }
            if (new.1 - out.1).abs().max_element() <= SNAP_BIAS_M {
                out.1 = new.1;
            }
        }
        self.input = *input;
        self.output
    }

    /// As if `drive` had been held forever.
    fn hold(&mut self, drive: &Drive) {
        self.input = *drive;
        self.output = *drive;
    }

    fn settled(&self) -> bool {
        self.input == self.output
    }
}

/// The lag history and the springs. A step commits both or neither.
#[derive(Clone, Copy, Default)]
pub(super) struct Tissue {
    pub(super) filter: DriveFilter,
    pub(super) nodes: [Node; REGIONS],
}

impl Tissue {
    /// Back to rest with no drive history, after a reset, seek or teleport.
    pub(super) fn reset(&mut self) {
        self.nodes = Default::default();
        self.forget();
    }

    /// Drop the drive history, so a pose pop takes nothing from before it.
    pub(super) fn forget(&mut self) {
        self.filter.hold(&Drive::default());
    }

    pub(super) fn settled(&self) -> bool {
        self.filter.settled()
            && self
                .nodes
                .iter()
                .all(|n| n.rate == Vec3::ZERO && n.offset == n.previous)
    }

    /// Advance by `dt_s`. A drive, step or result that is not finite leaves all
    /// of the state as it was and returns false.
    pub(super) fn tick(&mut self, drive: &Drive, dt_s: f32) -> bool {
        if !finite(drive) || !dt_s.is_finite() || dt_s < 0. {
            return false;
        }
        let mut next = *self;
        let lagged = next.filter.step(drive, dt_s);
        if !finite(&lagged) {
            return false;
        }
        for ((node, spec), (felt, bias)) in next.nodes.iter_mut().zip(&SPECS).zip(lagged) {
            if !node.step(spec, felt, bias, dt_s) {
                return false;
            }
        }
        *self = next;
        true
    }

    /// Pass `dt_s` of dropped time under a constant drive. The first ticks run
    /// singly, so the lag delivers what it holds as it would without the hitch.
    pub(super) fn coast(&mut self, drive: &Drive, dt_s: f32) {
        if !finite(drive) || !dt_s.is_finite() {
            return;
        }
        let ticks = ((dt_s / STEP_S) as u32).min(FLUSH_TICKS);
        for _ in 0..ticks {
            self.tick(drive, STEP_S);
        }
        if ticks == FLUSH_TICKS {
            self.filter.hold(drive);
        }
        let left_s = dt_s - ticks as f32 * STEP_S;
        if left_s > 0. {
            self.tick(drive, left_s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        BELLY_REGION, FRAMES, MASKS, Offsets, Solver, authored, bake_by, positions, shader_shift,
        side, write,
    };
    use super::*;
    use bevy::{asset::RenderAssetUsages, mesh::PrimitiveTopology};
    use std::time::Instant;

    /// Every field as raw bits.
    fn bits(t: &Tissue) -> Vec<u32> {
        let vector = |v: &Vec3| v.to_array().map(f32::to_bits);
        let drive = |d: &Drive| {
            d.iter()
                .flat_map(|(a, b)| [vector(a), vector(b)])
                .flatten()
                .collect::<Vec<_>>()
        };
        let mut out = vec![t.filter.lag_s.to_bits()];
        out.extend(drive(&t.filter.input));
        out.extend(drive(&t.filter.output));
        for n in &t.nodes {
            out.extend([n.offset, n.rate, n.previous].iter().flat_map(vector));
        }
        out
    }

    fn unfiltered() -> Tissue {
        let mut tissue = Tissue::default();
        tissue.filter.lag_s = 0.;
        tissue
    }

    /// The same drive for every region, mirrored from left to right.
    fn mirrored(felt: Vec3, bias: Vec3) -> Drive {
        std::array::from_fn(|r| {
            let flip = Vec3::new(side(r), 1., 1.);
            (felt * flip, bias * flip)
        })
    }

    /// Cruise, brake hard for three ticks, then stand.
    fn stop_trace() -> Vec<Drive> {
        (0..150)
            .map(|i| {
                let felt = if (30..33).contains(&i) {
                    Vec3::Z * 40.
                } else {
                    Vec3::ZERO
                };
                [(felt, Vec3::ZERO); REGIONS]
            })
            .collect()
    }

    /// Uneven drive with compression, to exercise every axis.
    fn wavy(ticks: usize) -> Vec<Drive> {
        (0..ticks)
            .map(|i| {
                let t = i as f32 * STEP_S;
                let felt = Vec3::new((9. * t).sin(), (13. * t).cos(), (7. * t).sin()) * 25.;
                mirrored(felt, Vec3::new(1., -1., 2.) * 1e-3 * (5. * t).sin())
            })
            .collect()
    }

    fn run(mut tissue: Tissue, trace: &[Drive]) -> Vec<Offsets> {
        trace
            .iter()
            .map(|drive| {
                assert!(tissue.tick(drive, STEP_S));
                tissue.nodes.map(|n| n.offset)
            })
            .collect()
    }

    /// Largest third difference of one region, in m/s³, from `from` on.
    fn peak_jerk(run: &[Offsets], r: usize, from: usize) -> f32 {
        run[from - 3..]
            .windows(4)
            .map(|w| (w[3][r] - 3. * w[2][r] + 3. * w[1][r] - w[0][r]).length())
            .fold(0., f32::max)
            / STEP_S.powi(3)
    }

    fn peak_tick(run: &[Offsets], r: usize) -> usize {
        (0..run.len())
            .max_by(|&a, &b| run[a][r].length().total_cmp(&run[b][r].length()))
            .unwrap()
    }

    #[test]
    fn rest_has_no_drift_and_a_held_drive_settles_exactly() {
        let still = vec![Drive::default(); 600];
        for offsets in run(Tissue::default(), &still) {
            assert_eq!(offsets, [Vec3::ZERO; REGIONS]);
        }
        let held = mirrored(Vec3::ZERO, Vec3::new(2., -1., 3.) * 1e-3);
        let mut tissue = Tissue::default();
        for _ in 0..240 {
            assert!(tissue.tick(&held, STEP_S));
        }
        assert!(tissue.settled());
        assert_eq!(tissue.filter.output, held);
        assert_eq!(tissue.nodes.map(|n| n.offset), held.map(|d| d.1));
        for _ in 0..240 {
            assert!(tissue.tick(&Drive::default(), STEP_S));
        }
        assert!(tissue.settled());
        assert_eq!(tissue.nodes.map(|n| n.offset), [Vec3::ZERO; REGIONS]);
        tissue.tick(&held, STEP_S);
        assert!(!tissue.settled());
        tissue.reset();
        assert_eq!(bits(&tissue), bits(&Tissue::default()));
    }

    #[test]
    fn a_drive_that_is_not_finite_changes_no_bit() {
        let mut tissue = Tissue::default();
        for drive in &wavy(20) {
            tissue.tick(drive, STEP_S);
        }
        let before = bits(&tissue);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for r in [0, BELLY_REGION] {
                for (felt, bias) in [(Vec3::X * bad, Vec3::ZERO), (Vec3::ZERO, Vec3::Y * bad)] {
                    let mut drive = Drive::default();
                    drive[r] = (felt, bias);
                    assert!(!tissue.tick(&drive, STEP_S));
                    tissue.coast(&drive, 0.5);
                    assert_eq!(bits(&tissue), before);
                }
            }
            assert!(!tissue.tick(&Drive::default(), bad));
            tissue.coast(&Drive::default(), bad);
            assert_eq!(bits(&tissue), before);
            let mut node = tissue.nodes[0];
            assert!(!node.step(&SPECS[0], Vec3::splat(bad), Vec3::ZERO, STEP_S));
            assert_eq!(node.offset, tissue.nodes[0].offset);
            assert_eq!(node.previous, tissue.nodes[0].previous);
        }
        // A state the springs cannot advance keeps the lag history too.
        tissue.nodes[BELLY_REGION].rate = Vec3::splat(f32::MAX);
        let before = bits(&tissue);
        assert!(!tissue.tick(&wavy(1)[0], STEP_S));
        assert_eq!(bits(&tissue), before);
    }

    #[test]
    fn a_checkpoint_at_tick_119_continues_bit_for_bit() {
        let trace = wavy(180);
        let mut whole = Tissue::default();
        let mut split = Tissue::default();
        let mut saved = None;
        for (i, drive) in trace.iter().enumerate() {
            whole.tick(drive, STEP_S);
            if i <= 119 {
                split.tick(drive, STEP_S);
            }
            if i == 119 {
                saved = Some(split);
            }
            if i > 119 {
                let resumed = saved.as_mut().unwrap();
                resumed.tick(drive, STEP_S);
                assert_eq!(bits(resumed), bits(&whole), "tick {i}");
            }
        }
        assert_eq!(trace.len() - 120, 60);
    }

    #[test]
    fn an_abrupt_stop_jerks_less_and_peaks_at_most_a_tick_later() {
        let trace = stop_trace();
        let (before, after) = (run(unfiltered(), &trace), run(Tissue::default(), &trace));
        for (r, mask) in MASKS.iter().enumerate() {
            let cut = 1. - peak_jerk(&after, r, 30) / peak_jerk(&before, r, 30);
            let lag = peak_tick(&after, r) as isize - peak_tick(&before, r) as isize;
            println!(
                "{}: stop jerk -{:.1}%, peak lag {lag} tick(s)",
                mask.name,
                cut * 100.
            );
            assert!(cut >= 0.1, "{}: {cut}", mask.name);
            assert!((0..=1).contains(&lag), "{}: {lag}", mask.name);
            for offsets in &after {
                assert!(offsets[r].length() <= SPECS[r].limit_mm * 1e-3 + 1e-6);
                let drawn = SPECS[r].surface(offsets[r], side(r)).length();
                assert!(drawn <= SPECS[r].surface_mm * 1e-3 + 1e-7);
            }
        }
    }

    /// Run at 5 m/s and stop dead, through the clock and the whole solver.
    #[test]
    fn a_stop_through_the_clock_also_jerks_less() {
        let drawn = |lag_s: f32| {
            let mut solver = Solver::default();
            solver.tissue.filter.lag_s = lag_s;
            let mut scratch = Vec::new();
            let mut poses = [Transform::IDENTITY; FRAMES];
            (0..180)
                .map(|i| {
                    let z = i.min(90) as f32 * 5. * STEP_S;
                    poses.iter_mut().for_each(|p| p.translation.z = z);
                    solver.advance_slice(f64::from(i) / 60., &poses, &mut scratch)
                })
                .collect::<Vec<Offsets>>()
        };
        let (before, after) = (drawn(0.), drawn(DRIVE_LAG_S));
        for (r, mask) in MASKS.iter().enumerate() {
            let cut = 1. - peak_jerk(&after, r, 90) / peak_jerk(&before, r, 90);
            let lag = peak_tick(&after[90..], r) as isize - peak_tick(&before[90..], r) as isize;
            let travel = peak_travel(&after, r) / peak_travel(&before, r);
            println!(
                "clock {}: stop jerk -{:.1}%, peak lag {lag} tick(s), travel {:.1}%",
                mask.name,
                cut * 100.,
                travel * 100.
            );
            assert!(cut >= 0.1, "{}: {cut}", mask.name);
            assert!((0..=1).contains(&lag), "{}: {lag}", mask.name);
            assert!(peak_travel(&after, r) <= SPECS[r].limit_mm * 1e-3 + 1e-6);
        }
    }

    fn peak_travel(run: &[Offsets], r: usize) -> f32 {
        run.iter().map(|o| o[r].length()).fold(0., f32::max)
    }

    /// Both thighs, inner and outer, at mirrored points.
    #[test]
    fn mirrored_thighs_match_and_the_shader_matches_the_cpu() {
        let points = [
            Vec3::new(0.031, 0.747, 0.004),
            Vec3::new(-0.031, 0.747, 0.004),
            Vec3::new(0.149, 0.799, 0.004),
            Vec3::new(-0.149, 0.799, 0.004),
        ];
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_POSITION,
            points.map(|p| p.to_array()).to_vec(),
        );
        for i in 0..4 {
            let mut weights = vec![0_f32; 4];
            weights[i] = 0.9;
            mesh.insert_attribute(MASKS[4 + i], weights);
        }
        let vertices = authored(&mesh);
        assert_eq!(vertices.len(), 4);
        let mut shaded = mesh.clone();
        bake_by(&mut shaded, |at| {
            let mut weights = [0.; REGIONS];
            let i = points.iter().position(|p| *p == at).unwrap();
            weights[4 + i] = vertices[i].weights[4 + i];
            weights
        });
        let mut furthest = 0_f32;
        for travel in run(Tissue::default(), &wavy(180)) {
            let offsets: Offsets = std::array::from_fn(|r| SPECS[r].surface(travel[r], side(r)));
            write(&mut mesh, &vertices, &offsets);
            let moved: Vec<Vec3> = positions(&mesh)
                .unwrap()
                .iter()
                .zip(points)
                .map(|(p, rest)| Vec3::from(*p) - rest)
                .collect();
            for pair in [0, 2] {
                let mirror = moved[pair + 1] * Vec3::new(-1., 1., 1.);
                assert!(moved[pair].distance(mirror) <= 1e-4);
            }
            for (i, cpu) in moved.iter().enumerate() {
                assert!(shader_shift(&shaded, i, &offsets).distance(*cpu) <= 1e-4);
                furthest = furthest.max(cpu.length());
            }
        }
        assert!(furthest > 1e-3, "{furthest}");
    }

    /// `cargo test --release -p elnath_client --bin elnath_client \
    /// drive_filter::tests::advance_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "timing; run in release"]
    fn advance_cost() {
        const CALLS: usize = 20_000;
        let mut solvers = [Solver::default(), Solver::default()];
        solvers[0].tissue.filter.lag_s = 0.;
        let mut times = [Vec::with_capacity(CALLS), Vec::with_capacity(CALLS)];
        let mut scratch = Vec::new();
        let mut poses = [Transform::IDENTITY; FRAMES];
        for i in 0..CALLS {
            let now = i as f64 / 60.;
            let x = (now as f32 * 7.).sin() * 0.3;
            poses.iter_mut().for_each(|p| p.translation.x = x);
            // Alternate which goes first, so neither always gets a warm cache.
            for at in [i % 2, 1 - i % 2] {
                let began = Instant::now();
                std::hint::black_box(solvers[at].advance_slice(now, &poses, &mut scratch));
                times[at].push(began.elapsed().as_secs_f64() * 1e3);
            }
        }
        let [off, on] = times.map(|t| crate::render_qa::percentile(&t, 95));
        println!(
            "p95 without lag {off:.5} ms, with lag {on:.5} ms, added {:.5} ms",
            on - off
        );
        assert!(on - off <= 0.1);
    }
}
