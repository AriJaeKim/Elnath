//! One operation per actor on the same fixture. Only the commit log survives
//! restart. Both actors deliberately use the same numeric operation ID.
use elnath_sim::{
    Actor::{self, A, B},
    Command, Effect, Game,
    Intent::{self, *},
    Memory, Outcome, Repair, digest,
};
use std::collections::VecDeque;

const OPERATION_ID: u64 = 5;

#[derive(Clone, Copy, Debug)]
enum Race {
    GatherCache,
    CraftSeal,
    ClaimCrate,
    RepairBridge(Actor),
}

impl Race {
    fn start(self) -> Game {
        let mut game = Game::new().unwrap();
        for actor in [A, B] {
            game.submit(Command {
                actor,
                id: 1,
                action: Join,
            })
            .unwrap();
        }
        for actor in [A, B] {
            let setup: &[Intent] = match self {
                Self::GatherCache => &[],
                Self::CraftSeal => &[Cache],
                Self::ClaimCrate => &[Ridge],
                Self::RepairBridge(owner) if actor == owner => &[Ridge, Pickup, Home],
                Self::RepairBridge(_) => &[],
            };
            for (i, &action) in setup.iter().enumerate() {
                game.submit(Command {
                    actor,
                    id: i as u64 + 2,
                    action,
                })
                .unwrap();
            }
        }
        game
    }

    fn command(self, actor: Actor) -> Command {
        let action = match self {
            Self::GatherCache => Cache,
            Self::CraftSeal => Craft,
            Self::ClaimCrate => Pickup,
            Self::RepairBridge(_) => Deliver,
        };
        Command {
            actor,
            id: OPERATION_ID,
            action,
        }
    }

    fn valid(self, game: &Game, log: &[(Actor, Outcome)]) -> bool {
        let valley = game.valley();
        let favours = |actor: Actor| {
            valley
                .potter_routine
                .people
                .get(&(actor as usize))
                .map_or(0, |person| person.favours)
        };
        let first = log[0].0;
        if let Self::RepairBridge(owner) = self {
            let repaired = log.iter().any(|&(actor, _)| actor == owner);
            if !repaired {
                return valley.carrier() == Some(owner)
                    && log[0].1.is_err()
                    && favours(A) + favours(B) == 0
                    && valley.potter().memories.is_empty();
            }
            let Repair::Open(receipt) = valley.repair else {
                return false;
            };
            // Deliver after the repair reads the existing receipt, even for the loser.
            return receipt.carrier == owner
                && receipt.maker.is_none()
                && receipt.tick == valley.tick
                && favours(owner) == 1
                && favours(owner.other()) == 0
                && valley.potter().memories == [Memory::WitnessedDelivery(receipt)]
                && log.iter().enumerate().all(|(i, &(actor, reply))| {
                    if i == 0 && actor != owner {
                        reply.is_err()
                    } else {
                        reply == Ok(Effect::Repaired(receipt))
                    }
                });
        }
        if favours(A) + favours(B) != 0 || !valley.potter().memories.is_empty() {
            return false;
        }
        if matches!(self, Self::ClaimCrate) {
            return valley.carrier() == Some(first)
                && log[0].1 == Ok(Effect::Progress)
                && log.iter().skip(1).all(|(_, reply)| reply.is_err());
        }
        valley.repair == Repair::Seeking
            && [A, B].into_iter().all(|actor| {
                let applied = log.contains(&(actor, Ok(Effect::Progress)));
                let p = valley.player(actor);
                match self {
                    Self::GatherCache => {
                        p.claimed == applied && p.ingredients == applied && p.seal.is_none()
                    }
                    Self::CraftSeal => {
                        p.claimed && p.ingredients != applied && p.seal == applied.then_some(actor)
                    }
                    _ => unreachable!(),
                }
            })
            && log.iter().all(|(_, reply)| reply.is_ok())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Ready,
    Pending,
    Lost,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Commit(Actor),
    Reply(Actor),
    Crash,
    Retry(Actor),
}

#[derive(Clone, PartialEq, Eq)]
struct State {
    clients: [Phase; 2],
    // Ordered durable commands (actor determines the command), with expected replies.
    log: Vec<(Actor, Outcome)>,
    digest: String,
}

fn fingerprint(game: &Game) -> String {
    // The v1 valley hash skips the reconstructed routine. Include it to catch double credit.
    digest(&(game.valley(), &game.valley().potter_routine)).unwrap()
}

impl State {
    fn actions(&self) -> Vec<Action> {
        let mut actions = Vec::new();
        for actor in [A, B] {
            match self.clients[actor as usize] {
                Phase::Ready => actions.push(Action::Commit(actor)),
                Phase::Pending => actions.push(Action::Reply(actor)),
                Phase::Lost => actions.push(Action::Retry(actor)),
                Phase::Done => {}
            }
        }
        if self.clients.contains(&Phase::Pending) {
            actions.push(Action::Crash);
        }
        actions
    }

