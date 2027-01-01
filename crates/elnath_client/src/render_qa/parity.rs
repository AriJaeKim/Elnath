//! Zero-pixel geometry parity between a Beauty and a Clay capture of one frozen
//! camera and pose. It compares coverage, surface IDs and linear depth, never
//! shaded color. Color is read only to prove that the Clay capture is neutral.
//!
//! Adapted from the idea of the Beauty/Clay check in `tuzuminami/symplect3d`
//! 0.4.0. No code comes from it.

use image::RgbImage;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Depths are compared in bins this deep.
const BIN_M: f64 = 1e-4;
/// How far red and blue may sit from green on a covered Clay pixel.
const NEUTRAL_TOLERANCE: u8 = 0;
/// Least share of the covered pixels that the Clay image must draw. Black is
/// neutral, so a blank image would pass without this. It is low because shader
/// soft tissue and edge smoothing move the outline.
const MIN_DRAWN_PCT: usize = 50;
/// A channel above this is drawn. The backdrop is black.
const BLACK: u8 = 8;

/// What one capture drew, row by row. `ids` and `depth_m` mean nothing where
/// `coverage` is false.
pub(crate) struct Geometry {
    pub size: (u32, u32),
    pub coverage: Vec<bool>,
    /// A surface or part ID that does not change between captures.
    pub ids: Vec<u32>,
    /// Linear view depth in metres.
    pub depth_m: Vec<f32>,
}

impl Geometry {
    fn check(&self, name: &str, size: (u32, u32)) -> Result<(), String> {
        if self.size != size {
            return Err(format!("{name} is {:?}, expected {size:?}", self.size));
        }
        let pixels = size.0 as usize * size.1 as usize;
        for (buffer, len) in [
            ("coverage", self.coverage.len()),
            ("ID", self.ids.len()),
            ("depth", self.depth_m.len()),
        ] {
            if len != pixels {
                return Err(format!("{name} {buffer} holds {len} of {pixels} pixels"));
            }
        }
        if !self.coverage.contains(&true) {
            return Err(format!("{name} covers no pixel"));
        }
        Ok(())
    }

    /// The depth bin of a covered pixel. `None` if the depth is not finite or
    /// is behind the camera.
    fn bin(&self, pixel: usize) -> Option<u64> {
        let depth = f64::from(self.depth_m[pixel]);
        (depth.is_finite() && depth >= 0.).then(|| (depth / BIN_M).round() as u64)
    }

    /// SHA-256 over the size and, per pixel, the coverage, then the ID and depth
    /// bin of covered pixels.
    fn hash(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(self.size.0.to_le_bytes());
        hash.update(self.size.1.to_le_bytes());
        for (pixel, &covered) in self.coverage.iter().enumerate() {
            hash.update([u8::from(covered)]);
            if covered {
                hash.update(self.ids[pixel].to_le_bytes());
                // No finite depth reaches the sentinel.
                hash.update(self.bin(pixel).unwrap_or(u64::MAX).to_le_bytes());
            }
        }
        hash.finalize().into()
    }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct Mismatches {
    pub coverage: usize,
    /// Pixels both captures cover, with different IDs.
    pub id: usize,
    /// Pixels both captures cover, with different depth bins.
    pub depth: usize,
    pub non_neutral_clay: usize,
    /// Pixels whose depth is unusable in either capture.
    pub invalid_depth: usize,
}

#[derive(PartialEq, Debug)]
pub(crate) struct Record {
    pub beauty_hash: [u8; 32],
    pub clay_hash: [u8; 32],
    pub mismatches: Mismatches,
}

impl Record {
    pub fn passed(&self) -> bool {
        self.beauty_hash == self.clay_hash && self.mismatches == Mismatches::default()
    }

