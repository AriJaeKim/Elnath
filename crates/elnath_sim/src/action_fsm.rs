//! One explicit action state machine for a fighter: the solo attacker and the
//! practice dummy each own one. Pure data on the 60 Hz tick. It reads no clock,
//! journal or simulation and never allocates.
//!
//! `elnath_sim` stays the authority on damage, dodge and hitstop lengths. Its
//! counts arrive as [`ActionEvent`] payloads.
pub use crate::StrikeWeight as StrikeKind;
use crate::dodge::INVULNERABLE_OFFSETS;
use crate::{DODGE_RECOVERY_TICKS, DODGE_TICKS, STRIKE_RECOVERY_TICKS};
use std::ops::Range;

// The MECHANICS_LOCK §4 strike: 12/6/24 ticks at 60 Hz.
// `elnath_sim` owns the recovery.
pub const STARTUP_TICKS: u8 = 12;
pub const ACTIVE_TICKS: u8 = 6;
/// The recovery tick, counted from contact, from which a guard may cut it
/// short. Provisional: the second half. A dodge may at any time, because the
/// region starts one whatever the arm is doing.
const RECOVERY_LATE_TICK: u8 = STRIKE_RECOVERY_TICKS / 2;

/// A whole region dodge: its motion, then its recovery.
pub const DODGE_TOTAL_TICKS: u8 = DODGE_TICKS + DODGE_RECOVERY_TICKS;
/// Dodge ticks, counting the one that started it as 1, that no strike touches.
/// The same ticks as `Dodge::invulnerable_ticks`.
const DODGE_INVULNERABLE_WINDOW: Range<u8> =
    *INVULNERABLE_OFFSETS.start() + 1..*INVULNERABLE_OFFSETS.end() + 2;

/// One bit for each action a press can ask for. [`CANCEL_TABLE`] masks them and
/// [`crate::InputRing`] buffers them.
pub mod action_bits {
    pub const LIGHT: u16 = 1 << 0;
    pub const HEAVY: u16 = 1 << 1;
    pub const DODGE: u16 = 1 << 2;
    pub const GUARD: u16 = 1 << 3;
    pub const TEA: u16 = 1 << 4;
    pub const STRIKES: u16 = LIGHT | HEAVY;
    pub const ALL: u16 = STRIKES | DODGE | GUARD | TEA;
}
use action_bits::{DODGE, GUARD, STRIKES, TEA};

/// The rows of [`CANCEL_TABLE`]: the moments that differ in what may cut them
/// short.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelRow {
    Idle,
    Locomotion,
    Resting,
    Defending,
    /// The dodge's motion.
    EvadeBurst,
    EvadeRecovery,
    Startup,
    Active,
    RecoveryEarly,
    RecoveryLate,
    Frozen,
    Reeling,
}

pub const CANCEL_ROWS: usize = CancelRow::Reeling as usize + 1;

/// The [`action_bits`] that may start in each moment. Everything else waits.
pub const CANCEL_TABLE: [u16; CANCEL_ROWS] = {
    let mut table = [0; CANCEL_ROWS];
    table[CancelRow::Idle as usize] = STRIKES | DODGE | GUARD | TEA;
    table[CancelRow::Locomotion as usize] = STRIKES | DODGE | GUARD;
    table[CancelRow::Resting as usize] = STRIKES | DODGE | GUARD;
    // Raising a raised guard again would restart its count.
    table[CancelRow::Defending as usize] = STRIKES | DODGE;
    // The burst itself cannot be cut short. Its recovery can.
    table[CancelRow::EvadeRecovery as usize] = GUARD;
    table[CancelRow::RecoveryEarly as usize] = DODGE;
    table[CancelRow::RecoveryLate as usize] = DODGE | GUARD;
    table
};

/// Where a strike is. Each phase counts its own ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrikePhase {
    Windup,
    Active,
    Recovery,
}

