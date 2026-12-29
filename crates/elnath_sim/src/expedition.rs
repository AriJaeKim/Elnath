//! The zone's one flooded-road fixture. Replay the same bounded commands as
//! the terminal to recover claims, potter memory and actor-scoped replies.
use crate::{
    Actor, Command, Effect, Game, Inspection, Intent, Outcome, Place, Receipt, Repair, digest,
    journal::MAX_COMMANDS,
};
use serde::{Deserialize, Serialize};

/// Public board. The receipt is the only source of fittings and commission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeState {
    pub repair: Repair,
    pub claim: u64,
    pub until_ebb: u32,
}

impl BridgeState {
    pub fn inspection_available(self) -> bool {
        matches!(self.repair, Repair::Open(_))
    }

    pub fn fittings(self) -> u8 {
        if self.inspection_available() { 2 } else { 0 }
    }

    pub fn distinct_maker(self) -> Option<Actor> {
        let Repair::Open(receipt) = self.repair else {
            return None;
        };
        receipt.maker.filter(|&maker| maker != receipt.carrier)
    }
}

/// Private expedition progress, separate from the generated region's bag.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpeditionPack {
    pub place: Place,
    pub enrolled: bool,
    pub claimed: bool,
    pub ingredients: bool,
    pub seal: Option<Actor>,
    pub offering: bool,
    pub inspection: Inspection,
    /// Highest operation ID recorded for this seat, including rejections.
    /// Derived from the command log, so the save does not store it.
    pub last_id: Option<u64>,
}

