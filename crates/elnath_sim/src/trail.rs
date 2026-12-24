//! Steps residents have taken before. They walk between the same few places
//! every day, so the way soon repeats to the millimetre.
use crate::PositionMm;

/// Steps remembered at once, a power of two. They take 3.5 MiB, and only once
/// a resident of the region has walked.
const STEPS: usize = 1 << 17;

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

/// A setting's words, then the step on each axis in a byte. Nobody walks at
/// the region's very corner, so all zeros is an empty slot.
type Entry = [i32; 7];

/// Settings and where they led. A new step replaces whatever shares its slot.
/// Never saved: the answer is the one the walk itself gives, so dropping any
/// of it at any tick changes nothing.
#[derive(Default)]
pub(crate) struct Trail(Vec<Entry>);

impl Trail {
    pub fn get(&self, setting: &Setting) -> Option<PositionMm> {
        let [known @ .., step] = self.0.get(setting.slot())?;
        let [dx, dy, dz, _] = step.to_le_bytes().map(|byte| i32::from(byte as i8));
        let [x, y, z] = setting.from.0;
        (*known == setting.words()).then_some(PositionMm([x + dx, y + dy, z + dz]))
    }

    /// Remembers a step of less than 128 mm on every axis, and no other.
    pub fn learn(&mut self, setting: Setting, to: PositionMm) {
        let step = |axis: usize| {
            let step = i64::from(to.0[axis]) - i64::from(setting.from.0[axis]);
            i8::try_from(step).ok().map(|step| step as u8)
        };
        let (Some(dx), Some(dy), Some(dz)) = (step(0), step(1), step(2)) else {
            return;
        };
        if self.0.is_empty() {
            self.0 = vec![[0; 7]; STEPS];
        }
        let [x, y, z, gx, gz, stride] = setting.words();
        let step = i32::from_le_bytes([dx, dy, dz, 0]);
        self.0[setting.slot()] = [x, y, z, gx, gz, stride, step];
    }

    /// Makes every remembered step stand still.
    #[cfg(test)]
    pub fn mislead(&mut self) {
        for entry in &mut self.0 {
            entry[6] = 0;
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
}
