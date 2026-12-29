//! Rhubarb JSON sidecar. Only the local audio playhead determines the pose.
use super::{SILENT, Weights};
use serde_json::Value;
use std::io::{self, Read};
use std::time::Duration;

const MAX_BYTES: usize = 1 << 20;
const MAX_CUES: usize = 8192;
const FADE_S: f64 = 0.035;

pub struct CueTrack {
    pub duration: Duration,
    cues: Vec<Cue>,
}

struct Cue {
    start: f64,
    end: f64,
    pose: Weights,
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("voice cues: {reason}"))
}

fn seconds(value: &Value) -> io::Result<f64> {
    value
        .as_f64()
        .filter(|t| t.is_finite() && *t >= 0.)
        .ok_or_else(|| invalid("expected finite non-negative seconds"))
}

// VRM order: aa, ih, ou, ee, oh. Approximate consonants with smaller
// apertures. A (pressed lips) and X (rest) both close the vowel channels.
fn pose(symbol: &str) -> io::Result<Weights> {
    Ok(match symbol {
        "A" | "X" => SILENT,
        "B" => [0., 0.25, 0., 0.15, 0.],
        "C" => [0.2, 0.15, 0., 0.55, 0.],
        "D" => [1., 0., 0., 0., 0.],
        "E" => [0., 0., 0., 0., 0.9],
        "F" => [0., 0., 0.95, 0., 0.],
        "G" => [0., 0.15, 0., 0., 0.],
        "H" => [0.35, 0.4, 0., 0., 0.],
        _ => return Err(invalid("expected mouth cue A through H or X")),
    })
}

impl CueTrack {
    pub fn read(input: impl Read) -> io::Result<Self> {
        let mut bytes = Vec::new();
        input.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_BYTES {
            return Err(invalid("JSON exceeds 1 MiB"));
        }
        let data: Value = serde_json::from_slice(&bytes).map_err(|e| invalid(&e.to_string()))?;
        let metadata = &data["metadata"];
        let duration = seconds(&metadata["duration"])?;
        if metadata
            .get("soundFile")
            .is_some_and(|path| !path.is_string())
        {
            return Err(invalid("expected a string soundFile"));
        }
        let cues = data["mouthCues"]
            .as_array()
            .ok_or_else(|| invalid("expected mouthCues array"))?;
        if cues.len() > MAX_CUES {
            return Err(invalid("too many mouth cues"));
        }
        let mut track = Vec::with_capacity(cues.len());
        let mut previous_end = 0.;
        for cue in cues {
            let start = seconds(&cue["start"])?;
            let end = seconds(&cue["end"])?;
            if start < previous_end || end < start || end > duration {
                return Err(invalid("unordered, overlapping or out-of-duration cue"));
            }
            let pose = pose(cue["value"].as_str().unwrap_or_default())?;
            if end > start {
                track.push(Cue { start, end, pose });
            }
            previous_end = end;
        }
        Ok(Self {
            duration: Duration::try_from_secs_f64(duration)
                .map_err(|_| invalid("duration out of range"))?,
            cues: track,
        })
    }

    // Gaps before the final cue are authored silence. After it, let PCM drive.
    pub fn has_remaining(&self, time_s: f64) -> bool {
        self.cues.last().is_some_and(|cue| time_s < cue.end)
    }

