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
    turn: Option<(usize, XrTurn)>,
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
            turn: None,
        })
    }

    /// Latest accepted local tracking sample. Intent-only packets leave it intact.
    pub fn latest_pose(&self) -> Option<&XrPoseFrame> {
        self.latest_pose.as_ref()
    }

    /// Snap turn for the most recently accepted packet, for the view only.
    pub fn turn(&self) -> Option<(usize, XrTurn)> {
        self.turn
    }

    /// Submit one actor's input to the caller's existing fixed-tick path.
    /// A multi-actor caller collects inputs by slot before stepping the world.
    /// Pose-only packets never invoke submit. A rejection leaves the sequence
    /// and presentation state unchanged, allowing a corrected retry.
    pub fn accept<T>(
        &mut self,
        packet: XrPacket,
        submit: impl FnOnce(usize, RegionIntent) -> Result<T, &'static str>,
    ) -> Result<Option<T>, &'static str> {
        packet.validate()?;
        let mut turn = None;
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
                    RegionIntent::Move(delta)
                }
                XrAction::Turn(direction) => {
                    // Region actors have no authoritative facing. Turning in
                    // place spends the same idle tick as a desktop camera turn.
                    turn = Some((actor, direction));
                    RegionIntent::Move([0; 3])
                }
                XrAction::Jump => RegionIntent::Move([0, MM_PER_TICK as i16, 0]),
                XrAction::Gather => RegionIntent::Gather,
                XrAction::Craft(kind) => RegionIntent::Craft(kind),
                XrAction::Greet(id) => RegionIntent::Greet(id.into()),
                XrAction::Help(id) => RegionIntent::Help(id.into()),
                XrAction::Gift(id, slot) => RegionIntent::Gift(id.into(), slot.into()),
                XrAction::UseItem(slot) => RegionIntent::UseItem(slot.into()),
            };
            let result = submit(actor, input)?;
            *last = Some(intent.sequence);
            Some(result)
        } else {
            None
        };
        if let Some(pose) = packet.pose {
            self.latest_pose = Some(pose);
        }
        self.turn = turn;
        Ok(result)
    }
}
