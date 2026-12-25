//! Steps residents have taken before. They walk between the same few places
//! every day, so the way soon repeats to the millimetre.
use crate::PositionMm;

/// Steps remembered at once, a power of two. They take 512 KiB, and only once
/// a resident of the region has walked.
const STEPS: usize = 1 << 15;
/// Bits per packed field. Regions are at most 128 m wide and 66 m high.
const PLAN_BITS: u32 = 19;
const HEIGHT_BITS: u32 = 18;
const STRIDE_BITS: u32 = 8;
const STEP_SHIFT: u32 = 2 * PLAN_BITS;
const OCCUPIED: u64 = 1 << 62;
const _: () = assert!(2 * PLAN_BITS + HEIGHT_BITS + STRIDE_BITS == u64::BITS);
const _: () = assert!(OCCUPIED.trailing_zeros() == STEP_SHIFT + 3 * u8::BITS);

/// `value` as an offset binary field, or `None` when it does not fit.
fn pack(value: i32, bits: u32) -> Option<u64> {
    let bias = 1 << (bits - 1);
    (-bias..bias)
        .contains(&value)
        .then(|| (value + bias) as u64)
}

/// Everything a resident's step on firm ground depends on besides the region,
/// which never changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Setting {
    pub from: PositionMm,
    pub goal: [i32; 2],
    pub stride_mm: i32,
}

impl Setting {
    fn words(&self) -> [i32; 6] {
        let ([x, y, z], [gx, gz]) = (self.from.0, self.goal);
        [x, y, z, gx, gz, self.stride_mm]
    }

    fn slot(&self) -> usize {
        let mixed = self.words().into_iter().fold(0u64, |hash, part| {
            (hash ^ u64::from(part as u32))
                .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                .rotate_left(29)
        });
        (mixed >> 32) as usize % STEPS
    }
}

/// A setting and the step it led to on each axis, in 16 bytes. The packing
/// loses nothing, so two settings never share an entry. The first word holds
/// `x`, `y`, `z` and the stride, the second the goal, the step and
/// [`OCCUPIED`], which tells the all-zero empty slot from every real one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Entry([u64; 2]);

impl Entry {
    /// `None` for a setting outside the packed ranges.
    fn new(setting: &Setting, step: [u8; 3]) -> Option<Self> {
        let ([x, y, z], [gx, gz]) = (setting.from.0, setting.goal);
        let stride = u8::try_from(setting.stride_mm).ok()?;
        let place = pack(x, PLAN_BITS)?
            | pack(y, HEIGHT_BITS)? << PLAN_BITS
            | pack(z, PLAN_BITS)? << (PLAN_BITS + HEIGHT_BITS)
            | u64::from(stride) << (u64::BITS - STRIDE_BITS);
        let [dx, dy, dz] = step;
        let way = pack(gx, PLAN_BITS)?
            | pack(gz, PLAN_BITS)? << PLAN_BITS
            | u64::from(u32::from_le_bytes([dx, dy, dz, 0])) << STEP_SHIFT
            | OCCUPIED;
        Some(Self([place, way]))
    }

    fn step(self) -> [i32; 3] {
        let [dx, dy, dz, _] = ((self.0[1] >> STEP_SHIFT) as u32).to_le_bytes();
        [dx, dy, dz].map(|byte| i32::from(byte as i8))
    }

    /// This entry with a step of zero, which identifies its setting.
    fn still(self) -> Self {
        let steps = (OCCUPIED - 1) & !((1 << STEP_SHIFT) - 1);
        Self([self.0[0], self.0[1] & !steps])
    }
}

/// Settings and where they led. A new step replaces whatever shares its slot.
/// Never saved: the answer is the one the walk itself gives, so dropping any
/// of it at any tick changes nothing.
#[derive(Default)]
pub(crate) struct Trail(Vec<Entry>);

impl Trail {
    pub fn get(&self, setting: &Setting) -> Option<PositionMm> {
        let entry = *self.0.get(setting.slot())?;
        if entry.still() != Entry::new(setting, [0; 3])? {
            return None;
        }
        let ([x, y, z], [dx, dy, dz]) = (setting.from.0, entry.step());
        Some(PositionMm([x + dx, y + dy, z + dz]))
    }

    /// Remembers a step of less than 128 mm on every axis, and no other.
    /// A setting outside the packed ranges is walked again each time.
    pub fn learn(&mut self, setting: Setting, to: PositionMm) {
        let step = |axis: usize| {
            let step = i64::from(to.0[axis]) - i64::from(setting.from.0[axis]);
            i8::try_from(step).ok().map(|step| step as u8)
        };
        let (Some(dx), Some(dy), Some(dz)) = (step(0), step(1), step(2)) else {
            return;
        };
        let Some(entry) = Entry::new(&setting, [dx, dy, dz]) else {
            return;
        };
        if self.0.is_empty() {
            self.0 = vec![Entry::default(); STEPS];
        }
        self.0[setting.slot()] = entry;
    }

