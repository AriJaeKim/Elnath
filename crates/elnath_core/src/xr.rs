//! Local XR wire format. Only semantic actions may cross into simulation.
use crate::{INVENTORY_SLOTS, ItemKind, LotId, NpcId, RegionId};
use serde::{Deserialize, Serialize};

pub const XR_BRIDGE_SCHEMA_VERSION: u32 = 1;
pub const MAX_XR_PACKET_BYTES: usize = 4096;
/// Maximum absolute position on each local tracking axis.
pub const MAX_POSE_POSITION_METERS: f32 = 10_000.0;
const NORM_SQUARED_TOLERANCE: f32 = 1e-5;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct XrPose {
    /// Metres in local tracking space, right-handed, Y up.
    pub position: [f32; 3],
    /// Unit quaternion in XYZW order.
    pub orientation: [f32; 4],
}

impl XrPose {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self
            .position
            .iter()
            .chain(&self.orientation)
            .any(|v| !v.is_finite() || v.is_subnormal())
            || self
                .position
                .iter()
                .any(|v| v.abs() > MAX_POSE_POSITION_METERS)
        {
            return Err("Invalid XR pose");
        }
        let norm_squared = self.orientation.iter().map(|v| v * v).sum::<f32>();
        if (norm_squared - 1.0).abs() > NORM_SQUARED_TOLERANCE {
            return Err("Invalid XR orientation");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct XrPoseFrame {
    pub schema_version: u32,
    /// Client presentation clock. Never used for ordering or simulation time.
    pub timestamp_ms: u64,
    pub hmd: XrPose,
    pub left_hand: XrPose,
    pub right_hand: XrPose,
    pub left_grip: Option<f32>,
    pub right_grip: Option<f32>,
    pub left_trigger: Option<f32>,
    pub right_trigger: Option<f32>,
}

impl XrPoseFrame {
    pub fn validate(&self) -> Result<(), &'static str> {
        check_version(self.schema_version)?;
        self.hmd.validate()?;
        self.left_hand.validate()?;
        self.right_hand.validate()?;
        for value in [
            self.left_grip,
            self.right_grip,
            self.left_trigger,
            self.right_trigger,
        ]
        .into_iter()
        .flatten()
        {
            if value.is_subnormal() || !(0.0..=1.0).contains(&value) {
                return Err("Invalid XR controller scalar");
            }
        }
        Ok(())
    }
}

/// A flat, strict wire ID keeps legacy save deserializers unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum XrTarget {
    Potter,
    Resident { seed: u64, x: i32, z: i32, slot: u8 },
}

