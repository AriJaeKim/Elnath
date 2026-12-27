//! Camera shake after Squirrel Eiserloh's trauma model: contacts add trauma,
//! trauma fades at a steady rate and the camera turns by trauma squared times
//! smooth noise. Pure math for front ends. The simulation never reads it, and it
//! never enters a save, a digest or a replay.
//!
//! It only rotates. Moving the eye could push it through a wall.

/// Trauma lost each second, so full trauma fades in five eighths of a second.
pub const TRAUMA_DECAY_PER_S: f32 = 1.6;
/// The farthest turn in radians at full trauma: yaw, pitch, roll.
pub const MAX_TURN_RAD: [f32; 3] = [0.021, 0.021, 0.026];
/// Noise lattice points each second.
const NOISE_HZ: f32 = 18.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraShake {
    trauma: f32,
    /// Seconds since the camera was last still.
    seconds: f32,
}

impl CameraShake {
    /// `0..=1`.
    pub fn trauma(&self) -> f32 {
        self.trauma
    }

    /// Trauma squared: small knocks stay subtle and large ones do not.
    pub fn intensity(&self) -> f32 {
        self.trauma * self.trauma
    }

    /// Add one contact. Trauma stops at 1. Anything but a positive amount is
    /// ignored.
    pub fn add_trauma(&mut self, amount: f32) {
        if amount > 0.0 {
            self.trauma = (self.trauma + amount).min(1.0);
        }
    }

    /// Let `seconds` pass. Anything but a positive finite time is ignored.
    pub fn advance(&mut self, seconds: f32) {
        if !(seconds > 0.0 && seconds.is_finite()) {
            return;
        }
        self.trauma -= TRAUMA_DECAY_PER_S * seconds;
        self.seconds += seconds;
        if self.trauma <= 0.0 {
            // The clock starts over, so it never grows past its precision.
            *self = Self::default();
        }
    }

    /// Yaw, pitch and roll in radians to turn the camera by. Exactly zero at
    /// rest, and never past [`MAX_TURN_RAD`].
    pub fn turn(&self) -> [f32; 3] {
        let intensity = self.intensity();
        if intensity == 0.0 {
            return [0.0; 3];
        }
        std::array::from_fn(|axis| {
            MAX_TURN_RAD[axis] * intensity * noise(axis as u32, self.seconds * NOISE_HZ)
        })
    }
}

/// Value noise in `-1..=1`, the same on every run.
fn noise(axis: u32, at: f32) -> f32 {
    let cell = at.floor();
    let t = at - cell;
    let [from, to] = [0, 1].map(|step| lattice(axis, (cell as u32).wrapping_add(step)));
    from + (to - from) * (t * t * (3.0 - 2.0 * t))
}

fn lattice(axis: u32, cell: u32) -> f32 {
    let mut hash = (cell ^ axis.wrapping_mul(0x9e37_79b9)).wrapping_mul(0x85eb_ca6b);
    hash = (hash ^ (hash >> 13)).wrapping_mul(0xc2b2_ae35);
    hash ^= hash >> 16;
    (hash >> 8) as f32 / 0x007f_ffff as f32 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME_S: f32 = 1.0 / 60.0;

    #[test]
    fn trauma_adds_up_to_one_and_refuses_nonsense() {
        let mut shake = CameraShake::default();
        for amount in [0.0, -1.0, f32::NAN, f32::NEG_INFINITY] {
            shake.add_trauma(amount);
            assert_eq!(shake, CameraShake::default(), "{amount}");
        }
        shake.add_trauma(0.4);
        shake.add_trauma(0.4);
        assert!((shake.trauma() - 0.8).abs() < 1e-6);
        shake.add_trauma(0.4);
        assert_eq!(shake.trauma(), 1.0);
        shake.add_trauma(f32::INFINITY);
        assert_eq!(shake.trauma(), 1.0);
        let before = shake;
        for seconds in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            shake.advance(seconds);
            assert_eq!(shake, before, "{seconds}");
        }
    }

    #[test]
    fn trauma_fades_steadily_and_ends_exactly_at_rest() {
        let mut shake = CameraShake::default();
        shake.add_trauma(1.0);
        shake.advance(0.25);
        assert!((shake.trauma() - 0.6).abs() < 1e-6);
        // Half the trauma is a quarter of the shake.
        let mut half = CameraShake::default();
        half.add_trauma(0.5);
        assert_eq!(half.intensity(), 0.25);
        let mut frames = 0;
        while shake.trauma() > 0.0 {
            let before = shake.trauma();
            shake.advance(FRAME_S);
            assert!(shake.trauma() < before);
            frames += 1;
        }
        assert_eq!(frames, 23);
        assert_eq!(shake, CameraShake::default());
        assert_eq!(shake.turn(), [0.0; 3]);
        // One very long frame does the same.
        shake.add_trauma(1.0);
        shake.advance(1e30);
        assert_eq!(shake, CameraShake::default());
    }

    #[test]
    fn turns_scale_with_trauma_squared_within_their_limits_and_repeat() {
        let run = |trauma: f32| -> Vec<[f32; 3]> {
            let mut shake = CameraShake::default();
            (0..600)
                .map(|_| {
                    // Topped up every frame, so only the noise moves.
                    shake.add_trauma(trauma - shake.trauma());
                    let turn = shake.turn();
                    shake.advance(FRAME_S);
                    turn
                })
                .collect()
        };
        let (full, half) = (run(1.0), run(0.5));
        assert_eq!(full, run(1.0));
        let mut widest = [0.0_f32; 3];
        for (full, half) in full.iter().zip(&half) {
            for axis in 0..3 {
                assert!(full[axis].abs() <= MAX_TURN_RAD[axis]);
                assert!((full[axis] * 0.25 - half[axis]).abs() < 1e-6);
                widest[axis] = widest[axis].max(full[axis].abs());
            }
        }
        for axis in 0..3 {
            assert!(widest[axis] > 0.6 * MAX_TURN_RAD[axis], "{widest:?}");
        }
        // The axes move apart, and no frame jumps across the whole range.
        assert!(full.iter().any(|turn| turn[0] * turn[1] < 0.0));
        for pair in full.windows(2) {
            for axis in 0..3 {
                assert!((pair[1][axis] - pair[0][axis]).abs() < MAX_TURN_RAD[axis]);
            }
        }
    }
}
