//! Generate legal holds and moves against the small, regenerable zone fixture.
//! Replay the recorded inputs without consulting the generator or a clock.
mod common;

use elnath_net::{Frames, replay};
use elnath_sim::{
    Atlas, ItemKind, MM_PER_TICK,
    RegionIntent::{self, *},
    Simulation, Task,
};

struct Trace {
    atlas: Atlas,
    frames: Frames,
    /// Atlas tick and digest.
    checkpoints: Vec<(u64, String)>,
    random: u64,
}

fn fresh(seed: u64) -> Atlas {
    Atlas::new(seed, 1, common::source).unwrap()
}

impl Trace {
    fn draw(&mut self, limit: u32) -> u32 {
        // Fixed-width LCG, including a nonzero increment for seed zero.
        self.random = self
            .random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.random >> 32) as u32 % limit
    }

    fn hold(&mut self, intent: RegionIntent, ticks: u32) {
        for _ in 0..ticks {
            for crossing in self.atlas.step(&[intent]).unwrap() {
                crossing.outcome.unwrap();
            }
        }
        self.frames.push((ticks, vec![intent]));
    }

    fn checkpoint(&mut self) {
        self.checkpoints
            .push((self.atlas.tick(), self.atlas.digest().unwrap()));
    }

    fn home(&self) -> &Simulation {
        self.atlas.region([0, 0]).unwrap()
    }

    fn walk(&mut self, axis: usize, target_mm: i32) {
        for _ in 0..200 {
            let gap = target_mm - self.home().actor(0).unwrap().0[axis];
            if gap == 0 {
                return;
            }
            let stride = 40 + self.draw(MM_PER_TICK - 39) as i32;
            let mut delta = [0; 3];
            delta[axis] = gap.clamp(-stride, stride) as i16;
            self.hold(Move(delta), 1);
        }
        panic!("blocked on axis {axis} toward {target_mm}");
    }

    fn work(&mut self, task: Task) {
        let intent = match task {
            Task::Gather => Gather,
            Task::Craft(kind) => Craft(kind),
            Task::Barter { .. } => unreachable!("the trace never barters"),
        };
        let ticks = u32::from(self.home().task_ticks(0, task).unwrap());
        let split = 1 + self.draw(ticks - 1);
        self.hold(intent, split);
        assert_eq!(self.home().task(0).unwrap().0, task);
        self.checkpoint();
        self.hold(intent, ticks - split);
        assert_eq!(self.home().task(0), None);
    }

    fn gift(&mut self) {
        let gift = Gift(self.home().residents()[0].profile.id, 0);
        for _ in 0..600 {
            if self.home().check(0, gift).is_ok() {
                self.hold(gift, 1);
                assert!(self.home().inventory(0).unwrap().items().is_empty());
                assert_eq!(self.home().residents()[0].routine.people[&0].gifts, 1);
                return;
            }
            let [x, _, z] = self.home().residents()[0].position().0;
            let [px, _, pz] = self.home().actor(0).unwrap().0;
            let stride = 50;
            self.hold(
                Move([
                    (x - px).clamp(-stride, stride) as i16,
                    0,
                    (z - pz).clamp(-stride, stride) as i16,
                ]),
                1,
            );
        }
        panic!("unreachable potter");
    }

    fn generate(seed: u64) -> Self {
        let mut trace = Self {
            atlas: fresh(seed),
            frames: Frames::default(),
            checkpoints: vec![],
            random: seed,
        };
        // Round the cottage wall. Vary the recipe, gathering order and position.
        trace.walk(0, 14_950);
        trace.walk(2, 15_450);
        let kind = match trace.draw(3) {
            0 => ItemKind::Pot,
            1 => ItemKind::HerbalTonic,
            _ => ItemKind::WayfarerRation,
        };
        let mut inputs = kind.recipe().unwrap().inputs;
        if trace.draw(2) == 1 {
            inputs.reverse();
        }
        for input in inputs {
            let x = if input == ItemKind::Clay {
                11_000
            } else {
                12_500
            };
            let offset = trace.draw(300) as i32;
            trace.walk(0, x + offset);
            trace.work(Task::Gather);
        }
        trace.work(Task::Craft(kind));
        assert_eq!(trace.home().inventory(0).unwrap().items()[0].kind, kind);
        trace.gift();
        // Walk south until the home region sleeps, then return through the same seam.
        for _ in 0..500 {
            let speed = 50 + trace.draw(26) as i16;
            trace.hold(Move([0, 0, speed]), 1);
            if trace.atlas.whereabouts(0).unwrap().0 != [0, 0] {
                break;
            }
        }
        assert_eq!(trace.atlas.whereabouts(0).unwrap().0, [0, 1]);
        trace.checkpoint();
        trace.hold(Move([0, 0, -75]), 1);
        assert_eq!(trace.atlas.whereabouts(0).unwrap().0, [0, 0]);

        // Mix interrupted work, idle periods, wandering and repeated border reversals.
        for _ in 0..80 {
            let intent = match trace.draw(6) {
                0 => Gather,
                1 => Move([0; 3]),
                _ => Move([trace.draw(101) as i16 - 50, 0, trace.draw(101) as i16 - 50]),
            };
            let ticks = 1 + trace.draw(12);
            trace.hold(intent, ticks);
        }
        trace
    }
}

#[test]
fn seeded_journals_match_full_and_checkpoint_replays() {
    for seed in [0, 42, 1337, 9999] {
        let trace = Trace::generate(seed);
        let expected = trace.atlas.digest().unwrap();
        let repeated = Trace::generate(seed);
        assert_eq!(repeated.frames, trace.frames, "journal seed {seed}");
        assert_eq!(
            repeated.checkpoints, trace.checkpoints,
            "checkpoints seed {seed}"
        );
        assert_eq!(
            repeated.atlas.digest().unwrap(),
            expected,
            "repeat seed {seed}"
        );
        let full = replay(fresh(seed), &trace.frames).unwrap();
        assert_eq!(full.digest().unwrap(), expected, "full seed {seed}");
        let mut resumed = fresh(seed);
        let first = resumed.tick();
        let mut start = first;
        for (end, digest) in trace.checkpoints {
            resumed = replay(resumed, &trace.frames.subrange(first, start..end)).unwrap();
            assert_eq!(resumed.digest().unwrap(), digest, "seed {seed} tick {end}");
            resumed = Atlas::restore(common::source, &resumed.save().unwrap()).unwrap();
            assert_eq!(
                resumed.digest().unwrap(),
                digest,
                "restore seed {seed} tick {end}"
            );
            start = end;
        }
        let rest = trace.frames.subrange(first, start..trace.atlas.tick());
        resumed = replay(resumed, &rest).unwrap();
        assert_eq!(resumed.digest().unwrap(), expected, "resume seed {seed}");
        assert_eq!(resumed.save().unwrap(), full.save().unwrap(), "seed {seed}");
    }
}