impl From<XrTarget> for NpcId {
    fn from(target: XrTarget) -> Self {
        match target {
            XrTarget::Potter => Self::Potter,
            XrTarget::Resident { seed, x, z, slot } => Self::Resident(LotId {
                region: RegionId { seed, x, z },
                slot,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum XrTurn {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum XrAction {
    /// World-space displacement in millimetres for one fixed region tick.
    Move([i16; 3]),
    /// Snap the local view without submitting a simulation tick.
    Turn(XrTurn),
    Jump,
    Gather,
    Craft(ItemKind),
    Greet(XrTarget),
    Help(XrTarget),
    Gift(XrTarget, u8),
    UseItem(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct XrSemanticIntent {
    pub schema_version: u32,
    pub actor_id: u32,
    pub sequence: u64,
    pub action: XrAction,
}

impl XrSemanticIntent {
    pub fn validate(&self) -> Result<(), &'static str> {
        check_version(self.schema_version)?;
        match self.action {
            XrAction::Gift(_, slot) | XrAction::UseItem(slot)
                if usize::from(slot) >= INVENTORY_SLOTS =>
            {
                Err("Unknown XR inventory slot")
            }
            XrAction::Craft(kind) if kind.recipe().is_none() => Err("Unknown XR recipe"),
            _ => Ok(()),
        }
    }
}

fn check_version(version: u32) -> Result<(), &'static str> {
    if version == XR_BRIDGE_SCHEMA_VERSION {
        Ok(())
    } else {
        Err("Unsupported XR schema version")
    }
}

/// Use from_json and to_json at the transport boundary. Each present part
/// carries its own version so pose-only traffic needs no actor or sequence.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct XrPacket {
    pub pose: Option<XrPoseFrame>,
    pub intent: Option<XrSemanticIntent>,
}

impl XrPacket {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.pose.is_none() && self.intent.is_none() {
            return Err("Empty XR packet");
        }
        if let Some(pose) = &self.pose {
            pose.validate()?;
        }
        if let Some(intent) = &self.intent {
            intent.validate()?;
        }
        Ok(())
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, &'static str> {
        check_size(bytes)?;
        let packet: Self = serde_json::from_slice(bytes).map_err(|_| "Invalid XR JSON")?;
        packet.validate()?;
        Ok(packet)
    }

    pub fn to_json(&self) -> Result<Vec<u8>, &'static str> {
        // Validate before serde_json can turn non-finite optional scalars into null.
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|_| "Invalid XR JSON")?;
        check_size(&bytes)?;
        Ok(bytes)
    }
}

fn check_size(bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.len() > MAX_XR_PACKET_BYTES {
        Err("Oversized XR packet")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn packet() -> XrPacket {
        let pose = XrPose {
            position: [0.0, 1.6, -1.0],
            orientation: [0.0, 0.0, 0.0, 1.0],
        };
        XrPacket {
            pose: Some(XrPoseFrame {
                schema_version: XR_BRIDGE_SCHEMA_VERSION,
                timestamp_ms: u64::MAX,
                hmd: pose,
                left_hand: pose,
                right_hand: pose,
                left_grip: Some(1.0),
                right_grip: None,
                left_trigger: Some(0.0),
                right_trigger: Some(0.5),
            }),
            intent: Some(XrSemanticIntent {
                schema_version: XR_BRIDGE_SCHEMA_VERSION,
                actor_id: 1,
                sequence: u64::MAX,
                action: XrAction::Greet(XrTarget::Resident {
                    seed: 42,
                    x: -1,
                    z: 2,
                    slot: 0,
                }),
            }),
        }
    }

    #[test]
    fn xr_round_trips_each_payload_and_bounds_input_before_parsing() {
        let both = packet();
        for p in [
            both,
            XrPacket { pose: None, ..both },
            XrPacket {
                intent: None,
                ..both
            },
        ] {
            let mut bytes = p.to_json().unwrap();
            assert_eq!(XrPacket::from_json(&bytes).unwrap(), p);
            bytes.resize(MAX_XR_PACKET_BYTES, b' ');
            assert_eq!(XrPacket::from_json(&bytes).unwrap(), p);
            bytes.push(b' ');
            assert!(XrPacket::from_json(&bytes).is_err());
        }
        assert!(XrPacket::from_json(b"{}").is_err());
    }

    #[test]
    fn xr_rejects_unknown_fields_and_each_unsupported_version() {
        for path in [
            "",
            "/pose",
            "/pose/hmd",
            "/intent",
            "/intent/action/Greet/Resident",
        ] {
            let mut value = json!(packet());
            value.pointer_mut(path).unwrap()["extra"] = json!(1);
            assert!(
                XrPacket::from_json(&serde_json::to_vec(&value).unwrap()).is_err(),
                "{path}"
            );
        }
        for key in ["intent", "pose"] {
            let mut value = json!(packet());
            for version in [0, 2] {
                value[key]["schema_version"] = json!(version);
                assert!(XrPacket::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
            }
            value[key].as_object_mut().unwrap().remove("schema_version");
            assert!(XrPacket::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
        }
    }

    fn rejected_in_both_directions(p: XrPacket) {
        assert!(p.to_json().is_err());
        // Encode directly to exercise the decoder independently.
        assert!(XrPacket::from_json(&serde_json::to_vec(&p).unwrap()).is_err());
    }

    #[test]
    fn xr_rejects_subnormal_tracking_in_both_directions() {
        let tiny = f32::from_bits(1);
        let mut p = packet();
        p.pose.as_mut().unwrap().left_hand.position[2] = -tiny;
        rejected_in_both_directions(p);
        let mut p = packet();
        p.pose.as_mut().unwrap().hmd.orientation = [tiny, 0.0, 0.0, 1.0];
        rejected_in_both_directions(p);
        let mut p = packet();
        p.pose.as_mut().unwrap().right_trigger = Some(tiny);
        rejected_in_both_directions(p);
    }

    #[test]
    fn xr_bounds_each_tracking_axis_in_metres() {
        let mut p = packet();
        let limit = MAX_POSE_POSITION_METERS;
        p.pose.as_mut().unwrap().hmd.position = [-limit, limit, 0.0];
        assert_eq!(XrPacket::from_json(&p.to_json().unwrap()).unwrap(), p);
        for value in [limit + 1.0, -limit - 1.0, 3.4e38] {
            p.pose.as_mut().unwrap().right_hand.position[1] = value;
            rejected_in_both_directions(p);
        }
    }

    #[test]
    fn xr_rejects_nonfinite_tracking_and_invalid_controller_values() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut p = packet();
            p.pose.as_mut().unwrap().left_hand.position[0] = bad;
            assert!(p.to_json().is_err());
            let mut p = packet();
            p.pose.as_mut().unwrap().right_hand.orientation[1] = bad;
            assert!(p.to_json().is_err());
        }
        for bad in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
            let mut p = packet();
            p.pose.as_mut().unwrap().right_trigger = Some(bad);
            assert!(p.to_json().is_err());
        }
        for bad in [[0.0; 4], [0.0, 0.0, 0.0, 1.01]] {
            let mut p = packet();
            p.pose.as_mut().unwrap().hmd.orientation = bad;
            rejected_in_both_directions(p);
        }
    }

    #[test]
    fn xr_rejects_invalid_slot_and_raw_material_recipe() {
        for action in [
            XrAction::UseItem(INVENTORY_SLOTS as u8),
            XrAction::Craft(ItemKind::Clay),
        ] {
            let mut p = packet();
            p.intent.as_mut().unwrap().action = action;
            assert!(p.to_json().is_err());
        }
    }
}