    pub fn json(&self, name: &str) -> Value {
        let hex = |hash: &[u8; 32]| -> String { hash.iter().map(|b| format!("{b:02x}")).collect() };
        let m = self.mismatches;
        json!({
            "name": name, "passed": self.passed(),
            "beauty_geometry_sha256": hex(&self.beauty_hash),
            "clay_geometry_sha256": hex(&self.clay_hash),
            "coverage_mismatches": m.coverage, "id_mismatches": m.id,
            "depth_mismatches": m.depth, "non_neutral_clay_pixels": m.non_neutral_clay,
            "invalid_depth_pixels": m.invalid_depth,
        })
    }
}

/// Compares two captures. An error means they cannot be compared at all. A
/// comparable pair still fails unless [`Record::passed`].
pub(crate) fn evaluate(
    beauty: &Geometry,
    clay: &Geometry,
    clay_color: &RgbImage,
) -> Result<Record, String> {
    let size = beauty.size;
    beauty.check("Beauty", size)?;
    clay.check("Clay", size)?;
    if clay_color.dimensions() != size {
        return Err(format!(
            "Clay color is {:?}, expected {size:?}",
            clay_color.dimensions()
        ));
    }
    let mut found = Mismatches::default();
    for (pixel, color) in clay_color.pixels().enumerate() {
        let (in_beauty, in_clay) = (beauty.coverage[pixel], clay.coverage[pixel]);
        found.coverage += usize::from(in_beauty != in_clay);
        if in_clay {
            let [r, g, b] = color.0;
            found.non_neutral_clay +=
                usize::from(r.abs_diff(g).max(g.abs_diff(b)) > NEUTRAL_TOLERANCE);
        }
        let invalid =
            (in_beauty && beauty.bin(pixel).is_none()) || (in_clay && clay.bin(pixel).is_none());
        found.invalid_depth += usize::from(invalid);
        if in_beauty && in_clay {
            found.id += usize::from(beauty.ids[pixel] != clay.ids[pixel]);
            found.depth += usize::from(!invalid && beauty.bin(pixel) != clay.bin(pixel));
        }
    }
    Ok(Record {
        beauty_hash: beauty.hash(),
        clay_hash: clay.hash(),
        mismatches: found,
    })
}

/// One pair as its report entry, and why it fails the run if it does.
pub(crate) struct Verdict {
    pub report: Value,
    pub failure: Option<String>,
}

/// Holds one captured pair to [`evaluate`]. A capture without geometry fails.
pub(crate) fn judge(
    name: &str,
    beauty: Option<&Geometry>,
    clay: Option<&Geometry>,
    clay_color: &RgbImage,
) -> Verdict {
    let record = beauty
        .ok_or("Beauty has no posed geometry".to_owned())
        .and_then(|beauty| Ok((beauty, clay.ok_or("Clay has no posed geometry")?)))
        .and_then(|(beauty, clay)| {
            let record = evaluate(beauty, clay, clay_color)?;
            let covered = clay.coverage.iter().filter(|&&c| c).count();
            let drawn = clay_color
                .pixels()
                .zip(&clay.coverage)
                .filter(|(color, covered)| **covered && color.0.iter().any(|&c| c > BLACK))
                .count();
            if drawn * 100 < covered * MIN_DRAWN_PCT {
                return Err(format!("Clay drew {drawn} of {covered} covered pixels"));
            }
            Ok(record)
        });
    let (report, failure) = match record {
        Ok(record) => (
            record.json(name),
            (!record.passed()).then(|| format!("{:?}", record.mismatches)),
        ),
        Err(err) => (
            json!({ "name": name, "passed": false, "error": err }),
            Some(err),
        ),
    };
    Verdict {
        report,
        failure: failure.map(|why| format!("parity {name}: {why}")),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A 4x3 target: two parts at two depths, over an uncovered bottom row.
    pub fn geometry() -> Geometry {
        Geometry {
            size: (4, 3),
            coverage: (0..12).map(|i| i < 8).collect(),
            ids: (0..12).map(|i| 1 + u32::from(i % 4 >= 2)).collect(),
            depth_m: (0..12)
                .map(|i| {
                    if i < 8 {
                        2. + (i % 4) as f32 * 0.01
                    } else {
                        f32::INFINITY
                    }
                })
                .collect(),
        }
    }

    /// Neutral where covered. The uncovered row is tinted and must not count.
    pub fn clay_color() -> RgbImage {
        RgbImage::from_fn(4, 3, |x, y| {
            image::Rgb(if y < 2 {
                [90 + x as u8; 3]
            } else {
                [0, 40, 80]
            })
        })
    }

    fn run(change: impl FnOnce(&mut Geometry)) -> Record {
        let mut clay = geometry();
        change(&mut clay);
        evaluate(&geometry(), &clay, &clay_color()).unwrap()
    }

    fn fails(change: impl FnOnce(&mut Geometry), expected: Mismatches) {
        let record = run(change);
        assert!(!record.passed(), "{record:?}");
        assert_eq!(record.mismatches, expected);
    }

    #[test]
    fn identical_geometry_with_neutral_clay_passes() {
        let record = run(|_| {});
        assert!(record.passed(), "{record:?}");
        assert_eq!(record.mismatches, Mismatches::default());
        assert_eq!(record.beauty_hash, record.clay_hash);
        // Nothing outside the coverage counts.
        let record = run(|clay| {
            clay.ids[11] = 9;
            clay.depth_m[11] = f32::NAN;
        });
        assert!(record.passed(), "{record:?}");
    }

    #[test]
    fn one_pixel_of_id_coverage_or_depth_fails() {
        let one = Mismatches::default();
        // The part edge moves one pixel.
        fails(|clay| clay.ids[1] = 2, Mismatches { id: 1, ..one });
        fails(
            |clay| clay.depth_m[0] += 1e-4,
            Mismatches { depth: 1, ..one },
        );
        fails(
            |clay| clay.coverage[7] = false,
            Mismatches { coverage: 1, ..one },
        );
        fails(
            |clay| clay.coverage[8] = true,
            Mismatches {
                coverage: 1,
                invalid_depth: 1,
                // The fixture's Clay color is tinted there.
                non_neutral_clay: 1,
                ..one
            },
        );
    }

    #[test]
    fn non_finite_and_negative_depths_fail_even_when_they_match() {
        for depth in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.] {
            let mut both = geometry();
            both.depth_m[0] = depth;
            let record = evaluate(&both, &both, &clay_color()).unwrap();
            assert!(!record.passed(), "{depth}");
            assert_eq!(record.mismatches.invalid_depth, 1, "{depth}");
            fails(
                |clay| clay.depth_m[0] = depth,
                Mismatches {
                    invalid_depth: 1,
                    ..Mismatches::default()
                },
            );
        }
    }

    #[test]
    fn tinted_clay_fails() {
        for tint in [[91, 90, 90], [90, 90, 91], [90, 91, 90]] {
            let mut color = clay_color();
            color.put_pixel(0, 0, image::Rgb(tint));
            let record = evaluate(&geometry(), &geometry(), &color).unwrap();
            assert!(!record.passed(), "{tint:?}");
            assert_eq!(record.mismatches.non_neutral_clay, 1, "{tint:?}");
        }
    }

    #[test]
    fn a_blank_clay_image_or_missing_geometry_fails_the_pair() {
        let scene = geometry();
        let judged = |beauty, clay, color: &RgbImage| judge("x", beauty, clay, color);
        let good = judged(Some(&scene), Some(&scene), &clay_color());
        assert!(good.failure.is_none() && good.report["passed"] == true);
        let blank = RgbImage::new(4, 3);
        for (bad, why) in [
            (judged(Some(&scene), Some(&scene), &blank), "drew 0 of 8"),
            (judged(None, Some(&scene), &clay_color()), "Beauty has no"),
            (judged(Some(&scene), None, &clay_color()), "Clay has no"),
        ] {
            assert_eq!(bad.report["passed"], false);
            assert!(bad.report["error"].as_str().unwrap().contains(why));
            assert!(bad.failure.unwrap().starts_with("parity x: "));
        }
    }

    #[test]
    fn captures_that_cannot_be_compared_are_errors() {
        let error = |change: &dyn Fn(&mut Geometry), side: usize| {
            let mut pair = [geometry(), geometry()];
            change(&mut pair[side]);
            let [beauty, clay] = pair;
            evaluate(&beauty, &clay, &clay_color()).unwrap_err()
        };
        for side in [0, 1] {
            assert!(error(&|g| g.coverage.truncate(11), side).contains("coverage holds 11"));
            assert!(error(&|g| g.ids.truncate(11), side).contains("ID holds 11"));
            assert!(error(&|g| g.depth_m.truncate(11), side).contains("depth holds 11"));
            assert!(error(&|g| g.depth_m.push(1.), side).contains("depth holds 13"));
            assert!(error(&|g| g.coverage.fill(false), side).contains("covers no pixel"));
            // Same pixel count, other shape.
            assert!(error(&|g| g.size = (3, 4), side).contains("expected"));
        }
        let color = RgbImage::new(3, 4);
        let dimensions = evaluate(&geometry(), &geometry(), &color).unwrap_err();
        assert!(dimensions.contains("Clay color"), "{dimensions}");
        let empty = Geometry {
            size: (0, 0),
            coverage: Vec::new(),
            ids: Vec::new(),
            depth_m: Vec::new(),
        };
        assert!(evaluate(&empty, &empty, &RgbImage::new(0, 0)).is_err());
    }
}
