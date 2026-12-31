//! One dodge from its first tick of motion to the end of its recovery.
use crate::{DODGE_COST, MAX_STAMINA, STAMINA_REGEN_DELAY_TICKS, Stamina};
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;

/// Horizontal length of an unobstructed dodge.
pub const DODGE_DISTANCE_MM: i64 = 1_500;
/// Ticks of motion. MECHANICS_LOCK §4 gives this and the counts below in
/// 60 Hz region ticks. Here it is a third of a second.
pub const DODGE_TICKS: u8 = 20;
/// Ticks after the motion before the actor may dodge or act again.
pub const DODGE_RECOVERY_TICKS: u8 = 24;
/// Motion ticks, counted from zero, after which no swing touches the actor.
pub(crate) const INVULNERABLE_OFFSETS: RangeInclusive<u8> = 4..=15;
const TOTAL_TICKS: u8 = DODGE_TICKS + DODGE_RECOVERY_TICKS;
// Passive regeneration never runs mid-dodge, so a save's delay pins the tick it is on.
const _: () = assert!(TOTAL_TICKS <= STAMINA_REGEN_DELAY_TICKS);
/// The longest delay an actor can hold with no dodge under way. The tick that
/// starts a dodge pays without recovering, so one tick fewer has counted down.
/// Another way to spend stamina would have to raise this.
pub(crate) const MAX_DELAY_AFTER_DODGE: u8 = STAMINA_REGEN_DELAY_TICKS - (TOTAL_TICKS - 1);

/// A dodge in progress. Its direction is fixed when it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dodge {
    /// X and Z. Only the direction counts, not the length.
    direction: [i16; 2],
    /// Ticks already simulated, counting the one that started it.
    elapsed: u8,
}

impl Dodge {
    pub(crate) fn new(direction: [i16; 2]) -> Self {
        Self {
            direction,
            elapsed: 0,
        }
    }

    pub fn direction(&self) -> [i16; 2] {
        self.direction
    }
    /// Ticks of motion left.
    pub fn motion_ticks(&self) -> u8 {
        DODGE_TICKS.saturating_sub(self.elapsed)
    }
    /// Ticks for which swings still pass through the actor, counting the
    /// current one. Zero before and after the window.
    pub fn invulnerable_ticks(&self) -> u8 {
        Self::invulnerable_with(self.remaining_ticks())
    }
    /// [`Self::invulnerable_ticks`] of any dodge with this many
    /// [`Self::remaining_ticks`], for callers that hold only the count.
    pub fn invulnerable_with(remaining_ticks: u8) -> u8 {
        let (first, last) = (*INVULNERABLE_OFFSETS.start(), *INVULNERABLE_OFFSETS.end());
        // The current tick's offset. A dodge that has not started has none.
        match (TOTAL_TICKS - 1).checked_sub(remaining_ticks) {
            Some(offset) if offset >= first && offset <= last => last - offset + 1,
            _ => 0,
        }
    }
    /// Ticks until the actor may dodge or act again.
    pub fn remaining_ticks(&self) -> u8 {
        TOTAL_TICKS.saturating_sub(self.elapsed)
    }

    /// Simulate one tick. Returns the horizontal motion it asks for, or `None`
    /// in recovery, where the actor walks as usual.
    pub(crate) fn advance(&mut self) -> Option<[i16; 3]> {
        let offset = self.elapsed;
        self.elapsed += 1;
        (offset < DODGE_TICKS).then(|| {
            let (from, to) = (self.travelled(offset), self.travelled(offset + 1));
            [(to[0] - from[0]) as i16, 0, (to[1] - from[1]) as i16]
        })
    }

    /// Displacement after `ticks` of motion. Each tick moves by the difference,
    /// so rounding never accumulates and no direction outruns the distance.
    fn travelled(&self, ticks: u8) -> [i64; 2] {
        const SCALE_BITS: u32 = 16;
        let [x, z] = self.direction.map(i64::from);
        let square = ((x * x + z * z) as u64) << (2 * SCALE_BITS);
        let root = square.isqrt();
        let length = (root + u64::from(root * root < square)) as i64;
        let reach = (DODGE_DISTANCE_MM * i64::from(ticks)) << SCALE_BITS;
        [x, z].map(|v| v * reach / (length * i64::from(DODGE_TICKS)))
    }