    /// Makes every remembered step stand still.
    #[cfg(test)]
    pub fn mislead(&mut self) {
        for entry in &mut self.0 {
            *entry = entry.still();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_only_repeated_in_its_own_setting() {
        let setting = Setting {
            from: PositionMm([1_000, 200, 3_000]),
            goal: [9_000, 4_000],
            stride_mm: 37,
        };
        let to = PositionMm([1_037, 72, 2_995]);
        let mut trail = Trail::default();
        assert_eq!(trail.get(&setting), None);
        trail.learn(setting, to);
        assert_eq!(trail.get(&setting), Some(to));
        let mut others = [setting; 6];
        others[0].from.0[0] += 1;
        others[1].from.0[1] += 1;
        others[2].from.0[2] += 1;
        others[3].goal[0] += 1;
        others[4].goal[1] += 1;
        others[5].stride_mm += 1;
        let entry = trail.0[setting.slot()];
        for other in others {
            assert_eq!(trail.get(&other), None);
            // Not even from the same slot.
            trail.0[other.slot()] = entry;
            assert_eq!(trail.get(&other), None);
        }
    }

    #[test]
    fn a_step_too_long_for_a_byte_is_not_remembered() {
        let setting = Setting {
            from: PositionMm([1_000, 200, 3_000]),
            goal: [9_000, 4_000],
            stride_mm: 37,
        };
        let mut trail = Trail::default();
        for axis in 0..3 {
            for (step, kept) in [(127, true), (128, false), (-128, true), (-129, false)] {
                let mut to = setting.from;
                to.0[axis] += step;
                trail.0.clear();
                trail.learn(setting, to);
                assert_eq!(trail.get(&setting), kept.then_some(to));
            }
        }
    }

    #[test]
    fn packed_entries_take_512_kib_and_skip_what_does_not_fit() {
        assert_eq!(std::mem::size_of::<Entry>(), 16);
        let setting = |[x, y, z]: [i32; 3], goal, stride_mm| Setting {
            from: PositionMm([x, y, z]),
            goal,
            stride_mm,
        };
        let (plan, height) = (1 << (PLAN_BITS - 1), 1 << (HEIGHT_BITS - 1));
        let mut trail = Trail::default();
        for inside in [
            setting([0; 3], [0; 2], 0),
            setting([-1, -1, -1], [-1, -1], 1),
            setting([-plan, -height, -plan], [-plan, -plan], 0),
            setting([plan - 1, height - 1, plan - 1], [plan - 1, plan - 1], 255),
            setting([128_000, 66_000, 128_000], [128_000, 0], 38),
        ] {
            assert_eq!(trail.get(&inside), None);
            for step in [[-128, 127, -1], [127, -128, 1], [0; 3]] {
                let [x, y, z] = inside.from.0;
                let to = PositionMm([x + step[0], y + step[1], z + step[2]]);
                trail.learn(inside, to);
                assert_eq!(trail.get(&inside), Some(to));
            }
        }
        assert_eq!(
            trail.0.capacity() * std::mem::size_of::<Entry>(),
            512 * 1024
        );

        let known = setting([1, 2, 3], [4, 5], 37);
        let entry = Entry::new(&known, [1, 2, 3]).unwrap();
        for outside in [
            setting([plan, 2, 3], [4, 5], 37),
            setting([1 - 2 * plan, 2, 3], [4, 5], 37),
            setting([1, height, 3], [4, 5], 37),
            setting([1, 2 - 2 * height, 3], [4, 5], 37),
            setting([1, 2, 3 + 2 * plan], [4, 5], 37),
            setting([1, 2, 3], [4 + 2 * plan, 5], 37),
            setting([1, 2, 3], [4, -plan - 1], 37),
            setting([1, 2, 3], [4, 5], 37 + 256),
            setting([1, 2, 3], [4, 5], -1),
            setting([i32::MIN; 3], [i32::MAX; 2], i32::MIN),
            setting([i32::MAX; 3], [i32::MIN; 2], i32::MAX),
        ] {
            trail.0.fill(Entry::default());
            trail.learn(outside, outside.from);
            assert!(trail.0.iter().all(|slot| *slot == Entry::default()));
            // A wrapped field must not match a setting that is inside.
            trail.0.fill(entry);
            assert_eq!(trail.get(&outside), None);
        }
        assert_eq!(trail.get(&known), Some(PositionMm([2, 4, 6])));
        trail.mislead();
        assert_eq!(trail.get(&known), Some(known.from));
    }
}
