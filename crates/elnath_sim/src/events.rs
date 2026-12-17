//! Settlement events. Each one arises from the weather and the residents'
//! own state, and none is scheduled or scripted.
use crate::{DAY_SECONDS, TimeOfDay, Weather, WorldClock};
use serde::{Deserialize, Serialize};

/// A storm this long leaves the settlement short of supplies.
pub const SHORTAGE_STORM_SECONDS: u32 = 10;
/// Supplies wanted per resident when a shortage begins.
pub const SHORTAGE_PER_RESIDENT: u16 = 2;
/// An unmet shortage is given up after this long.
pub const SHORTAGE_SECONDS: u64 = DAY_SECONDS;
/// A gift during a shortage meets this much of it.
pub const SHORTAGE_GIFT_RELIEF: u16 = 2;
/// Mean goodwill per resident that brings the settlement out at dusk.
pub const GATHERING_MORALE: u64 = 4;
const MAX_SHORTAGE: u16 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LocalEvent {
    /// Supplies ran down in a storm. Residents gather more, and gifts count double.
    SupplyShortage,
    /// A trusting settlement meets at the plaza on a fair evening and welcomes crafted gifts.
    DuskGathering,
}

/// One settlement's event state. Saved with the checkpoint.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalEvents {
    /// Seconds of the storm overhead. Zero in any other weather.
    storm_seconds: u32,
    /// Supplies still wanted. Zero without a shortage.
    shortage: u16,
    /// The simulation second an unmet shortage lapses.
    shortage_until: u64,
    gathering: bool,
}

impl LocalEvents {
    /// A shortage leaves no room for a gathering.
    pub fn active(&self) -> Option<LocalEvent> {
        if self.shortage > 0 {
            Some(LocalEvent::SupplyShortage)
        } else {
            self.gathering.then_some(LocalEvent::DuskGathering)
        }
    }

    /// Supplies still wanted by the current shortage.
    pub fn shortage(&self) -> u16 {
        self.shortage
    }

    /// Supplies brought in by a resident or given by a player.
    pub(crate) fn relieve(&mut self, supplies: u16) {
        self.shortage = self.shortage.saturating_sub(supplies);
        if self.shortage == 0 {
            self.shortage_until = 0;
        }
    }

    /// One simulation second. `goodwill` is summed over `population` residents.
    pub(crate) fn advance(
        &mut self,
        clock: &WorldClock,
        second: u64,
        goodwill: u64,
        population: usize,
    ) {
        if clock.weather == Weather::Storm {
            self.storm_seconds = self.storm_seconds.saturating_add(1);
        } else {
            if self.storm_seconds >= SHORTAGE_STORM_SECONDS {
                let wanted = (population as u64 * u64::from(SHORTAGE_PER_RESIDENT))
                    .min(u64::from(MAX_SHORTAGE)) as u16;
                // A second storm renews the need. It never shrinks it.
                self.shortage = self.shortage.max(wanted);
                self.shortage_until = second.saturating_add(SHORTAGE_SECONDS);
            }
            self.storm_seconds = 0;
        }
        if self.shortage == 0 || second >= self.shortage_until {
            (self.shortage, self.shortage_until) = (0, 0);
        }
        let fair = clock.weather <= Weather::Breeze;
        let evening = clock.time == TimeOfDay::Dusk && fair && self.shortage == 0;
        // Called on high morale, then held until the evening or the weather turns.
        let morale = goodwill >= GATHERING_MORALE * population.max(1) as u64;
        self.gathering = evening && (self.gathering || morale);
    }

