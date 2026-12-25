//! One explicit action state machine for a fighter: the solo attacker and the
//! practice dummy each own one. Pure data on the 60 Hz tick. It reads no clock,
//! journal or simulation and never allocates.
//!
//! `elnath_sim` stays the authority on damage, dodge and hitstop lengths. Its
//! counts arrive as [`ActionEvent`] payloads.
pub(crate) use elnath_sim::StrikeWeight as StrikeKind;
use elnath_sim::{DODGE_RECOVERY_TICKS, DODGE_TICKS, STRIKE_RECOVERY_TICKS};
use std::ops::Range;

// The MECHANICS_LOCK §4 strike, in ticks. `elnath_sim` owns the recovery.
pub(crate) const STARTUP_TICKS: u8 = 6;
pub(crate) const ACTIVE_TICKS: u8 = 3;
/// Recovery ticks, counted from contact, that a dodge may cut short. All of
/// them: the region starts a dodge whatever the arm is doing.
const RECOVERY_DODGE_WINDOW: Range<u8> = 0..STRIKE_RECOVERY_TICKS;
/// Recovery ticks a guard may cut short. Provisional: the second half.
const RECOVERY_GUARD_WINDOW: Range<u8> = STRIKE_RECOVERY_TICKS / 2..STRIKE_RECOVERY_TICKS;

/// A whole region dodge: its motion, then its recovery.
pub(crate) const DODGE_TOTAL_TICKS: u8 = DODGE_TICKS + DODGE_RECOVERY_TICKS;
/// Dodge ticks, counting the one that started it as 1, that no strike touches.
/// The same ticks as `Dodge::invulnerable_ticks`.
const DODGE_INVULNERABLE_WINDOW: Range<u8> = 3..9;

/// Where a strike is. Each phase counts its own ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StrikePhase {
    Windup,
    Active,
    Recovery,
}

/// What a hitstop holds still, and so what follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SuspendedKind {
    /// The attacker's recovery.
    Recovery(StrikeKind),
    /// The target's flinch.
    Flinch { ticks: u8 },
}

/// The leaf states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ActionState {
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
pub(crate) enum ActionPhase {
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
pub(crate) enum ActionEvent {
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
pub(crate) struct ActionFsm {
    state: ActionState,
    moving: bool,
    guarding: bool,
}

impl ActionState {
    pub(crate) fn phase(self) -> ActionPhase {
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

    fn strikes(self) -> bool {
        matches!(
            self.phase(),
            ActionPhase::Neutral | ActionPhase::Resting | ActionPhase::Defending
        )
    }

    fn dodges(self) -> bool {
        self.strikes() || self.recovers_within(RECOVERY_DODGE_WINDOW)
    }

    fn guards(self) -> bool {
        match self.phase() {
            ActionPhase::Neutral | ActionPhase::Resting => true,
            // The burst itself cannot be cut short. Its recovery can.
            ActionPhase::Evading => {
                matches!(self, Self::Dodge { tick, .. } if tick > DODGE_TICKS)
            }
            _ => self.recovers_within(RECOVERY_GUARD_WINDOW),
        }
    }

    fn recovers_within(self, window: Range<u8>) -> bool {
        matches!(
            self,
            Self::Strike { phase: StrikePhase::Recovery, tick, .. } if window.contains(&tick)
        )
    }
}

impl ActionFsm {
    pub(crate) fn state(&self) -> ActionState {
        self.state
    }

    pub(crate) fn phase(&self) -> ActionPhase {
        self.state.phase()
    }

    /// Ticks of flinch left, counting one a hitstop still holds.
    pub(crate) fn flinch_ticks(&self) -> u8 {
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
    pub(crate) fn apply(&mut self, event: ActionEvent) -> bool {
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
            ActionEvent::Tea(true) if self.state == ActionState::Idle => ActionState::TeaBreak,
            ActionEvent::Tea(false) if self.state == ActionState::TeaBreak => self.stance(),
            ActionEvent::Dodge { tick, duration } if tick < duration && self.state.dodges() => {
                ActionState::Dodge { tick, duration }
            }
            ActionEvent::Strike(kind) if self.state.strikes() => ActionState::Strike {
                kind,
                phase: StrikePhase::Windup,
                tick: 0,
            },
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
        self.state = if self.guarding && next.guards() {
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
    use elnath_sim::{HEAVY_FLINCH_TICKS, HEAVY_HITSTOP_TICKS};

    const DODGE: E = E::Dodge {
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
            (strike(Windup, 5), [0, 0, 0, 0, 0, 1, 0]),
            (strike(Active, 0), [0, 0, 0, 0, 1, 1, 0]),
            (strike(Active, 2), [0, 0, 0, 0, 1, 1, 0]),
            (strike(Recovery, 0), [0, 0, 1, 0, 0, 1, 0]),
            (strike(Recovery, 5), [0, 0, 1, 0, 0, 1, 0]),
            (strike(Recovery, 6), [0, 0, 1, 0, 0, 1, 1]),
            (strike(Recovery, last), [0, 0, 1, 0, 0, 1, 1]),
            (dodge(1), [0, 0, 0, 0, 0, 1, 0]),
            (dodge(2), [0, 0, 0, 0, 0, 1, 0]),
            (dodge(3), [0, 0, 0, 0, 0, 0, 0]),
            (dodge(8), [0, 0, 0, 0, 0, 0, 0]),
            (dodge(9), [0, 0, 0, 0, 0, 1, 0]),
            (dodge(DODGE_TICKS), [0, 0, 0, 0, 0, 1, 0]),
            (dodge(DODGE_TICKS + 1), [0, 0, 0, 0, 0, 1, 1]),
            (held(3, recovery), [0, 0, 0, 0, 0, 1, 0]),
            (held(3, flinch), [0, 0, 0, 0, 0, 1, 0]),
            (S::Flinch { remaining_ticks: 2 }, [0, 0, 0, 0, 0, 1, 0]),
        ] {
            let events = [E::Tea(true), E::Tea(false), DODGE, LIGHT, LANDED, STRUCK];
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
        let shut = RECOVERY_GUARD_WINDOW.start - 1;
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
                4 => DODGE,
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
    fn events_never_allocate() {
        let mut end = ActionFsm::default();
        assert_eq!(
            crate::heap::allocs(|| end = scripted(7, 10_000, |_, _| ())),
            0
        );
        std::hint::black_box(end);
    }
}