/// What a hitstop holds still, and so what follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuspendedKind {
    /// The attacker's recovery.
    Recovery(StrikeKind),
    /// The target's flinch.
    Flinch { ticks: u8 },
}

/// The leaf states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActionState {
    #[default]
    Idle,
    Locomotion,
    /// `tick` counts from 1 on the tick that started the dodge.
    Dodge {
        tick: u8,
        duration: u8,
    },
    Strike {
        kind: StrikeKind,
        phase: StrikePhase,
        tick: u8,
    },
    Guard {
        tick: u8,
    },
    Hitstop {
        remaining_ticks: u8,
        suspended_kind: SuspendedKind,
    },
    Flinch {
        remaining_ticks: u8,
    },
    TeaBreak,
}

/// The parent of each leaf. Callers that only need the kind of moment match
/// this instead of listing leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionPhase {
    /// Standing or walking, free to act.
    Neutral,
    Resting,
    Defending,
    Evading,
    Startup,
    Active,
    Recovering,
    /// Held still by a hitstop.
    Frozen,
    Reeling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionEvent {
    /// One simulation tick passed.
    Tick,
    /// Whether the body walks. Remembered through every other state.
    Move(bool),
    /// Whether the guard is held. A held guard comes up on the first tick that
    /// allows it.
    Guard(bool),
    /// Whether a tea break is under way.
    Tea(bool),
    /// The region reports a dodge `tick` ticks old.
    Dodge {
        tick: u8,
        duration: u8,
    },
    Strike(StrikeKind),
    /// The active strike touched something.
    Landed {
        hitstop_ticks: u8,
    },
    /// Somebody else's strike arrived.
    Struck {
        hitstop_ticks: u8,
        flinch_ticks: u8,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActionFsm {
    state: ActionState,
    moving: bool,
    guarding: bool,
}

impl StrikeKind {
    pub fn action_bit(self) -> u16 {
        match self {
            Self::Light => action_bits::LIGHT,
            Self::Heavy => action_bits::HEAVY,
        }
    }

    /// The strike one of the [`action_bits`] asks for.
    pub fn from_action_bit(bit: u16) -> Option<Self> {
        [Self::Light, Self::Heavy]
            .into_iter()
            .find(|kind| kind.action_bit() == bit)
    }
}

impl ActionState {
    pub fn phase(self) -> ActionPhase {
        match self {
            Self::Idle | Self::Locomotion => ActionPhase::Neutral,
            Self::TeaBreak => ActionPhase::Resting,
            Self::Guard { .. } => ActionPhase::Defending,
            Self::Dodge { .. } => ActionPhase::Evading,
            Self::Strike { phase, .. } => match phase {
                StrikePhase::Windup => ActionPhase::Startup,
                StrikePhase::Active => ActionPhase::Active,
                StrikePhase::Recovery => ActionPhase::Recovering,
            },
            Self::Hitstop { .. } => ActionPhase::Frozen,
            Self::Flinch { .. } => ActionPhase::Reeling,
        }
    }

    fn invulnerable(self) -> bool {
        matches!(self, Self::Dodge { tick, .. } if DODGE_INVULNERABLE_WINDOW.contains(&tick))
    }

    pub fn cancel_row(self) -> CancelRow {
        match self {
            Self::Idle => CancelRow::Idle,
            Self::Locomotion => CancelRow::Locomotion,
            Self::TeaBreak => CancelRow::Resting,
            Self::Guard { .. } => CancelRow::Defending,
            Self::Dodge { tick, .. } if tick <= DODGE_TICKS => CancelRow::EvadeBurst,
            Self::Dodge { .. } => CancelRow::EvadeRecovery,
            Self::Strike { phase, tick, .. } => match phase {
                StrikePhase::Windup => CancelRow::Startup,
                StrikePhase::Active => CancelRow::Active,
                StrikePhase::Recovery if tick < RECOVERY_LATE_TICK => CancelRow::RecoveryEarly,
                StrikePhase::Recovery => CancelRow::RecoveryLate,
            },
            Self::Hitstop { .. } => CancelRow::Frozen,
            Self::Flinch { .. } => CancelRow::Reeling,
        }
    }

    /// The [`action_bits`] that may start now.
    pub fn legal(self) -> u16 {
        CANCEL_TABLE[self.cancel_row() as usize]
    }

    /// Whether any of `actions` may start now.
    pub fn allows(self, actions: u16) -> bool {
        self.legal() & actions != 0
    }
}

impl ActionFsm {
    pub fn state(&self) -> ActionState {
        self.state
    }

    pub fn phase(&self) -> ActionPhase {
        self.state.phase()
    }

    /// Ticks of flinch left, counting one a hitstop still holds.
    pub fn flinch_ticks(&self) -> u8 {
        match self.state {
            ActionState::Flinch { remaining_ticks } => remaining_ticks,
            ActionState::Hitstop {
                suspended_kind: SuspendedKind::Flinch { ticks },
                ..
            } => ticks,
            _ => 0,
        }
    }

    /// Applies one event. A refused event returns false and changes nothing.
    /// `Tick`, `Move` and `Guard` are never refused.
    pub fn apply(&mut self, event: ActionEvent) -> bool {
        let next = match event {
            ActionEvent::Tick => self.ticked(),
            ActionEvent::Move(moving) => {
                self.moving = moving;
                match self.state {
                    ActionState::Idle | ActionState::Locomotion => self.stance(),
                    ActionState::TeaBreak if moving => self.stance(),
                    state => state,
                }
            }
            ActionEvent::Guard(guarding) => {
                self.guarding = guarding;
                match self.state {
                    ActionState::Guard { .. } if !guarding => self.stance(),
                    state => state,
                }
            }
            ActionEvent::Tea(true) if self.state.allows(TEA) => ActionState::TeaBreak,
            ActionEvent::Tea(false) if self.state == ActionState::TeaBreak => self.stance(),
            ActionEvent::Dodge { tick, duration }
                if tick < duration && self.state.allows(DODGE) =>
            {
                ActionState::Dodge { tick, duration }
            }
            ActionEvent::Strike(kind) if self.state.allows(kind.action_bit()) => {
                ActionState::Strike {
                    kind,
                    phase: StrikePhase::Windup,
                    tick: 0,
                }
            }
            ActionEvent::Landed { hitstop_ticks } => {
                let ActionState::Strike {
                    kind,
                    phase: StrikePhase::Active,
                    ..
                } = self.state
                else {
                    return false;
                };
                freeze(hitstop_ticks, SuspendedKind::Recovery(kind))
            }
            ActionEvent::Struck {
                hitstop_ticks,
                flinch_ticks,
            } if (hitstop_ticks, flinch_ticks) != (0, 0) && !self.state.invulnerable() => {
                // Overlapping strikes keep the longer count of each, like
                // `HitReaction`. They never add up.
                let held = match self.state {
                    ActionState::Hitstop {
                        remaining_ticks, ..
                    } => remaining_ticks,
                    _ => 0,
                };
                let ticks = flinch_ticks.max(self.flinch_ticks());
                freeze(hitstop_ticks.max(held), SuspendedKind::Flinch { ticks })
            }
            _ => return false,
        };
        self.state = if self.guarding && next.allows(GUARD) {
            ActionState::Guard { tick: 0 }
        } else {
            next
        };
        true
    }

    /// The state to fall back to once an action ends.
    fn stance(&self) -> ActionState {
        if self.guarding {
            ActionState::Guard { tick: 0 }
        } else if self.moving {
            ActionState::Locomotion
        } else {
            ActionState::Idle
        }
    }

    fn ticked(&self) -> ActionState {
        match self.state {
            state @ (ActionState::Idle | ActionState::Locomotion | ActionState::TeaBreak) => state,
            ActionState::Guard { tick } => ActionState::Guard {
                tick: tick.saturating_add(1),
            },
            ActionState::Dodge { tick, duration } => match tick.saturating_add(1) {
                tick if tick < duration => ActionState::Dodge { tick, duration },
                _ => self.stance(),
            },
            ActionState::Strike { kind, phase, tick } => {
                let tick = tick.saturating_add(1);
                let (phase, tick) = match phase {
                    StrikePhase::Windup if tick >= STARTUP_TICKS => (StrikePhase::Active, 0),
                    // A miss recovers from its last active tick, as a hit does
                    // from its contact tick, so one tick has already passed.
                    StrikePhase::Active if tick >= ACTIVE_TICKS => (StrikePhase::Recovery, 1),
                    StrikePhase::Recovery if tick >= STRIKE_RECOVERY_TICKS => {
                        return self.stance();
                    }
                    phase => (phase, tick),
                };
                ActionState::Strike { kind, phase, tick }
            }
            ActionState::Hitstop {
                remaining_ticks,
                suspended_kind,
            } => match freeze(remaining_ticks.saturating_sub(1), suspended_kind) {
                // A strike with hitstop but no flinch.
                ActionState::Flinch { remaining_ticks: 0 } => self.stance(),
                state => state,
            },
            ActionState::Flinch { remaining_ticks } => match remaining_ticks.saturating_sub(1) {
                0 => self.stance(),
                remaining_ticks => ActionState::Flinch { remaining_ticks },
            },
        }
    }
}

/// Hold `kind` for `remaining_ticks`, or let it move at once.
fn freeze(remaining_ticks: u8, suspended_kind: SuspendedKind) -> ActionState {
    match (remaining_ticks, suspended_kind) {
        (0, SuspendedKind::Recovery(kind)) => ActionState::Strike {
            kind,
            phase: StrikePhase::Recovery,
            tick: 0,
        },
        (0, SuspendedKind::Flinch { ticks }) => ActionState::Flinch {
            remaining_ticks: ticks,
        },
        _ => ActionState::Hitstop {
            remaining_ticks,
            suspended_kind,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{ActionEvent as E, ActionState as S, *};
    use crate::{HEAVY_FLINCH_TICKS, HEAVY_HITSTOP_TICKS};

    #[test]
    fn crossed_hits_keep_remaining_freeze_and_longer_flinch() {
        let a = E::Struck {
            hitstop_ticks: 5,
            flinch_ticks: 2,
        };
        let b = E::Struck {
            hitstop_ticks: 2,
            flinch_ticks: 6,
        };
        let frozen = |remaining, ticks| (held(remaining, SuspendedKind::Flinch { ticks }), ticks);
        let flinch = |remaining_ticks| (S::Flinch { remaining_ticks }, remaining_ticks);
        let tail = [
            frozen(4, 6),
            frozen(3, 6),
            frozen(2, 6),
            frozen(1, 6),
            flinch(6),
            flinch(5),
            flinch(4),
            flinch(3),
            flinch(2),
            flinch(1),
            (S::Idle, 0),
        ];
        let ab = [(a, frozen(5, 2)), (b, frozen(5, 6))];
        let ba = [(b, frozen(2, 6)), (a, frozen(5, 6))];
        let atb = [
            (a, frozen(5, 2)),
            (E::Tick, frozen(4, 2)),
            (b, frozen(4, 6)),
        ];
        let bta = [
            (b, frozen(2, 6)),
            (E::Tick, frozen(1, 6)),
            (a, frozen(5, 6)),
        ];
        for (prefix, ticks) in [
            (&ab[..], &tail[..]),
            (&ba[..], &tail[..]),
            (&atb[..], &tail[1..]),
            (&bta[..], &tail[..]),
        ] {
            let mut fsm = ActionFsm::default();
            let countdown = ticks.iter().map(|&expected| (E::Tick, expected));
            for (event, expected) in prefix.iter().copied().chain(countdown) {
                assert!(fsm.apply(event), "{prefix:?} rejected {event:?}");
                assert_eq!((fsm.state(), fsm.flinch_ticks()), expected, "{prefix:?}");
            }
        }
    }

    const EVADE: E = E::Dodge {
        tick: 1,
        duration: DODGE_TOTAL_TICKS,
    };
    const STRUCK: E = E::Struck {
        hitstop_ticks: HEAVY_HITSTOP_TICKS,
        flinch_ticks: HEAVY_FLINCH_TICKS,
    };
    const LANDED: E = E::Landed { hitstop_ticks: 3 };
    const LIGHT: E = E::Strike(StrikeKind::Light);

    fn strike(phase: StrikePhase, tick: u8) -> S {
        S::Strike {
            kind: StrikeKind::Light,
            phase,
            tick,
        }
    }
    fn dodge(tick: u8) -> S {
        S::Dodge {
            tick,
            duration: DODGE_TOTAL_TICKS,
        }
    }
    fn held(remaining_ticks: u8, suspended_kind: SuspendedKind) -> S {
        S::Hitstop {
            remaining_ticks,
            suspended_kind,
        }
    }
    fn at(state: S) -> ActionFsm {
        ActionFsm {
            state,
            ..ActionFsm::default()
        }
    }

    #[test]
    fn every_state_accepts_exactly_its_listed_events() {
        use StrikePhase::*;
        let recovery = SuspendedKind::Recovery(StrikeKind::Light);
        let flinch = SuspendedKind::Flinch { ticks: 9 };
        let last = STRIKE_RECOVERY_TICKS - 1;
        // [tea on, tea off, dodge, strike, landed, struck, guard comes up]
        for (state, legal) in [
            (S::Idle, [1, 0, 1, 1, 0, 1, 1]),
            (S::Locomotion, [0, 0, 1, 1, 0, 1, 1]),
            (S::TeaBreak, [0, 1, 1, 1, 0, 1, 1]),
            (S::Guard { tick: 4 }, [0, 0, 1, 1, 0, 1, 1]),
            (strike(Windup, 0), [0, 0, 0, 0, 0, 1, 0]),
            (strike(Windup, 11), [0, 0, 0, 0, 0, 1, 0]),
            (strike(Active, 0), [0, 0, 0, 0, 1, 1, 0]),
            (strike(Active, 5), [0, 0, 0, 0, 1, 1, 0]),
            (strike(Recovery, 0), [0, 0, 1, 0, 0, 1, 0]),
            (strike(Recovery, 11), [0, 0, 1, 0, 0, 1, 0]),
            (strike(Recovery, 12), [0, 0, 1, 0, 0, 1, 1]),
            (strike(Recovery, last), [0, 0, 1, 0, 0, 1, 1]),
            (dodge(1), [0, 0, 0, 0, 0, 1, 0]),
            (dodge(4), [0, 0, 0, 0, 0, 1, 0]),
            (dodge(5), [0, 0, 0, 0, 0, 0, 0]),
            (dodge(16), [0, 0, 0, 0, 0, 0, 0]),
            (dodge(17), [0, 0, 0, 0, 0, 1, 0]),
            (dodge(DODGE_TICKS), [0, 0, 0, 0, 0, 1, 0]),
            (dodge(DODGE_TICKS + 1), [0, 0, 0, 0, 0, 1, 1]),
            (held(3, recovery), [0, 0, 0, 0, 0, 1, 0]),
            (held(3, flinch), [0, 0, 0, 0, 0, 1, 0]),
            (S::Flinch { remaining_ticks: 2 }, [0, 0, 0, 0, 0, 1, 0]),
        ] {
            let events = [E::Tea(true), E::Tea(false), EVADE, LIGHT, LANDED, STRUCK];
            for (event, legal) in events.into_iter().zip(legal) {
                let mut fsm = at(state);
                assert_eq!(fsm.apply(event), legal == 1, "{state:?} {event:?}");
                assert_eq!(fsm == at(state), legal == 0, "{state:?} {event:?}");
            }
            let mut fsm = at(state);
            assert!(fsm.apply(E::Guard(true)));
            let up = matches!(fsm.state, S::Guard { .. });
            assert_eq!(up, legal[6] == 1, "{state:?}");
            assert!(up || fsm.state == state, "{state:?}");
        }
        let mut fsm = ActionFsm::default();
        // A dodge that is already over, and a strike that does nothing.
        for event in [
            E::Dodge {
                tick: 5,
                duration: 5,
            },
            E::Struck {
                hitstop_ticks: 0,
                flinch_ticks: 0,
            },
        ] {
            assert!(!fsm.apply(event));
        }
        assert_eq!(fsm, ActionFsm::default());
    }

    /// Ticks until the machine is neutral again.
    fn ticks_to_neutral(fsm: &mut ActionFsm) -> u8 {
        for tick in 0..=u8::MAX {
            if fsm.phase() == ActionPhase::Neutral {
                return tick;
            }
            fsm.apply(E::Tick);
        }
        panic!("stuck in {:?}", fsm.state);
    }

    #[test]
    fn a_strike_runs_its_phases_for_their_exact_ticks() {
        let mut fsm = ActionFsm::default();
        fsm.apply(LIGHT);
        let mut seen = [0; 3];
        while let S::Strike { phase, .. } = fsm.state {
            seen[phase as usize] += 1;
            fsm.apply(E::Tick);
        }
        // The last active tick of a miss is also tick zero of its recovery.
        assert_eq!(
            seen,
            [STARTUP_TICKS, ACTIVE_TICKS, STRIKE_RECOVERY_TICKS - 1]
        );
        // A hit recovers for the whole count once its hitstop ends.
        for hitstop_ticks in [0, 3, 6] {
            let mut fsm = at(strike(StrikePhase::Active, 0));
            assert!(fsm.apply(E::Landed { hitstop_ticks }));
            let ticks = ticks_to_neutral(&mut fsm);
            assert_eq!(ticks, hitstop_ticks + STRIKE_RECOVERY_TICKS);
        }
    }

    #[test]
    fn hitstop_freezes_then_resumes_what_it_held() {
        let mut attacker = at(strike(StrikePhase::Active, 1));
        attacker.apply(LANDED);
        let mut target = ActionFsm::default();
        target.apply(E::Struck {
            hitstop_ticks: 3,
            flinch_ticks: 9,
        });
        for left in [3, 2, 1] {
            let recovery = SuspendedKind::Recovery(StrikeKind::Light);
            assert_eq!(attacker.state, held(left, recovery));
            assert_eq!(target.state, held(left, SuspendedKind::Flinch { ticks: 9 }));
            assert_eq!(target.flinch_ticks(), 9);
            attacker.apply(E::Tick);
            target.apply(E::Tick);
        }
        assert_eq!(attacker.state, strike(StrikePhase::Recovery, 0));
        assert_eq!(target.state, S::Flinch { remaining_ticks: 9 });
        assert_eq!(ticks_to_neutral(&mut target), 9);

        // A second strike keeps the longer counts, and one without a flinch
        // only freezes.
        let mut target = ActionFsm::default();
        target.apply(STRUCK);
        target.apply(E::Struck {
            hitstop_ticks: 1,
            flinch_ticks: 2,
        });
        let heavy = SuspendedKind::Flinch {
            ticks: HEAVY_FLINCH_TICKS,
        };
        assert_eq!(target.state, held(HEAVY_HITSTOP_TICKS, heavy));
        let mut target = ActionFsm::default();
        target.apply(E::Struck {
            hitstop_ticks: 2,
            flinch_ticks: 0,
        });
        assert_eq!(ticks_to_neutral(&mut target), 2);
    }

    #[test]
    fn held_inputs_survive_other_states() {
        let mut fsm = ActionFsm::default();
        fsm.apply(LIGHT);
        fsm.apply(E::Move(true));
        assert_eq!(fsm.state, strike(StrikePhase::Windup, 0));
        ticks_to_neutral(&mut fsm);
        assert_eq!(fsm.state, S::Locomotion);

        // A guard held from the wind-up comes up when its window opens.
        fsm.apply(LIGHT);
        fsm.apply(E::Guard(true));
        let mut last = fsm.state;
        while !matches!(fsm.state, S::Guard { .. }) {
            last = fsm.state;
            fsm.apply(E::Tick);
        }
        let shut = RECOVERY_LATE_TICK - 1;
        assert_eq!(last, strike(StrikePhase::Recovery, shut));
        // It returns after a flinch, and falls back to the walk when dropped.
        fsm.apply(STRUCK);
        while fsm.phase() != ActionPhase::Defending {
            fsm.apply(E::Tick);
        }
        fsm.apply(E::Guard(false));
        assert_eq!(fsm.state, S::Locomotion);

        // Walking ends a tea break. Tea cannot start on the move.
        let mut fsm = ActionFsm::default();
        assert!(fsm.apply(E::Tea(true)));
        fsm.apply(E::Move(true));
        assert_eq!(fsm.state, S::Locomotion);
        assert!(!fsm.apply(E::Tea(true)));
    }

    #[test]
    fn a_dodge_joined_late_ends_with_the_region_dodge() {
        for tick in 1..DODGE_TOTAL_TICKS {
            let mut fsm = at(strike(StrikePhase::Recovery, 0));
            assert!(fsm.apply(E::Dodge {
                tick,
                duration: DODGE_TOTAL_TICKS
            }));
            assert_eq!(ticks_to_neutral(&mut fsm), DODGE_TOTAL_TICKS - tick);
        }
    }

    fn scripted(seed: u32, steps: usize, mut each: impl FnMut(E, &ActionFsm)) -> ActionFsm {
        let mut random = seed;
        let mut fsm = ActionFsm::default();
        for _ in 0..steps {
            // xorshift32
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            let (pick, value) = (random % 16, (random >> 8) as u8);
            let on = value & 1 == 1;
            let kind = [StrikeKind::Light, StrikeKind::Heavy][usize::from(on)];
            let event = match pick {
                0 => E::Move(on),
                1 => E::Guard(on),
                2 => E::Tea(on),
                3 => E::Dodge {
                    tick: value,
                    duration: DODGE_TOTAL_TICKS,
                },
                4 => EVADE,
                5 => E::Strike(kind),
                6 => E::Landed {
                    hitstop_ticks: value % 7,
                },
                7 => E::Struck {
                    hitstop_ticks: value % 7,
                    flinch_ticks: value % 19,
                },
                _ => E::Tick,
            };
            fsm.apply(event);
            each(event, &fsm);
        }
        fsm
    }

    #[test]
    fn the_same_events_always_give_the_same_states_within_bounds() {
        for seed in 1..=64 {
            let mut first = vec![];
            let end = scripted(seed, 4000, |event, fsm| {
                let bounded = match fsm.state {
                    S::Dodge { tick, duration } => tick < duration,
                    S::Strike { phase, tick, .. } => {
                        tick < match phase {
                            StrikePhase::Windup => STARTUP_TICKS,
                            StrikePhase::Active => ACTIVE_TICKS,
                            StrikePhase::Recovery => STRIKE_RECOVERY_TICKS,
                        }
                    }
                    S::Hitstop {
                        remaining_ticks, ..
                    }
                    | S::Flinch { remaining_ticks } => remaining_ticks > 0,
                    S::Guard { .. } => fsm.guarding,
                    S::Idle => !fsm.moving && !fsm.guarding,
                    S::Locomotion => fsm.moving && !fsm.guarding,
                    S::TeaBreak => !fsm.guarding,
                };
                assert!(bounded, "{event:?} {fsm:?}");
                first.push(*fsm);
            });
            let mut replay = first.iter();
            let again = scripted(seed, 4000, |_, fsm| {
                assert_eq!(replay.next(), Some(fsm));
            });
            assert_eq!(again, end);
            // Without new events every state ends, except a held guard or tea.
            let mut fsm = end;
            fsm.apply(E::Guard(false));
            fsm.apply(E::Tea(false));
            assert!(ticks_to_neutral(&mut fsm) < 64);
        }
    }

    #[test]
    fn the_locked_strike_and_evade_keep_their_time_at_60_hz() {
        // First written as 6/3/12 and offsets 2 to 7 of 10 at 30 Hz.
        assert_eq!(crate::TICKS_PER_SECOND, 60);
        assert_eq!(
            [STARTUP_TICKS, ACTIVE_TICKS, STRIKE_RECOVERY_TICKS],
            [12, 6, 24]
        );
        assert_eq!((DODGE_TICKS, DODGE_TOTAL_TICKS), (20, 44));
        // The window counts from 1 where the lock counts offsets from 0.
        assert_eq!(DODGE_INVULNERABLE_WINDOW, 4 + 1..15 + 2);
        // A strike entered at T first connects at T+12.
        let mut fsm = ActionFsm::default();
        fsm.apply(LIGHT);
        for tick in 0..12 {
            assert_eq!(fsm.state, strike(StrikePhase::Windup, tick));
            assert!(!fsm.apply(LANDED));
            fsm.apply(E::Tick);
        }
        assert_eq!(fsm.state, strike(StrikePhase::Active, 0));
        assert!(fsm.apply(LANDED));
    }

    #[test]
    fn the_cancel_table_lists_every_legal_edge() {
        use action_bits::*;
        use {CancelRow as Row, StrikePhase::*};
        let held = held(3, SuspendedKind::Flinch { ticks: 9 });
        let rows = [
            (S::Idle, Row::Idle, ALL),
            (S::Locomotion, Row::Locomotion, STRIKES | DODGE | GUARD),
            (S::TeaBreak, Row::Resting, STRIKES | DODGE | GUARD),
            (S::Guard { tick: 0 }, Row::Defending, STRIKES | DODGE),
            (dodge(DODGE_TICKS), Row::EvadeBurst, 0),
            (dodge(DODGE_TICKS + 1), Row::EvadeRecovery, GUARD),
            (strike(Windup, 0), Row::Startup, 0),
            (strike(Active, 0), Row::Active, 0),
            (strike(Recovery, 11), Row::RecoveryEarly, DODGE),
            (strike(Recovery, 12), Row::RecoveryLate, DODGE | GUARD),
            (held, Row::Frozen, 0),
            (S::Flinch { remaining_ticks: 1 }, Row::Reeling, 0),
        ];
        assert_eq!(rows.len(), CANCEL_ROWS);
        for (index, (state, row, legal)) in rows.into_iter().enumerate() {
            assert_eq!((row as usize, state.cancel_row()), (index, row));
            assert_eq!(CANCEL_TABLE[index], legal, "{row:?}");
            assert_eq!(state.legal(), legal, "{row:?}");
            assert_eq!(legal & !ALL, 0, "{row:?} names an unknown action");
            // No bits ask for nothing, and an unknown bit is never legal.
            assert!(!state.allows(0) && !state.allows(1 << 15));
        }
        for kind in [StrikeKind::Light, StrikeKind::Heavy] {
            assert_eq!(StrikeKind::from_action_bit(kind.action_bit()), Some(kind));
        }
        for bits in [0, STRIKES, DODGE, 1 << 15] {
            assert_eq!(StrikeKind::from_action_bit(bits), None);
        }
    }

    #[test]
    fn events_never_allocate() {
        let (end, used) = crate::heap::allocated(|| scripted(7, 10_000, |_, _| ()));
        assert_eq!(used.calls, 0);
        std::hint::black_box(end);
    }
}
