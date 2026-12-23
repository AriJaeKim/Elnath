//! One actor's stamina. Integers only, so every tick replays exactly.
use serde::{Deserialize, Serialize};

pub const MAX_STAMINA: u16 = 600;
pub const DODGE_COST: u16 = 180;
/// Region ticks without spending before stamina returns: half a second.
pub const STAMINA_REGEN_DELAY_TICKS: u8 = 30;
/// Provisional. MECHANICS_LOCK leaves the rate on the 600 scale open. This is
/// the earlier 1 per tick on a 100 scale: empty to full in 100 ticks.
pub const STAMINA_REGEN_PER_TICK: u16 = 6;

/// Starts full. Never negative and never above [`MAX_STAMINA`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stamina {
    current: u16,
    /// Ticks left before regeneration resumes.
    delay: u8,
}

impl Default for Stamina {
    fn default() -> Self {
        Self {
            current: MAX_STAMINA,
            delay: 0,
        }
    }
}

impl Stamina {
    pub fn current(&self) -> u16 {
        self.current
    }
    /// Ticks left before regeneration resumes.
    pub fn regen_delay(&self) -> u8 {
        self.delay
    }
    /// Full with nothing pending. Saves omit it, so a world where nobody has
    /// spent stamina keeps its earlier bytes and digest.
    pub fn is_idle(&self) -> bool {
        *self == Self::default()
    }

    /// Pay `cost` and restart the delay, or change nothing.
    pub fn spend(&mut self, cost: u16) -> Result<(), &'static str> {
        self.current = self.current.checked_sub(cost).ok_or("Not enough stamina")?;
        self.delay = STAMINA_REGEN_DELAY_TICKS;
        Ok(())
    }

    /// One tick without spending.
    pub fn recover(&mut self) {
        if self.delay > 0 {
            self.delay -= 1;
        } else {
            self.current = (self.current + STAMINA_REGEN_PER_TICK).min(MAX_STAMINA);
        }
    }

    /// Whether a saved value could have come from `spend` and `recover`.
    pub fn valid(&self) -> bool {
        self.current <= MAX_STAMINA
            && self.delay <= STAMINA_REGEN_DELAY_TICKS
            && (self.delay == 0 || self.current < MAX_STAMINA)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spending_is_bounded_and_a_refusal_changes_nothing() {
        let mut stamina = Stamina::default();
        for left in [420, 240, 60] {
            stamina.spend(DODGE_COST).unwrap();
            assert_eq!((stamina.current(), stamina.regen_delay()), (left, 30));
        }
        stamina.recover();
        let before = stamina;
        assert_eq!(stamina.spend(DODGE_COST), Err("Not enough stamina"));
        assert_eq!(stamina, before);
    }

    #[test]
    fn regeneration_waits_out_the_delay_and_stops_at_the_cap() {
        let mut stamina = Stamina::default();
        stamina.spend(DODGE_COST).unwrap();
        for _ in 0..STAMINA_REGEN_DELAY_TICKS {
            stamina.recover();
            assert_eq!(stamina.current(), 420);
        }
        stamina.recover();
        assert_eq!(stamina.current(), 426);
        // Spending again restarts the whole delay.
        stamina.spend(DODGE_COST).unwrap();
        assert_eq!((stamina.current(), stamina.regen_delay()), (246, 30));
        for _ in 0..30 + 58 {
            stamina.recover();
            assert!(stamina.valid() && !stamina.is_idle());
        }
        assert_eq!(stamina.current(), 594);
        for _ in 0..2 {
            stamina.recover();
            assert!(stamina.is_idle());
        }
    }

    #[test]
    fn impossible_values_are_invalid() {
        for (current, delay) in [(601, 0), (600, 1), (0, 31), (u16::MAX, 0)] {
            assert!(!Stamina { current, delay }.valid(), "{current} {delay}");
        }
        for (current, delay) in [(600, 0), (0, 30), (599, 0)] {
            assert!(Stamina { current, delay }.valid(), "{current} {delay}");
        }
    }
}