    /// A dodge saved before protocol 14 counted 10 motion and 12 recovery ticks
    /// against a 30-tick stamina delay. The same moment has twice the count now,
    /// with the same distance covered and still to go. Returns that dodge and
    /// the stamina that goes with it, or `None` for anything else. The delay
    /// tells the two apart: no current dodge has a legacy one's.
    pub(crate) fn upgrade_legacy(&self, stamina: Stamina) -> Option<(Self, Stamina)> {
        const LEGACY_TOTAL_TICKS: u8 = 10 + 12;
        const LEGACY_DELAY_TICKS: u8 = 30;
        if !(1..LEGACY_TOTAL_TICKS).contains(&self.elapsed)
            || stamina.regen_delay() != LEGACY_DELAY_TICKS + 1 - self.elapsed
            || stamina.current() > MAX_STAMINA - DODGE_COST
        {
            return None;
        }
        let dodge = Self {
            elapsed: 2 * self.elapsed,
            ..*self
        };
        // Spending down to the same amount restarts the delay, which then runs
        // to where this tick of the dodge has it.
        let mut waiting = Stamina::default();
        waiting.spend(MAX_STAMINA - stamina.current()).ok()?;
        for _ in 1..dodge.elapsed {
            waiting.recover();
        }
        Some((dodge, waiting))
    }

    /// Motion offset just simulated, including the final tick of travel.
    pub(crate) fn motion_offset(self) -> Option<u8> {
        self.elapsed
            .checked_sub(1)
            .filter(|&offset| offset < DODGE_TICKS)
    }

    /// A save can retain a Perfect Evade refund through recovery, but never
    /// before the first protected tick. The original spend still pins the delay.
    pub(crate) fn stamina_ceiling(self) -> u16 {
        let paid = MAX_STAMINA - DODGE_COST;
        if self.elapsed > *INVULNERABLE_OFFSETS.start() {
            paid + crate::combat::PERFECT_EVADE_STAMINA_REFUND
        } else {
            paid
        }
    }