    pub(crate) fn valid(&self, clock: &WorldClock, second: u64) -> bool {
        u64::from(self.storm_seconds) <= second
            && (self.storm_seconds == 0) == (clock.weather != Weather::Storm || second == 0)
            && self.shortage <= MAX_SHORTAGE
            && (self.shortage == 0) == (self.shortage_until == 0)
            && self.shortage_until <= second.saturating_add(SHORTAGE_SECONDS)
            && (self.shortage == 0 || self.shortage_until > second)
            && (!self.gathering
                || (self.shortage == 0
                    && clock.time == TimeOfDay::Dusk
                    && clock.weather <= Weather::Breeze))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(time: TimeOfDay, weather: Weather) -> WorldClock {
        WorldClock {
            day: 0,
            second_of_day: 0,
            time,
            weather,
        }
    }

    #[test]
    fn a_long_storm_leaves_a_shortage_that_supplies_or_time_end() {
        use TimeOfDay::Morning;
        let storm = clock(Morning, Weather::Storm);
        let rain = clock(Morning, Weather::Rain);
        let mut events = LocalEvents::default();
        // A squall shorter than the threshold passes without consequence.
        for second in 1..SHORTAGE_STORM_SECONDS {
            events.advance(&storm, u64::from(second), 0, 3);
        }
        events.advance(&rain, 10, 0, 3);
        assert_eq!((events.active(), events.shortage()), (None, 0));
        for second in 11..21 {
            events.advance(&storm, second, 0, 3);
            assert_eq!(events.active(), None, "second {second}");
        }
        events.advance(&rain, 21, 0, 3);
        assert_eq!(events.active(), Some(LocalEvent::SupplyShortage));
        assert_eq!(events.shortage(), 3 * SHORTAGE_PER_RESIDENT);
        assert!(events.valid(&rain, 21));
        // Supplies end it.
        let mut met = events.clone();
        met.relieve(5);
        met.advance(&rain, 22, 0, 3);
        assert_eq!(met.active(), Some(LocalEvent::SupplyShortage));
        met.relieve(SHORTAGE_GIFT_RELIEF);
        met.advance(&rain, 23, 0, 3);
        assert_eq!((met.active(), met.shortage()), (None, 0));
        assert!(met.valid(&rain, 23));
        // So does a day without them.
        events.advance(&rain, 20 + SHORTAGE_SECONDS, 0, 3);
        assert_eq!(events.active(), Some(LocalEvent::SupplyShortage));
        events.advance(&rain, 21 + SHORTAGE_SECONDS, 0, 3);
        assert_eq!(events.active(), None);
    }

    #[test]
    fn a_trusting_settlement_gathers_on_a_fair_dusk_only() {
        use TimeOfDay::{Dusk, Midday, Night};
        let enough = 3 * GATHERING_MORALE;
        let mut events = LocalEvents::default();
        let dusk = clock(Dusk, Weather::Breeze);
        events.advance(&dusk, 1, enough - 1, 3);
        assert_eq!(events.active(), None);
        events.advance(&clock(Midday, Weather::Clear), 2, enough, 3);
        assert_eq!(events.active(), None);
        events.advance(&clock(Dusk, Weather::Rain), 3, enough, 3);
        assert_eq!(events.active(), None);
        events.advance(&dusk, 4, enough, 3);
        assert_eq!(events.active(), Some(LocalEvent::DuskGathering));
        assert!(events.valid(&dusk, 4));
        assert!(!events.valid(&clock(Night, Weather::Clear), 4));
        // Once called it holds through a dip in morale, and ends with the evening.
        events.advance(&dusk, 5, 0, 3);
        assert_eq!(events.active(), Some(LocalEvent::DuskGathering));
        events.advance(&clock(Night, Weather::Clear), 6, enough, 3);
        assert_eq!(events.active(), None);
        // A shortage takes its place.
        let storm = clock(Dusk, Weather::Storm);
        for second in 7..7 + u64::from(SHORTAGE_STORM_SECONDS) {
            events.advance(&storm, second, enough, 3);
        }
        assert!(events.valid(&storm, 17));
        events.advance(&dusk, 17, enough, 3);
        assert_eq!(events.active(), Some(LocalEvent::SupplyShortage));
        assert!(events.valid(&dusk, 17));
    }
}
