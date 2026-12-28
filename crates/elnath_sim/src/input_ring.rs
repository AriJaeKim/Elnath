//! A fixed buffer of recent presses, so an action asked for a little early still
//! happens. Pure data on the caller's tick count. Never saved, never sent, and
//! it allocates nothing.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Press {
    tick: u32,
    /// One of [`crate::action_fsm::action_bits`].
    action: u16,
}

/// The last `N` presses. A press past capacity replaces the oldest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputRing<const N: usize> {
    presses: [Press; N],
    /// Where the next press goes.
    next: usize,
    len: usize,
}

impl<const N: usize> Default for InputRing<N> {
    fn default() -> Self {
        const { assert!(N > 0) };
        Self {
            presses: [Press::default(); N],
            next: 0,
            len: 0,
        }
    }
}

impl<const N: usize> InputRing<N> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Buffer one press. No action is no press.
    pub fn push(&mut self, tick: u32, action: u16) {
        if action == 0 {
            return;
        }
        self.presses[self.next] = Press { tick, action };
        self.next = (self.next + 1) % N;
        self.len = (self.len + 1).min(N);
    }

    /// The newest press at most `window` ticks old that `legal` allows, and how
    /// many presses are newer. The tick count may wrap.
    fn find(&self, now: u32, window: u32, legal: u16) -> Option<(usize, u16)> {
        (0..self.len)
            .map(|newer| (newer, self.presses[(self.next + N - 1 - newer) % N]))
            // A press from a later tick has a huge age, so it is refused too.
            .find(|(_, press)| press.action & legal != 0 && now.wrapping_sub(press.tick) <= window)
            .map(|(newer, press)| (newer, press.action))
    }

    /// The newest live press that `legal` allows, left in the buffer.
    pub fn latest(&self, now: u32, window: u32, legal: u16) -> Option<u16> {
        self.find(now, window, legal).map(|(_, action)| action)
    }

    /// Use up the newest live press that `legal` allows. Older presses go with
    /// it, since the player changed their mind. Newer ones keep waiting.
    pub fn take(&mut self, now: u32, window: u32, legal: u16) -> Option<u16> {
        let (newer, action) = self.find(now, window, legal)?;
        self.len = newer;
        Some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action_fsm::action_bits::*;

    #[test]
    fn the_newest_legal_press_wins_and_takes_older_ones_with_it() {
        let mut ring = InputRing::<16>::default();
        assert_eq!(ring.take(0, 6, ALL), None);
        ring.push(1, LIGHT);
        ring.push(2, HEAVY);
        ring.push(3, GUARD);
        ring.push(3, 0);
        assert_eq!(ring.len(), 3);
        // Refused entirely, nothing is used up.
        assert_eq!(ring.take(3, 6, 0), None);
        assert_eq!(ring.take(3, 6, TEA), None);
        assert_eq!((ring.len(), ring.latest(3, 6, STRIKES)), (3, Some(HEAVY)));
        // The guard is newer than the strike, so it stays. The light is gone.
        assert_eq!(ring.take(3, 6, STRIKES), Some(HEAVY));
        assert_eq!(ring.take(3, 6, STRIKES), None);
        assert_eq!(ring.take(3, 6, ALL), Some(GUARD));
        assert!(ring.is_empty());
    }

    #[test]
    fn a_press_lives_through_its_window_and_no_longer() {
        let mut ring = InputRing::<16>::default();
        ring.push(10, DODGE);
        for now in 10..=16 {
            assert_eq!(ring.latest(now, 6, ALL), Some(DODGE), "{now}");
        }
        for now in [17, 1_000, u32::MAX, 9, 0] {
            assert_eq!(ring.latest(now, 6, ALL), None, "{now}");
        }
        assert_eq!(ring.latest(10, 0, ALL), Some(DODGE));
        assert_eq!(ring.latest(11, 0, ALL), None);
    }

    #[test]
    fn a_wrapping_tick_count_keeps_ages_right() {
        let mut ring = InputRing::<16>::default();
        ring.push(u32::MAX - 1, LIGHT);
        assert_eq!(ring.latest(4, 6, ALL), Some(LIGHT));
        assert_eq!(ring.latest(5, 6, ALL), None);
        ring.push(1, HEAVY);
        assert_eq!(ring.take(4, 6, ALL), Some(HEAVY));
        assert!(ring.is_empty());
    }

    #[test]
    fn overflow_drops_the_oldest_press() {
        let mut ring = InputRing::<16>::default();
        ring.push(0, TEA);
        for tick in 1..16 {
            ring.push(tick, LIGHT);
        }
        assert_eq!((ring.len(), ring.latest(16, 100, TEA)), (16, Some(TEA)));
        ring.push(16, HEAVY);
        assert_eq!((ring.len(), ring.latest(16, 100, TEA)), (16, None));
        // Many laps later the ring holds exactly the last sixteen.
        for tick in 17..1_000 {
            ring.push(tick, if tick == 984 { GUARD } else { LIGHT });
        }
        assert_eq!(ring.latest(1_000, u32::MAX, GUARD), Some(GUARD));
        ring.push(1_000, LIGHT);
        assert_eq!(ring.latest(1_000, u32::MAX, GUARD), None);
        // A press after a partial take lands next to what is left.
        ring.push(1_001, HEAVY);
        assert_eq!(ring.take(1_001, 100, LIGHT), Some(LIGHT));
        ring.push(1_002, TEA);
        assert_eq!(ring.len(), 2);
        assert_eq!(ring.take(1_002, 100, HEAVY), Some(HEAVY));
        assert_eq!(ring.take(1_002, 100, ALL), Some(TEA));
        ring.push(1_003, TEA);
        ring.clear();
        assert_eq!(ring, InputRing::default());
    }

    #[test]
    fn the_same_presses_give_the_same_takes_without_allocating() {
        let run = || {
            let (mut ring, mut random, mut sum) = (InputRing::<16>::default(), 7_u32, 0_u64);
            for tick in 0..10_000 {
                random ^= random << 13;
                random ^= random >> 17;
                random ^= random << 5;
                ring.push(tick, (1 << (random % 8)) & ALL);
                let taken = ring.take(tick, random >> 28, (random >> 8) as u16 & ALL);
                sum = sum
                    .wrapping_mul(31)
                    .wrapping_add(taken.map_or(7, u64::from));
            }
            (ring, sum)
        };
        let (first, used) = crate::heap::allocated(run);
        assert_eq!(used.calls, 0);
        assert_eq!(first, run());
    }
}