    fn step(&mut self, race: Race, action: Action, inject_fault: bool) -> Result<(), &'static str> {
        let actor = match action {
            Action::Reply(actor) => {
                self.clients[actor as usize] = Phase::Done;
                return Ok(());
            }
            Action::Crash => {
                for phase in &mut self.clients {
                    if *phase == Phase::Pending {
                        *phase = Phase::Lost;
                    }
                }
                return Ok(());
            }
            Action::Commit(actor) | Action::Retry(actor) => actor,
        };
        // Rebuild each branch from committed commands only, never from the reply cache.
        let mut game = race.start();
        for &(who, expected) in &self.log {
            if game.submit(race.command(who)) != expected {
                return Err("replay changed outcome");
            }
        }
        if fingerprint(&game) != self.digest {
            return Err("replay changed state");
        }
        let command = race.command(actor);
        if matches!(action, Action::Commit(_)) {
            if game.retry(command).is_some() {
                return Err("operation key collision");
            }
            let already_open = matches!(game.valley().repair, Repair::Open(_));
            let outcome = game.submit(command);
            let after = fingerprint(&game);
            if (outcome.is_err() || already_open) && after != self.digest {
                return Err("refusal or receipt lookup mutated state");
            }
            self.log.push((actor, outcome));
            self.digest = after;
        } else {
            let expected = self.log.iter().find(|(who, _)| *who == actor).unwrap().1;
            if game.retry(command) != Some(expected) || game.submit(command) != expected {
                return Err("retry changed outcome");
            }
            if inject_fault {
                game.submit(Command {
                    id: OPERATION_ID + 1,
                    action: Wait(1),
                    actor,
                })
                .unwrap();
            }
        }
        // A different payload must conflict without replacing either actor's receipt.
        if game.submit(Command {
            action: Wait(1),
            ..command
        }) != Err("Operation ID already used for a different action")
            || self
                .log
                .iter()
                .any(|&(who, reply)| game.retry(race.command(who)) != Some(reply))
        {
            return Err("operation binding changed");
        }
        if fingerprint(&game) != self.digest {
            return Err("duplicate mutation");
        }
        if !race.valid(&game, &self.log) {
            return Err("ownership, inventory or credit");
        }
        self.clients[actor as usize] = Phase::Pending;
        Ok(())
    }
}

fn explore(race: Race, inject_fault: bool) -> Result<usize, String> {
    let start = State {
        clients: [Phase::Ready; 2],
        log: vec![],
        digest: fingerprint(&race.start()),
    };
    let mut seen = vec![start.clone()];
    let mut queue = VecDeque::from([(start, vec![])]);
    while let Some((state, trace)) = queue.pop_front() {
        for action in state.actions() {
            let mut next = state.clone();
            let mut path = trace.clone();
            path.push(action);
            // Check even edges back to a visited state (repeated crash/retry).
            if let Err(reason) = next.step(race, action, inject_fault) {
                return Err(format!("{race:?} #{OPERATION_ID} {path:?}: {reason}"));
            }
            if !seen.contains(&next) {
                seen.push(next.clone());
                queue.push_back((next, path));
            }
        }
    }
    Ok(seen.len())
}

#[test]
fn two_actor_commit_crash_and_retry() {
    use Race::*;
    for race in [
        GatherCache,
        CraftSeal,
        ClaimCrate,
        RepairBridge(A),
        RepairBridge(B),
    ] {
        // Empty, one committed (two actors x three phases), or both (two orders x 3²).
        assert_eq!(explore(race, false).unwrap(), 1 + 2 * 3 + 2 * 9, "{race:?}");
    }
}

#[test]
fn shortest_counterexample_for_mutating_retry() {
    assert_eq!(
        explore(Race::GatherCache, true).unwrap_err(),
        "GatherCache #5 [Commit(A), Crash, Retry(A)]: duplicate mutation"
    );
}
