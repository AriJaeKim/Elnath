//! The zone's one flooded-road fixture. Replay the same bounded commands as
//! the terminal to recover claims, potter memory and actor-scoped replies.
use crate::{
    Actor, Command, Game, Inspection, Outcome, Place, Repair, digest, journal::MAX_COMMANDS,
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
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Log {
    commands: Vec<Command>,
    digest: String,
}

pub(crate) struct Expedition {
    game: Game,
    log: Log,
}

impl Expedition {
    pub fn new() -> Result<Self, &'static str> {
        let game = Game::new()?;
        let digest = digest(game.map()).map_err(|_| "Invalid valley map")?;
        Ok(Self {
            game,
            log: Log {
                commands: Vec::new(),
                digest,
            },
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
        }
    }

    pub fn revision(&self) -> usize {
        self.log.commands.len()
    }

    pub fn snapshot(&self) -> Option<Log> {
        (self.revision() != 0).then(|| self.log.clone())
    }

    pub fn submit(&mut self, command: Command) -> Outcome {
        if let Some(reply) = self.game.retry(command) {
            return reply;
        }
        if self.revision() as u64 >= MAX_COMMANDS {
            return Err("Expedition journal full");
        }
        let reply = self.game.submit(command);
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
            let _ = self.submit(command);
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
    use crate::{Actor::*, Effect, Intent::*};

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
        let mut restored = Expedition::new().unwrap();
        restored.restore(road.snapshot().unwrap(), 2).unwrap();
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
        let valley = restored.game.valley();
        assert_eq!(valley.potter().memories.len(), 1);
        for slot in 0..2 {
            assert_eq!(valley.potter_routine.people[&slot].favours, 1);
        }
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
        let mut log = road.snapshot().unwrap();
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