    pub fn at(&self, time_s: f64) -> Weights {
        if !time_s.is_finite() {
            return SILENT;
        }
        let i = self.cues.partition_point(|cue| cue.end <= time_s);
        let Some(cue) = self.cues.get(i).filter(|cue| cue.start <= time_s) else {
            return SILENT;
        };
        // Limit each ramp to half the cue so even short cues reach their pose.
        // Contiguous cues meet at their midpoint blend. Gaps meet silence.
        let fade = FADE_S.min((cue.end - cue.start) * 0.5);
        let (distance, neighbor) = if time_s - cue.start < fade {
            (
                time_s - cue.start,
                self.cues[..i].last().filter(|p| p.end == cue.start),
            )
        } else if cue.end - time_s < fade {
            (
                cue.end - time_s,
                self.cues.get(i + 1).filter(|n| n.start == cue.end),
            )
        } else {
            return cue.pose;
        };
        let x = distance / fade;
        let amount =
            (1. - x * x * (3. - 2. * x)).clamp(0., 1.) * if neighbor.is_some() { 0.5 } else { 1. };
        let other = neighbor.map_or(SILENT, |n| n.pose);
        std::array::from_fn(|j| {
            (f64::from(cue.pose[j]) * (1. - amount) + f64::from(other[j]) * amount) as f32
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_length_rest_cannot_extend_cue_control() {
        let zero = CueTrack::read(
            &br#"{"metadata":{"duration":1},"mouthCues":[{"start":0.5,"end":0.5625,"value":"D"},{"start":0.875,"end":0.875,"value":"X"}]}"#[..],
        )
        .unwrap();
        let sustained = CueTrack::read(
            &br#"{"metadata":{"duration":1},"mouthCues":[{"start":0.5,"end":0.5625,"value":"D"},{"start":0.875,"end":0.9375,"value":"X"}]}"#[..],
        )
        .unwrap();

        for (t, zero_remaining, sustained_remaining, aa) in [
            (0.5, true, true, 0.),
            (0.515625, true, true, 0.5),
            (0.53125, true, true, 1.),
            (0.546875, true, true, 0.5),
            (0.5625, false, true, 0.),
            (0.75, false, true, 0.),
            (0.875, false, true, 0.),
            (0.90625, false, true, 0.),
            (0.9375, false, false, 0.),
        ] {
            let expected = [aa, 0., 0., 0., 0.];
            assert_eq!(zero.has_remaining(t), zero_remaining, "zero at {t}");
            assert_eq!(
                sustained.has_remaining(t),
                sustained_remaining,
                "sustained at {t}"
            );
            assert_eq!(zero.at(t), expected, "zero at {t}");
            assert_eq!(sustained.at(t), expected, "sustained at {t}");
        }
    }

    fn parse(cues: &str) -> io::Result<CueTrack> {
        CueTrack::read(
            format!(r#"{{"metadata":{{"duration":1}},"mouthCues":[{cues}]}}"#).as_bytes(),
        )
    }

    #[test]
    fn cue_envelopes_meet_and_seek_without_history() {
        let track = parse(
            r#"
            {"start":0,"end":0.2,"value":"D"},
            {"start":0.2,"end":0.22,"value":"F"},
            {"start":0.22,"end":0.22,"value":"B"},
            {"start":0.4,"end":0.9,"value":"X"}"#,
        )
        .unwrap();
        let boundary = track.at(0.2);
        assert_eq!(boundary, [0.5, 0., 0.475, 0., 0.]);
        for t in [0.199999, 0.200001] {
            for (value, expected) in track.at(t).into_iter().zip(boundary) {
                assert!((value - expected).abs() < 1e-6);
            }
        }
        assert_eq!(track.at(0.21), pose("F").unwrap());
        assert_eq!(track.at(0.1), pose("D").unwrap());
        assert!((track.at(0.0175)[0] - 0.5).abs() < 1e-6);
        for t in [-1., 0., 0.22, 0.3, 0.5, 1., f64::NAN, f64::INFINITY] {
            assert_eq!(track.at(t), SILENT);
        }
        assert_eq!(track.at(0.2), boundary);
        assert_eq!(parse("").unwrap().at(0.1), SILENT);
    }

    #[test]
    fn each_rhubarb_shape_has_one_vrm_pose() {
        // VRM order: aa, ih, ou, ee, oh.
        for (symbol, weights) in [
            ("A", [0.; 5]),
            ("B", [0., 0.25, 0., 0.15, 0.]),
            ("C", [0.2, 0.15, 0., 0.55, 0.]),
            ("D", [1., 0., 0., 0., 0.]),
            ("E", [0., 0., 0., 0., 0.9]),
            ("F", [0., 0., 0.95, 0., 0.]),
            ("G", [0., 0.15, 0., 0., 0.]),
            ("H", [0.35, 0.4, 0., 0., 0.]),
            ("X", [0.; 5]),
        ] {
            let track = parse(&format!(r#"{{"start":0.1,"end":0.3,"value":"{symbol}"}}"#));
            assert_eq!(track.unwrap().at(0.2), weights, "{symbol}");
        }
        for other in ["", "a", "I", "AA", " A"] {
            let cue = format!(r#"{{"start":0,"end":1,"value":"{other}"}}"#);
            assert!(parse(&cue).is_err(), "{other:?}");
        }
    }

    #[test]
    fn command_line_output_plays_without_jumps() {
        // The layout Rhubarb writes with `-f json`, including its two decimals.
        let track = CueTrack::read(
            r#"{
  "metadata": {
    "soundFile": "C:\\voice\\line.wav",
    "duration": 1.27
  },
  "mouthCues": [
    { "start": 0.00, "end": 0.05, "value": "X" },
    { "start": 0.05, "end": 0.27, "value": "D" },
    { "start": 0.27, "end": 0.31, "value": "A" },
    { "start": 0.31, "end": 0.43, "value": "F" },
    { "start": 0.43, "end": 0.47, "value": "D" },
    { "start": 0.47, "end": 0.56, "value": "B" },
    { "start": 0.56, "end": 1.00, "value": "E" },
    { "start": 1.00, "end": 1.27, "value": "X" }
  ]
}"#
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(track.duration, Duration::from_millis(1270));
        assert_eq!(track.at(0.16), pose("D").unwrap());
        assert_eq!(track.at(0.29), SILENT);
        assert_eq!(track.at(0.37), pose("F").unwrap());
        assert_eq!(track.at(0.8), pose("E").unwrap());
        // Smoothstep peaks at 1.5 / ramp. The shortest ramp here is 20 ms, and
        // touching cues cover half their difference on each side.
        let limit = 1.5 / 20. * 0.5 + 1e-4;
        let mut last = track.at(0.);
        for ms in 1..=1270 {
            let next = track.at(f64::from(ms) / 1000.);
            for (a, b) in last.into_iter().zip(next) {
                assert!((a - b).abs() <= limit, "{ms} ms: {a} to {b}");
            }
            last = next;
        }
        assert_eq!(last, SILENT);
    }

    #[test]
    fn all_shapes_stay_in_vowel_budget() {
        let mut seen = [false; 5];
        for symbol in ["A", "B", "C", "D", "E", "F", "G", "H", "X"] {
            let track = parse(&format!(r#"{{"start":0,"end":0.1,"value":"{symbol}"}},{{"start":0.1,"end":0.2,"value":"D"}}"#)).unwrap();
            assert_eq!(track.at(0.05) == SILENT, matches!(symbol, "A" | "X"));
            for ms in 0..=200 {
                let w = track.at(f64::from(ms) / 1000.);
                assert!(w.iter().sum::<f32>() <= 1.);
                for (active, value) in seen.iter_mut().zip(w) {
                    assert!((0.0..=1.).contains(&value));
                    *active |= value > 0.;
                }
            }
        }
        assert_eq!(seen, [true; 5]);
    }

    #[test]
    fn invalid_or_excessive_tracks_fail_closed() {
        for bad in [
            r#"{"start":-1,"end":0,"value":"D"}"#,
            r#"{"start":1e400,"end":1,"value":"A"}"#,
            r#"{"start":0,"end":NaN,"value":"A"}"#,
            r#"{"start":1,"end":0,"value":"A"}"#,
            r#"{"start":0,"end":2,"value":"A"}"#,
            r#"{"start":0,"end":0,"value":"Z"}"#,
            r#"{"start":0,"end":1,"value":true}"#,
            r#"{"start":0,"end":0.5,"value":"A"},{"start":0.4,"end":1,"value":"X"}"#,
            r#"{"start":0.5,"end":0.6,"value":"A"},{"start":0.1,"end":0.2,"value":"X"}"#,
            r#"{"start":"0","end":1,"value":"A"}"#,
            r#"{"start":0,"value":"A"}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(CueTrack::read(r#"{"mouthCues":[]}"#.as_bytes()).is_err());
        assert!(CueTrack::read(io::repeat(b' ')).is_err());
        let cue = r#"{"start":0,"end":0,"value":"X"}"#;
        assert!(parse(&vec![cue; MAX_CUES].join(",")).is_ok());
        assert!(parse(&vec![cue; MAX_CUES + 1].join(",")).is_err());
    }
}