    /// Whether a saved dodge could be under way with this much stamina.
    pub(crate) fn valid(&self, stamina: Stamina) -> bool {
        self.direction != [0; 2]
            && (1..TOTAL_TICKS).contains(&self.elapsed)
            && stamina.regen_delay() == STAMINA_REGEN_DELAY_TICKS + 1 - self.elapsed
            && stamina.current() <= self.stamina_ceiling()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_direction_covers_the_distance_without_exceeding_it() {
        let extremes = [i16::MIN, -75, -7, -1, 0, 1, 2, 31, 75, i16::MAX];
        for x in extremes {
            for z in extremes {
                if [x, z] == [0; 2] {
                    continue;
                }
                let mut dodge = Dodge::new([x, z]);
                let mut total = [0_i64; 2];
                for _ in 0..DODGE_TICKS {
                    let [dx, dy, dz] = dodge.advance().unwrap().map(i64::from);
                    assert_eq!(dy, 0);
                    // 75 mm a tick, give or take the rounding of each axis.
                    let step = (dx * dx + dz * dz).isqrt();
                    assert!((73..=76).contains(&step), "{x} {z}: {step}");
                    total = [total[0] + dx, total[1] + dz];
                }
                let square = total[0].pow(2) + total[1].pow(2);
                let range = (DODGE_DISTANCE_MM - 2).pow(2)..=DODGE_DISTANCE_MM.pow(2);
                assert!(range.contains(&square), "{x} {z}: {total:?}");
                assert!(total[0].signum() * i64::from(x).signum() >= 0);
                assert!(total[1].signum() * i64::from(z).signum() >= 0);
                assert_eq!(dodge.advance(), None);
            }
        }
    }

    #[test]
    fn windows_open_and_close_on_the_locked_offsets() {
        let mut dodge = Dodge::new([0, 1]);
        let mut invulnerable = Vec::new();
        for offset in 0..TOTAL_TICKS {
            assert_eq!(dodge.advance().is_some(), offset < 20);
            assert_eq!(dodge.remaining_ticks(), 43 - offset);
            assert_eq!(dodge.motion_ticks(), 19_u8.saturating_sub(offset));
            invulnerable.push(dodge.invulnerable_ticks());
        }
        let mut expected = vec![0; 44];
        expected[4..=15].copy_from_slice(&[12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(invulnerable, expected);
        // Neither an unstarted dodge nor a count no dodge has is protected.
        assert_eq!(Dodge::new([0, 1]).invulnerable_ticks(), 0);
        for remaining in [0, TOTAL_TICKS, TOTAL_TICKS + 1, u8::MAX] {
            assert_eq!(Dodge::invulnerable_with(remaining), 0, "{remaining}");
        }
    }

    #[test]
    fn a_legacy_dodge_loads_at_the_same_moment_and_a_current_one_is_left_alone() {
        let waiting = |current: u16, delay: u8| {
            let mut stamina = Stamina::default();
            stamina.spend(MAX_STAMINA - current).unwrap();
            while stamina.regen_delay() > delay {
                stamina.recover();
            }
            stamina
        };
        for elapsed in 1..22 {
            let old = Dodge {
                direction: [3, -4],
                elapsed,
            };
            let paid = waiting(240, 31 - elapsed);
            assert!(!old.valid(paid));
            let (dodge, stamina) = old.upgrade_legacy(paid).unwrap();
            assert!(dodge.valid(stamina), "{elapsed}: {dodge:?} {stamina:?}");
            assert_eq!(stamina.current(), 240);
            assert_eq!(dodge.direction, old.direction);
            // Half the ticks at half the rate are the same moment.
            assert_eq!(dodge.motion_ticks(), 2 * 10_u8.saturating_sub(elapsed));
            assert_eq!(dodge.remaining_ticks(), 2 * (22 - elapsed));
            assert_eq!(old.upgrade_legacy(waiting(240, 30 - elapsed)), None);
            assert_eq!(old.upgrade_legacy(waiting(421, 31 - elapsed)), None);
        }
        for elapsed in 0..=TOTAL_TICKS {
            let dodge = Dodge {
                direction: [1, 0],
                elapsed,
            };
            let delay = (STAMINA_REGEN_DELAY_TICKS + 1 - elapsed).min(STAMINA_REGEN_DELAY_TICKS);
            assert_eq!(dodge.upgrade_legacy(waiting(420, delay)), None, "{elapsed}");
        }
    }

    #[test]
    fn refund_ceiling_opens_only_after_the_first_protected_tick() {
        for (elapsed, ceiling) in [(4, 420), (5, 540), (43, 540)] {
            let dodge = Dodge {
                direction: [1, 0],
                elapsed,
            };
            let mut stamina = Stamina::default();
            stamina.spend(MAX_STAMINA - ceiling - 1).unwrap();
            for _ in 1..elapsed {
                stamina.recover();
            }
            assert!(!dodge.valid(stamina));
            stamina.spend(1).unwrap();
            for _ in 1..elapsed {
                stamina.recover();
            }
            assert!(dodge.valid(stamina));
            stamina.recover();
            assert!(!dodge.valid(stamina));
        }
    }

    #[test]
    fn the_locked_dodge_keeps_its_time_at_60_hz() {
        // First written at 30 Hz: 10 motion, offsets 2 to 7, 12 recovery and a
        // 30-tick stamina delay. §4 now states the doubled 60 Hz counts.
        assert_eq!((DODGE_TICKS, DODGE_RECOVERY_TICKS), (2 * 10, 2 * 12));
        assert_eq!(INVULNERABLE_OFFSETS, 2 * 2..=2 * 7 + 1);
        assert_eq!(STAMINA_REGEN_DELAY_TICKS, 2 * 30);
    }
}
