//! World clock and weather. Both are pure functions of the world seed and the fixed tick.
use crate::TICKS_PER_SECOND;
use serde::{Deserialize, Serialize};

/// A compressed local day in simulation seconds, never wall time.
pub const DAY_SECONDS: u64 = 240;
pub const DAY_TICKS: u64 = DAY_SECONDS * TICKS_PER_SECOND as u64;
/// Weather holds for one period. Eight periods make a day.
pub const WEATHER_PERIOD_SECONDS: u64 = 30;

const MORNING_SECOND: u64 = 60;
const MIDDAY_SECOND: u64 = 105;
const DUSK_SECOND: u64 = 150;
const NIGHT_SECOND: u64 = 190;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeOfDay {
    Dawn,
    Morning,
    Midday,
    Dusk,
    Night,
}

/// Ordered from calm to severe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Weather {
    Clear,
    Breeze,
    Rain,
    Storm,
}

const WEATHER: [Weather; 4] = [
    Weather::Clear,
    Weather::Breeze,
    Weather::Rain,
    Weather::Storm,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldClock {
    /// Completed days since tick 0.
    pub day: u64,
    pub second_of_day: u32,
    pub time: TimeOfDay,
    pub weather: Weather,
}

/// SplitMix64 finalizer over the seed, day and period.
fn roll(seed: u64, day: u64, period: u64) -> u64 {
    let mut z = seed
        ^ day.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ period.wrapping_add(1).wrapping_mul(0xD1B5_4A32_D192_ED03);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl WorldClock {
    /// Every region of one world seed shares this clock. Each day opens with
    /// its own front, then drifts at most one severity step per period.
    pub fn at(seed: u64, tick: u64) -> Self {
        Self::at_second(seed, tick / u64::from(TICKS_PER_SECOND))
    }

    /// The same clock by whole simulation seconds, for callers with another tick rate.
    pub fn at_second(seed: u64, second: u64) -> Self {
        let (day, second_of_day) = (second / DAY_SECONDS, second % DAY_SECONDS);
        let time = match second_of_day {
            0..MORNING_SECOND => TimeOfDay::Dawn,
            MORNING_SECOND..MIDDAY_SECOND => TimeOfDay::Morning,
            MIDDAY_SECOND..DUSK_SECOND => TimeOfDay::Midday,
            DUSK_SECOND..NIGHT_SECOND => TimeOfDay::Dusk,
            _ => TimeOfDay::Night,
        };
        let mut severity: usize = match roll(seed, day, 0) % 16 {
            0..8 => 0,
            8..13 => 1,
            13..15 => 2,
            _ => 3,
        };
        for period in 1..=second_of_day / WEATHER_PERIOD_SECONDS {
            severity = match roll(seed, day, period) % 8 {
                0..3 => severity.saturating_sub(1),
                3..6 => severity,
                _ => (severity + 1).min(WEATHER.len() - 1),
            };
        }
        Self {
            day,
            second_of_day: second_of_day as u32,
            time,
            weather: WEATHER[severity],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD_TICKS: u64 = WEATHER_PERIOD_SECONDS * TICKS_PER_SECOND as u64;

    #[test]
    fn pear_tree_front_diverges_after_matching_lulls() {
        use TimeOfDay::{Dawn, Morning};
        use Weather::{Breeze, Clear, Rain};
        let ticks: [u64; 5] = [1799, 1800, 3599, 3600, 5399];
        let seconds: [u32; 5] = [29, 30, 59, 60, 89];
        let phases = [Dawn, Dawn, Dawn, Morning, Morning];
        for (seed, weather) in [
            (35_u64, [Rain, Breeze, Breeze, Clear, Clear]),
            (517, [Rain, Breeze, Breeze, Rain, Rain]),
        ] {
            for (((tick, s), phase), expected) in
                ticks.into_iter().zip(seconds).zip(phases).zip(weather)
            {
                let clock = WorldClock::at(seed, tick);
                assert_eq!(
                    (clock.day, clock.second_of_day, clock.time),
                    (0, s, phase),
                    "seed {seed} tick {tick}"
                );
                assert_eq!(clock.weather, expected, "seed {seed} tick {tick}");
                assert_eq!(
                    clock,
                    WorldClock::at_second(seed, u64::from(s)),
                    "seed {seed} tick {tick}"
                );
            }
        }
    }

    #[test]
    fn day_phases_follow_the_tick_and_repeat_each_day() {
        use TimeOfDay::*;
        let phase = |second: u64| WorldClock::at(7, second * u64::from(TICKS_PER_SECOND)).time;
        for (second, expected) in [
            (0, Dawn),
            (59, Dawn),
            (60, Morning),
            (104, Morning),
            (105, Midday),
            (149, Midday),
            (150, Dusk),
            (189, Dusk),
            (190, Night),
            (239, Night),
            (240, Dawn),
        ] {
            assert_eq!(phase(second), expected, "second {second}");
        }
        let late = WorldClock::at(7, 3 * DAY_TICKS + u64::from(TICKS_PER_SECOND) - 1);
        assert_eq!((late.day, late.second_of_day), (3, 0));
        // The last representable tick still has a phase.
        assert_eq!(WorldClock::at(7, u64::MAX).time, Dusk);
        // Sixty ticks make one second, and whole seconds agree with ticks.
        assert_eq!(WorldClock::at(7, 59).second_of_day, 0);
        assert_eq!(WorldClock::at(7, 60).second_of_day, 1);
        assert_eq!(WorldClock::at(7, 61 * 60), WorldClock::at_second(7, 61));
    }

    #[test]
    fn weather_is_reproducible_holds_for_a_period_and_drifts_one_step() {
        let mut seen = [false; 4];
        for seed in 0..64 {
            for day in 0..8 {
                let mut previous = None;
                for period in 0..DAY_SECONDS / WEATHER_PERIOD_SECONDS {
                    let start = day * DAY_TICKS + period * PERIOD_TICKS;
                    let now = WorldClock::at(seed, start);
                    assert_eq!(now, WorldClock::at(seed, start));
                    assert_eq!(
                        now.weather,
                        WorldClock::at(seed, start + PERIOD_TICKS - 1).weather
                    );
                    if let Some(before) = previous {
                        assert!((now.weather as i32 - before as i32).abs() <= 1);
                    }
                    previous = Some(now.weather);
                    seen[now.weather as usize] = true;
                }
            }
        }
        assert_eq!(seen, [true; 4]);
        assert_ne!(
            (0..8)
                .map(|p| WorldClock::at(1, p * PERIOD_TICKS).weather)
                .collect::<Vec<_>>(),
            (0..8)
                .map(|p| WorldClock::at(2, p * PERIOD_TICKS).weather)
                .collect::<Vec<_>>()
        );
    }
}