impl ExpeditionPack {
    /// An unused operation ID after a reconnect or restart. None once a client
    /// has spent `u64::MAX`.
    pub fn next_id(self) -> Option<u64> {
        self.last_id.map_or(Some(0), |id| id.checked_add(1))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Log {
    commands: Vec<Command>,
    digest: String,
}

const COMMANDS_PER_SEAT: u64 = MAX_COMMANDS / 2;
const HOME_AND_DELIVERY: u64 = 2;

pub(crate) struct Expedition {
    turns: [u64; 2],
    game: Game,
    log: Log,
    /// Derived from the command log, so the save does not store it.
    repair: Option<(Command, Receipt)>,
}

impl Expedition {
    pub fn new() -> Result<Self, &'static str> {
        let game = Game::new()?;
        let digest = digest(game.map()).map_err(|_| "Invalid valley map")?;
        Ok(Self {
            game,
            turns: [0; 2],
            log: Log {
                commands: Vec::new(),
                digest,
            },
            repair: None,
        })
    }

    pub fn board(&self) -> BridgeState {
        let v = self.game.valley();
        BridgeState {
            repair: v.repair,
            claim: v.claim(),
            until_ebb: self.game.until_ebb(),
        }
    }

    pub fn pack(&self, actor: Actor) -> ExpeditionPack {
        let p = self.game.valley().player(actor);
        ExpeditionPack {
            place: p.place,
            enrolled: p.enrolled,
            claimed: p.claimed,
            ingredients: p.ingredients,
            seal: p.seal,
            offering: p.offer_until.is_some(),
            inspection: p.inspection,
            last_id: self.game.last_id(actor),
        }
    }

    /// The command that opened the road, with its receipt. Later deliveries
    /// only repeat the receipt and are not repairs.
    pub fn repair(&self) -> Option<(Command, Receipt)> {
        self.repair
    }

    pub fn revision(&self) -> usize {
        self.log.commands.len()
    }

    pub fn snapshot(&self) -> Option<&Log> {
        (self.revision() != 0).then_some(&self.log)
    }

    pub fn submit(&mut self, command: Command) -> Outcome {
        if let Some(reply) = self.game.retry(command) {
            return reply;
        }
        let shared = MAX_COMMANDS - self.revision() as u64;
        if shared == 0 {
            return Err("Expedition journal full");
        }
        let personal = COMMANDS_PER_SEAT.saturating_sub(self.turns[command.actor as usize]);
        if personal == 0 {
            return Err("Expedition journal full for this seat");
        }
        // A pickup must leave room for both Home and delivery. Even a
        // rejected turn would spend a slot, so protect them before recording.
        let remaining = shared.min(personal);
        let valley = self.game.valley();
        if let Some(carrier) = valley.carrier() {
            let home = valley.player(carrier).place == Place::Town;
            let reserve = if home { 1 } else { HOME_AND_DELIVERY };
            // A pre-limit save can run out of shared space before either
            // seat hits its own limit. Neither seat may spend that reserve.
            if shared <= reserve || (command.actor == carrier && personal <= reserve) {
                let resolves = match command.action {
                    Intent::Release(id) => id == valley.claim(),
                    Intent::Home => !home && remaining >= HOME_AND_DELIVERY,
                    Intent::Deliver => home && valley.claim() == 1,
                    Intent::DeliverAt(id) => home && id == valley.claim(),
                    _ => false,
                };
                if command.actor != carrier || !resolves {
                    return Err("Expedition turns reserved for the carrier");
                }
            }
        } else if remaining <= HOME_AND_DELIVERY
            && matches!(command.action, Intent::Pickup | Intent::PickupAt(_))
        {
            return Err("Not enough expedition turns to bring the crate home");
        }
        self.record(command)
    }

    fn record(&mut self, command: Command) -> Outcome {
        let reply = self.game.submit(command);
        if let (None, Ok(Effect::Repaired(receipt))) = (self.repair, reply) {
            self.repair = Some((command, receipt));
        }
        self.turns[command.actor as usize] += 1;
        self.log.digest = self
            .game
            .turn_digest(&self.log.digest, command, reply)
            .expect("serializable expedition turn");
        self.log.commands.push(command);
        reply
    }

    pub fn restore(&mut self, log: Log, seats: usize) -> Result<(), &'static str> {
        if log.commands.is_empty() || log.commands.len() as u64 > MAX_COMMANDS {
            return Err("Invalid expedition length");
        }
        for command in log.commands {
            if command.actor as usize >= seats || self.game.retry(command).is_some() {
                return Err("Invalid expedition command");
            }
            // Rejections are durable too. A retry after restart cannot turn a
            // lost race into a successful claim.
            // Pre-limit logs may already exceed one seat's allowance. Replay
            // them exactly, then enforce both limits on new operations.
            let _ = self.record(command);
        }
        if self.log.digest != log.digest {
            return Err("Expedition replay mismatch");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor::*, Intent::*};

    #[test]
    fn replay_keeps_one_witnessed_delivery_and_one_favour_per_contributor() {
        let mut road = Expedition::new().unwrap();
        for (id, (actor, action)) in [
            (A, Join),
            (B, Join),
            (A, Cache),
            (A, Craft),
            (A, Offer),
            (B, Take),
            (B, Ford),
            (B, Wait(270)),
            (B, Wade),
            (B, Pickup),
            (B, Home),
            (B, Deliver),
        ]
        .into_iter()
        .enumerate()
        {
            road.submit(Command {
                actor,
                id: id as u64,
                action,
            })
            .unwrap();
        }
        let Repair::Open(receipt) = road.board().repair else {
            panic!("closed")
        };
        let opening = Command {
            actor: B,
            id: 11,
            action: Deliver,
        };
        assert_eq!(road.repair(), Some((opening, receipt)));
        let mut restored = Expedition::new().unwrap();
        restored
            .restore(road.snapshot().unwrap().clone(), 2)
            .unwrap();
        for id in [11, 12] {
            assert_eq!(
                restored.submit(Command {
                    actor: B,
                    id,
                    action: Deliver
                }),
                Ok(Effect::Repaired(receipt))
            );
        }
        // The repeat got its own turn, but the repair keeps its first command,
        // also when that log is replayed.
        assert_eq!(restored.revision(), 13);
        for road in [&restored, &restart(&restored)] {
            assert_eq!(road.repair(), Some((opening, receipt)));
        }
        let valley = restored.game.valley();
        assert_eq!(valley.potter().memories.len(), 1);
        for slot in 0..2 {
            assert_eq!(valley.potter_routine.people[&slot].favours, 1);
        }
    }

    #[test]
    fn one_seat_cannot_spend_its_partners_turns_even_after_restart() {
        let mut road = Expedition::new().unwrap();
        let join = Command {
            actor: A,
            id: 0,
            action: Join,
        };
        road.submit(join).unwrap();
        for id in 1..COMMANDS_PER_SEAT {
            assert!(road.submit(Command { id, ..join }).is_err());
        }
        assert_eq!(road.revision() as u64, COMMANDS_PER_SEAT);
        let mut restored = Expedition::new().unwrap();
        restored
            .restore(road.snapshot().unwrap().clone(), 2)
            .unwrap();
        // Cached results are readable even at the limit.
        assert_eq!(restored.submit(join), Ok(Effect::Progress));
        let next = Command {
            id: COMMANDS_PER_SEAT,
            action: Cache,
            ..join
        };
        assert_eq!(
            restored.submit(next),
            Err("Expedition journal full for this seat")
        );
        assert_eq!(restored.revision() as u64, COMMANDS_PER_SEAT);
        restored.submit(Command { actor: B, ..join }).unwrap();
        assert_eq!(restored.revision() as u64, COMMANDS_PER_SEAT + 1);

        // Older saves did not split the limit. Keep those turns and replies.
        road.record(next).unwrap();
        let mut legacy = Expedition::new().unwrap();
        legacy.restore(road.snapshot().unwrap().clone(), 2).unwrap();
        assert!(legacy.pack(A).ingredients);
        assert_eq!(legacy.submit(next), Ok(Effect::Progress));
        legacy.submit(Command { actor: B, ..join }).unwrap();
    }

    #[test]
    fn pack_names_the_next_unused_operation_for_its_own_seat() {
        let mut road = Expedition::new().unwrap();
        let ids = |road: &Expedition, actor| {
            let pack = road.pack(actor);
            (pack.last_id, pack.next_id())
        };
        assert_eq!(ids(&road, A), (None, Some(0)));
        road.submit(turn(7, Join)).unwrap();
        // A recorded rejection spends its ID. A lower ID or a retry cannot
        // move the highest one back.
        assert!(road.submit(turn(9, Join)).is_err());
        road.submit(turn(3, Cache)).unwrap();
        road.submit(turn(7, Join)).unwrap();
        for road in [&road, &restart(&road)] {
            assert_eq!(ids(road, A), (Some(9), Some(10)));
            assert_eq!(ids(road, B), (None, Some(0)));
        }
        assert!(road.submit(turn(u64::MAX, Join)).is_err());
        assert_eq!(ids(&road, A), (Some(u64::MAX), None));
    }

    fn turn(id: u64, action: Intent) -> Command {
        Command {
            actor: A,
            id,
            action,
        }
    }

    fn at_depot(used: u64) -> Expedition {
        let mut road = Expedition::new().unwrap();
        road.submit(turn(0, Join)).unwrap();
        road.submit(turn(1, Ridge)).unwrap();
        for id in 2..used {
            assert!(road.submit(turn(id, Join)).is_err());
        }
        road
    }

    fn restart(road: &Expedition) -> Expedition {
        let mut restored = Expedition::new().unwrap();
        restored
            .restore(road.snapshot().unwrap().clone(), 2)
            .unwrap();
        restored
    }

    #[test]
    fn three_crossings_hide_the_last_departure_even_with_final_places() {
        use Place::{FarSign, Town};

        let mut prefix = at_depot(2);
        prefix
            .submit(Command {
                actor: B,
                id: 0,
                action: Join,
            })
            .unwrap();
        for (id, action) in [(2, Pickup), (3, Home), (4, Deliver)] {
            prefix.submit(turn(id, action)).unwrap();
        }
        let places = |road: &Expedition| [A, B].map(|actor| road.pack(actor).place);
        assert!(matches!(prefix.board().repair, Repair::Open(_)));
        assert_eq!(places(&prefix), [Town, Town]);

        let mut common_board = None;
        let mut departures = [0; 2];
        // Places are in seat order. AAB and ABA end alike, but B leaves Town
        // last in AAB while A leaves FarSign last in ABA.
        for (history, expected_before, expected_after) in [
            ([A, A, A], [Town, Town], [FarSign, Town]),
            ([A, A, B], [Town, Town], [Town, FarSign]),
            ([A, B, A], [FarSign, FarSign], [Town, FarSign]),
            ([A, B, B], [FarSign, FarSign], [FarSign, Town]),
            ([B, A, A], [FarSign, FarSign], [Town, FarSign]),
            ([B, A, B], [FarSign, FarSign], [FarSign, Town]),
            ([B, B, A], [Town, Town], [FarSign, Town]),
            ([B, B, B], [Town, Town], [Town, FarSign]),
        ] {
            let mut road = restart(&prefix);
            let cross = |road: &mut Expedition, actor| {
                let id = road.pack(actor).next_id().unwrap();
                assert_eq!(
                    road.submit(Command {
                        actor,
                        id,
                        action: Cross
                    }),
                    Ok(Effect::Progress),
                    "{history:?}"
                );
            };
            let [first, second, last] = history;
            cross(&mut road, first);
            cross(&mut road, second);
            let before = places(&road);
            cross(&mut road, last);
            let after = places(&road);
            assert_eq!(before, expected_before, "{history:?}");
            assert_eq!(after, expected_after, "{history:?}");
            match before[last as usize] {
                Town => departures[0] += 1,
                FarSign => departures[1] += 1,
                place => panic!("unexpected departure from {place:?} in {history:?}"),
            }

            let board = road.board();
            assert_eq!(board, *common_board.get_or_insert(board), "{history:?}");
            let restored = restart(&road);
            assert_eq!(restored.board(), board, "{history:?}");
            for actor in [A, B] {
                assert_eq!(
                    restored.pack(actor),
                    road.pack(actor),
                    "{history:?} {actor:?}"
                );
            }
        }
        assert_eq!(departures, [4, 4]);
    }

    #[test]
    fn final_slots_cannot_start_a_claim_that_would_strand_the_crate() {
        let mut road = at_depot(COMMANDS_PER_SEAT - 2);
        for remaining in [2, 1] {
            let id = COMMANDS_PER_SEAT - remaining;
            for action in [Pickup, PickupAt(1)] {
                assert!(road.submit(turn(id, action)).is_err());
                assert_eq!(road.revision() as u64, id);
            }
            let mut restored = restart(&road);
            assert_eq!(restored.board().repair, Repair::Seeking);
            assert!(restored.submit(turn(id, Pickup)).is_err());
            assert!(restored.submit(turn(id, Join)).is_err());
            road = restored;
        }
        for (id, action) in [Join, Ridge, Pickup, Home, Deliver].into_iter().enumerate() {
            road.submit(Command {
                actor: B,
                id: id as u64,
                action,
            })
            .unwrap();
        }
        assert_eq!(road.board().fittings(), 2);
    }

    #[test]
    fn reserved_turns_survive_stale_actions_retries_and_restart() {
        let last_pickup = COMMANDS_PER_SEAT - 3;
        let mut road = at_depot(last_pickup);
        let pickup = turn(last_pickup, PickupAt(1));
        road.submit(pickup).unwrap();
        for (offset, action) in [Home, DeliverAt(1)].into_iter().enumerate() {
            let mut restored = restart(&road);
            restored.submit(pickup).unwrap();
            let id = last_pickup + 1 + offset as u64;
            for invalid in [
                Join,
                Wait(1),
                DeliverAt(2),
                Release(2),
                if offset == 0 { Deliver } else { Home },
            ] {
                assert!(restored.submit(turn(id, invalid)).is_err());
                assert_eq!(restored.revision() as u64, id);
            }
            let mut released = restart(&restored);
            assert_eq!(released.submit(turn(id, Release(1))), Ok(Effect::Released));
            restored.submit(turn(id, action)).unwrap();
            road = restored;
        }
        assert_eq!(road.revision() as u64, COMMANDS_PER_SEAT);
        assert_eq!(road.board().fittings(), 2);
    }

    #[test]
    fn uneven_legacy_log_reserves_the_last_shared_turns() {
        let mut legacy = at_depot(2);
        for id in 0..MAX_COMMANDS - 5 {
            let _ = legacy.record(Command {
                actor: B,
                id,
                action: Join,
            });
        }
        let mut road = restart(&legacy);
        road.submit(turn(2, Pickup)).unwrap();
        assert!(road.submit(turn(3, Wait(1))).is_err());
        road.submit(turn(3, Home)).unwrap();
        let mut restored = restart(&road);
        assert!(restored.submit(turn(4, Release(2))).is_err());
        restored.submit(turn(4, Deliver)).unwrap();
        assert_eq!(restored.revision() as u64, MAX_COMMANDS);
        assert_eq!(restart(&restored).board().fittings(), 2);
    }

    #[test]
    fn reject_corrupt_or_impossible_expedition_history() {
        let mut road = Expedition::new().unwrap();
        road.submit(Command {
            actor: B,
            id: 1,
            action: Join,
        })
        .unwrap();
        let mut log = road.snapshot().unwrap().clone();
        assert!(Expedition::new().unwrap().restore(log.clone(), 1).is_err());
        log.commands.push(log.commands[0]);
        assert!(Expedition::new().unwrap().restore(log.clone(), 2).is_err());
        log.commands.pop();
        log.commands[0].actor = A;
        assert_eq!(
            Expedition::new().unwrap().restore(log, 2),
            Err("Expedition replay mismatch")
        );
    }
}
