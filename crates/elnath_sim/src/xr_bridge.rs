//! Session-local XR input adapter. No device clock, tracking state or
//! sequence number is part of an authoritative frame or save.
use crate::{
    MM_PER_TICK, RegionIntent, XrAction, XrPacket, XrPoseFrame, XrTurn, simulation::MAX_ACTORS,
    terrain::validate_move,
};

#[derive(Debug, PartialEq)]
pub struct XrIntentBridge {
    last_sequence: Vec<Option<u64>>,
    latest_pose: Option<XrPoseFrame>,
    pending_turns: Vec<Option<XrTurn>>,
}

impl XrIntentBridge {
    /// Bind actor slots to the current session, independently of packet data.
    pub fn new(actors: usize) -> Result<Self, &'static str> {
        if actors > MAX_ACTORS {
            return Err("Too many XR actors");
        }
        Ok(Self {
            last_sequence: vec![None; actors],
            latest_pose: None,
            pending_turns: vec![None; actors],
        })
    }

    /// Latest accepted local tracking sample. Intent-only packets leave it intact.
    pub fn latest_pose(&self) -> Option<&XrPoseFrame> {
        self.latest_pose.as_ref()
    }

    /// Consume this actor's latest pending snap turn once. Only another turn
    /// from the same actor can replace it before the view reads it.
    pub fn take_turn(&mut self, actor: usize) -> Option<XrTurn> {
        self.pending_turns.get_mut(actor)?.take()
    }

    /// Submit one actor's input to the caller's existing fixed-tick path.
    /// A multi-actor caller collects inputs by slot before stepping the world.
    /// Pose-only packets and turns return Ok(None) without invoking submit.
    /// Turns still consume a sequence. Accepting u64::MAX intentionally locks
    /// that actor's sequence until a new session creates a fresh bridge.
    /// A rejection leaves sequence and presentation state unchanged.
    pub fn accept<T>(
        &mut self,
        packet: XrPacket,
        submit: impl FnOnce(usize, RegionIntent) -> Result<T, &'static str>,
    ) -> Result<Option<T>, &'static str> {
        packet.validate()?;
        let result = if let Some(intent) = packet.intent {
            let actor = intent.actor_id as usize;
            let last = self
                .last_sequence
                .get_mut(actor)
                .ok_or("Unknown XR actor")?;
            if last.is_some_and(|seq| intent.sequence <= seq) {
                return Err("Duplicate or stale XR sequence");
            }
            let input = match intent.action {
                XrAction::Move(delta) => {
                    validate_move(delta, MM_PER_TICK)?;
                    Some(RegionIntent::Move(delta))
                }
                XrAction::Turn(direction) => {
                    self.pending_turns[actor] = Some(direction);
                    None
                }
                XrAction::Jump => Some(RegionIntent::Move([0, MM_PER_TICK as i16, 0])),
                XrAction::Gather => Some(RegionIntent::Gather),
                XrAction::Craft(kind) => Some(RegionIntent::Craft(kind)),
                XrAction::Greet(id) => Some(RegionIntent::Greet(id.into())),
                XrAction::Help(id) => Some(RegionIntent::Help(id.into())),
                XrAction::Gift(id, slot) => Some(RegionIntent::Gift(id.into(), slot.into())),
                XrAction::UseItem(slot) => Some(RegionIntent::UseItem(slot.into())),
            };
            let result = input.map(|input| submit(actor, input)).transpose()?;
            *last = Some(intent.sequence);
            result
        } else {
            None
        };
        if let Some(pose) = packet.pose {
            self.latest_pose = Some(pose);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xr_rejects_too_many_actors() {
        assert!(XrIntentBridge::new(MAX_ACTORS + 1).is_err());
    }
}
