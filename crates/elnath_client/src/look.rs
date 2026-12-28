//! The `look` part of `--render-qa`: stills of the lit world and what they must
//! show. Every measure reads display pixels, after bloom and the AgX grade.
use crate::{
    Valley,
    render_qa::{LIGHTS, SIZE, luminance},
    scenery::Paving,
    street::{self, PropKind},
};
use bevy::prelude::*;
use image::RgbImage;
use serde_json::{Value, json};

const NOON: usize = 0;
const NIGHT: usize = 1;
const DUSK: usize = 2;

/// Stills of the lamp from two sides, with it lit and hidden.
pub(crate) const EYES: usize = 2;
/// Stills of a slow pan.
const PAN: usize = 9;
/// Turn between two of them, a third of a pixel at the middle of the frame.
const PAN_RAD: f32 = 0.0003;

/// Shares of the whole frame, lamps and lit windows included.
const MAX_CLIPPED_PCT: f64 = 1.;
const MAX_BLACK_PCT: f64 = 15.;
const MIN_FACE_CONTRAST: f64 = 1.5;
/// How far a highlight must slide along the ground when the eye moves.
const MIN_SLIDE_M: f32 = 0.15;
/// Mean lamplight on its brightest paving that counts as none.
const NO_LIGHT: f64 = 0.002;
/// How much darker the ground is beside a wall than out in the open.
const MIN_BASE_DROP_PCT: f64 = 5.;
const MAX_SPARKLE_PCT: f64 = 0.1;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Look {
    /// The follow camera, as in play.
    Exposure {
        light: usize,
        heading: usize,
    },
    /// Wet or dry paving under a plaza lamp.
    Gleam {
        light: usize,
        eye: usize,
        lamps: bool,
    },
    Pan(usize),
    /// The foot of a back wall.
    Base {
        occlusion: bool,
    },
    /// The avatar, then its face alone, then neither.
    Portrait {
        body: bool,
        hidden: usize,
    },
}

impl Look {
    pub fn light(self) -> usize {
        match self {
            Self::Exposure { light, .. } | Self::Gleam { light, .. } => light,
            Self::Pan(_) => DUSK,
            Self::Base { .. } => NOON,
            Self::Portrait { .. } => NIGHT,
        }
    }

    fn name(self) -> String {
        let (time, weather, _) = LIGHTS[self.light()];
        let on = |on| if on { "on" } else { "off" };
        match self {
            Self::Exposure { heading, .. } => format!("play-{time:?}-{weather:?}-{heading}"),
            Self::Gleam { eye, lamps, .. } => {
                format!("gleam-{time:?}-{weather:?}-{eye}-{}", on(lamps))
            }
            Self::Pan(turn) => format!("pan-{turn}"),
            Self::Base { occlusion } => format!("base-{}", on(occlusion)),
            Self::Portrait { body, hidden } => {
                format!("{}-{hidden}", if body { "body" } else { "face" })
            }
        }
        .to_lowercase()
    }
}

/// Portraits come last, because they move the avatar to its own layers.
pub(crate) fn plan(headings: usize) -> Vec<Look> {
    let mut looks = vec![];
    for light in [NOON, DUSK, NIGHT] {
        looks.extend((0..headings).map(|heading| Look::Exposure { light, heading }));
    }
    for light in [NOON, DUSK] {
        for eye in 0..EYES {
            looks.extend([true, false].map(|lamps| Look::Gleam { light, eye, lamps }));
        }
    }
    looks.extend((0..PAN).map(Look::Pan));
    looks.extend([true, false].map(|occlusion| Look::Base { occlusion }));
    for body in [false, true] {
        looks.extend((0..3).map(|hidden| Look::Portrait { body, hidden }));
    }
    looks
}

/// Where a still was taken from.
#[derive(Clone, Copy)]
pub(crate) struct Sight {
    pub eye: Transform,
    /// Vertical, in radians.
    pub fov: f32,
}

/// Nothing nearer than this is drawn.
const NEAR_M: f32 = 0.1;

impl Sight {
    /// Frame position in pixels, down from the top left, for a point past the
    /// near plane. It may lie outside the frame.
    fn project(&self, point: Vec3) -> Option<Vec2> {
        let local = self.eye.to_matrix().inverse().transform_point3(point);
        let depth = -local.z;
        let half = Vec2::new(SIZE.0 as f32, SIZE.1 as f32) / 2.;
        let scale = half.y / (self.fov / 2.).tan() / depth;
        (depth > NEAR_M).then(|| half + Vec2::new(local.x, -local.y) * scale)
    }

    fn pixel(&self, point: Vec3) -> Option<(u32, u32)> {
        let at = self.project(point)?;
        framed(at).then_some((at.x as u32, at.y as u32))
    }

    fn read(&self, frame: &RgbImage, point: Vec3) -> Option<f64> {
        self.pixel(point).map(|at| luminance(&frame[at]))
    }
}

fn framed(at: Vec2) -> bool {
    at.cmpge(Vec2::ZERO).all() && at.cmplt(Vec2::new(SIZE.0 as f32, SIZE.1 as f32)).all()
}

/// The narrowest gap that still separates two shapes on screen.
const MIN_GAP_PX: f32 = 2.;

/// Why a badge cannot be measured from a camera.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Unscorable {
    Behind,
    /// Part of it is nearer than the near plane.
    Clipped,
    OffFrame,
    /// Neither face is turned to the camera.
    EdgeOn,
    Occluded,
}

/// A shop badge as the camera sees it, in pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
struct BadgeRead {
    /// Width of the rim along each of the four edges, across that edge.
    edge_px: [f32; 4],
    /// The narrowest strip of field in sight between the rim and the boss.
    gap_px: f32,
    /// The corners run the wrong way round.
    mirrored: bool,
}

impl BadgeRead {
    fn readable(&self) -> bool {
        !self.mirrored && self.gap_px >= MIN_GAP_PX
    }

    fn min_edge_px(&self) -> f32 {
        self.edge_px.into_iter().fold(f32::INFINITY, f32::min)
    }
}

/// A box in world space that hides what is behind it.
#[derive(Clone, Copy)]
struct Blocker {
    min: Vec3,
    max: Vec3,
}

impl Blocker {
    /// Whether the open segment between two points passes through the box.
    fn hides(&self, eye: Vec3, point: Vec3) -> bool {
        let ray = point - eye;
        let [mut enter, mut leave] = [0_f32, 1_f32];
        for i in 0..3 {
            if ray[i].abs() < 1e-9 {
                if eye[i] <= self.min[i] || eye[i] >= self.max[i] {
                    return false;
                }
                continue;
            }
            let [a, b] = [self.min[i], self.max[i]].map(|plane| (plane - eye[i]) / ray[i]);
            enter = enter.max(a.min(b));
            leave = leave.min(a.max(b));
        }
        enter < leave
    }
}

/// Measures the face of a badge that is turned to the camera. `badge` places
/// its middle in the world, wind included. It is unscorable if a blocker hides
/// its centre or any corner.
fn read_badge(
    sight: &Sight,
    badge: &Transform,
    blockers: &[Blocker],
) -> Result<BadgeRead, Unscorable> {
    use street::{
        BADGE_BOSS_M, BADGE_CREST_IN_M, BADGE_EDGE_M, BADGE_FIELD_IN_M, BADGE_FIELD_OUT_M,
        badge_corner,
    };
    let to_world = badge.to_matrix();
    let eye = sight.eye.translation;
    let out = to_world.inverse().transform_point3(eye).x;
    let side = out.signum();
    let corner = |ring, k| to_world.transform_point3(badge_corner(ring, side, k));
    let corners = [0, 1, 2, 3].map(|k| corner(BADGE_EDGE_M, k));
    let seen = corners.map(|p| sight.project(p));
    if seen.iter().all(Option::is_none) {
        return Err(Unscorable::Behind);
    }
    let [Some(a), Some(b), Some(c), Some(d)] = seen else {
        return Err(Unscorable::Clipped);
    };
    let outline = [a, b, c, d];
    if !outline.into_iter().all(framed) {
        return Err(Unscorable::OffFrame);
    }
    if out.abs() <= BADGE_EDGE_M.y {
        return Err(Unscorable::EdgeOn);
    }
    let marks = corners.into_iter().chain([badge.translation]);
    if marks
        .into_iter()
        .any(|p| blockers.iter().any(|b| b.hides(eye, p)))
    {
        return Err(Unscorable::Occluded);
    }

    // Screen Y points down, which turns a counterclockwise outline negative.
    let twice_area: f32 = (0..4)
        .map(|k| outline[k].perp_dot(outline[(k + 1) % 4]))
        .sum();
    let centre = outline.iter().sum::<Vec2>() / 4.;
    let mut edge_px = [0.; 4];
    let mut gap_px = f32::INFINITY;
    for k in 0..4 {
        let across = (outline[(k + 1) % 4] - outline[k])
            .perp()
            .normalize_or_zero();
        let across = across * (outline[k] - centre).dot(across).signum();
        // Distance of one ring's edge from the centre, across this edge.
        let at = |ring| {
            let middle = (corner(ring, k) + corner(ring, k + 1)) / 2.;
            sight
                .project(middle)
                .map(|p| (p - centre).dot(across))
                .ok_or(Unscorable::Clipped)
        };
        edge_px[k] = at(BADGE_EDGE_M)? - at(Vec2::new(BADGE_FIELD_OUT_M.x, BADGE_EDGE_M.y))?;
        // At a slant the raised rim or boss hides part of the sunk field.
        let outer = at(BADGE_FIELD_OUT_M)?.min(at(BADGE_CREST_IN_M)?);
        let inner = at(BADGE_FIELD_IN_M)?.max(at(BADGE_BOSS_M)?);
        gap_px = gap_px.min((outer - inner).max(0.));
    }
    Ok(BadgeRead {
        edge_px,
        gap_px,
        mirrored: twice_area > 0.,
    })
}

/// Angles from the badge's face, turning away from the wall.
const BADGE_ANGLES_DEG: [f32; 6] = [0., 30., 45., 60., 75., 80.];
const BADGE_DISTANCES_M: [f32; 3] = [4., 8., 12.];
/// Height of a walker's eyes, and the breeze across the cloth.
const BADGE_EYE_M: f32 = 1.6;
const BADGE_WIND_MPS: f32 = 6.;

/// Swung badge and cameras on both `side`s of a sign on a wall that faces +Z.
fn badge_view(side: f32, angle_deg: f32, distance_m: f32) -> (Sight, Transform) {
    let sign = street::Prop {
        kind: PropKind::Banner,
        at: Vec3::ZERO,
        yaw: 0.,
    };
    let sway = sign.sway().expect("banners sway");
    let badge = sway.pose(Vec3::X * BADGE_WIND_MPS, 0.) * street::badge_pose();
    let (sin, cos) = angle_deg.to_radians().sin_cos();
    let foot = street::badge_pose().translation.with_y(BADGE_EYE_M);
    let eye = foot + Vec3::new(side * cos, 0., sin) * distance_m;
    let eye = Transform::from_translation(eye).looking_at(badge.translation, Vec3::Y);
    (Sight { eye, fov: FOV }, badge)
}

/// How well the shop badge reads by geometry alone. It judges no pixels.
fn badge_report() -> Vec<Value> {
    let mut rows = vec![];
    for side in [1., -1.] {
        for distance_m in BADGE_DISTANCES_M {
            for angle_deg in BADGE_ANGLES_DEG {
                let (sight, badge) = badge_view(side, angle_deg, distance_m);
                let mut row = json!({
                    "side": side, "distance_m": distance_m, "angle_deg": angle_deg,
                });
                match read_badge(&sight, &badge, &[]) {
                    Ok(read) => {
                        row["edge_px"] = json!(read.min_edge_px());
                        row["gap_px"] = json!(read.gap_px);
                        row["readable"] = json!(read.readable());
                    }
                    Err(why) => row["unscorable"] = json!(format!("{why:?}")),
                }
                rows.push(row);
            }
        }
    }
    rows
}

/// The lamp and the wall the stills look at.
pub(crate) struct Site {
    /// Below the flame.
    lamp: Vec3,
    /// Along the plaza ring.
    aside: Vec3,
    /// At the foot of the back wall, facing -Z.
    wall: Vec3,
    paving: Vec<Vec3>,
}

const FOV: f32 = 55. * std::f32::consts::PI / 180.;

impl Site {
    pub fn new(valley: &Valley, paving: &Paving, centre: Vec3, wall: Vec3) -> Self {
        const REACH: i32 = 75;
        const PITCH_M: f32 = 0.04;
        let ground = |xz: Vec2| {
            xz.extend(0.)
                .xzy()
                .with_y(paving.height(xz, valley.point(xz).y))
        };
        let (foot, _) = crate::atmosphere::lamp_sites(valley, centre)[1];
        let lamp = ground(foot.transform_point(crate::atmosphere::PAPER_M).xz());
        let out = (lamp - centre).with_y(0.).normalize();
        let points = (-REACH..=REACH).flat_map(|x| {
            (-REACH..=REACH).map(move |z| Vec2::new(x as f32, z as f32) * PITCH_M + lamp.xz())
        });
        Self {
            lamp,
            aside: Vec3::Y.cross(out),
            wall: ground(wall.xz()),
            paving: points.map(ground).collect(),
        }
    }

    /// The camera of every look that does not follow the player.
    pub fn sight(&self, look: Look) -> Option<Sight> {
        let from_lamp = |turn: f32| {
            let away = Quat::from_rotation_y(turn) * self.aside;
            Transform::from_translation(self.lamp + away * 3. + Vec3::Y * 1.5)
                .looking_at(self.lamp + self.aside * 0.6, Vec3::Y)
        };
        let eye = match look {
            Look::Gleam { eye, .. } => from_lamp(eye as f32 * 0.35),
            Look::Pan(turn) => {
                let mut eye = from_lamp(0.);
                eye.rotate_y(turn as f32 * PAN_RAD);
                eye
            }
            Look::Base { .. } => Transform::from_translation(self.wall + Vec3::new(0.8, 1.2, -2.8))
                .looking_at(self.wall - Vec3::Z * 0.6, Vec3::Y),
            Look::Exposure { .. } | Look::Portrait { .. } => return None,
        };
        Some(Sight { eye, fov: FOV })
    }
}

/// Shares of clipped and of near-black pixels, in percent.
fn exposure(frame: &RgbImage) -> [f64; 2] {
    let share = |test: fn(&[u8; 3]) -> bool| {
        let hits = frame.pixels().filter(|p| test(&p.0)).count();
        100. * hits as f64 / f64::from(frame.width() * frame.height())
    };
    [
        share(|p| p.iter().any(|&c| c >= 254)),
        share(|p| p.iter().all(|&c| c <= 10)),
    ]
}

struct Highlight {
    at: Vec3,
    light: f64,
}

/// The brightest 2% of what the lamp adds to the paving.
fn highlight(lit: &RgbImage, dark: &RgbImage, sight: Sight, paving: &[Vec3]) -> Option<Highlight> {
    let mut gains: Vec<_> = paving
        .iter()
        .filter_map(|&p| Some((sight.read(lit, p)? - sight.read(dark, p)?, p)))
        .collect();
    gains.sort_by(|a, b| b.0.total_cmp(&a.0));
    gains.truncate(gains.len() / 50);
    let light: f64 = gains.iter().map(|g| g.0.max(0.)).sum();
    let n = gains.len();
    (n > 50).then(|| Highlight {
        at: gains
            .iter()
            .map(|(gain, p)| *p * (gain.max(0.) / light.max(1e-9)) as f32)
            .sum(),
        light: light / n as f64,
    })
}

/// Share of pixels that flash on or off for one frame of a pan, in percent. A
/// texture sliding by moves its pixels steadily and does not count.
fn sparkle(frames: &[&RgbImage]) -> f64 {
    const FLASH: f64 = 0.12;
    let light: Vec<Vec<f64>> = frames
        .iter()
        .map(|frame| frame.pixels().map(luminance).collect())
        .collect();
    let mut flashes = 0;
    for run in light.windows(3) {
        for ((a, b), c) in run[0].iter().zip(&run[1]).zip(&run[2]) {
            let peak = b - a.max(*c);
            let dip = a.min(*c) - b;
            flashes += usize::from(peak.max(dip) > FLASH);
        }
    }
    100. * flashes as f64 / ((light.len() - 2) * light[0].len()) as f64
}

struct Contrast {
    face: f64,
    background: f64,
    face_px: usize,
}

/// `frames` hold the avatar, its face alone and neither. A face pixel is one
/// the face paints and no hair or cloth covers. Bloom stays under the threshold.
fn contrast(frames: [&RgbImage; 3]) -> Contrast {
    const MOVED: u8 = 12;
    let [mut face, mut background] = [(0., 0); 2];
    let moved =
        |a: &image::Rgb<u8>, b: &image::Rgb<u8>| (0..3).any(|c| a.0[c].abs_diff(b.0[c]) > MOVED);
    for ((all, face_only), empty) in frames[0]
        .pixels()
        .zip(frames[1].pixels())
        .zip(frames[2].pixels())
    {
        let sum = if moved(face_only, empty) && !moved(all, face_only) {
            &mut face
        } else if moved(all, empty) {
            continue;
        } else {
            &mut background
        };
        *sum = (sum.0 + luminance(all), sum.1 + 1);
    }
    let mean = |(sum, n): (f64, usize)| sum / n.max(1) as f64;
    Contrast {
        face: mean(face),
        background: mean(background),
        face_px: face.1,
    }
}

pub(crate) struct Still {
    pub look: Look,
    pub sight: Sight,
    pub frame: RgbImage,
}

/// The measures for `render_report.json` and every limit they break.
pub(crate) fn judge(stills: &[Still], site: &Site) -> (Value, Vec<String>) {
    let mut failures = vec![];
    let find = |look: Look| {
        let still = stills.iter().find(|still| still.look == look);
        still.expect("every planned look was shot")
    };
    let mut play = vec![];
    for still in stills {
        let Look::Exposure { light, heading } = still.look else {
            continue;
        };
        let [clipped, black] = exposure(&still.frame);
        let name = still.look.name();
        if clipped >= MAX_CLIPPED_PCT {
            failures.push(format!("{name}: {clipped:.2}% clipped"));
        }
        if black >= MAX_BLACK_PCT {
            failures.push(format!("{name}: {black:.1}% near black"));
        }
        let (time, weather, _) = LIGHTS[light];
        play.push(json!({
            "time": time, "weather": weather, "heading": heading,
            "clipped_pct": clipped, "near_black_pct": black,
        }));
    }

    let mut gleams = vec![];
    for light in [NOON, DUSK] {
        let spots: Vec<_> = (0..EYES)
            .filter_map(|eye| {
                let [lit, dark] =
                    [true, false].map(|lamps| find(Look::Gleam { light, eye, lamps }));
                highlight(&lit.frame, &dark.frame, lit.sight, &site.paving)
            })
            .collect();
        let (time, weather, _) = LIGHTS[light];
        let [a, b] = &spots[..] else {
            failures.push(format!("{time:?} {weather:?}: no paving in view"));
            continue;
        };
        let slide = a.at.distance(b.at);
        let lamplight = a.light.max(b.light);
        if light == NOON && lamplight > NO_LIGHT {
            failures.push(format!("{time:?} {weather:?}: lamplight {lamplight:.4}"));
        }
        if light == DUSK && (slide < MIN_SLIDE_M || a.light.min(b.light) <= NO_LIGHT) {
            failures.push(format!(
                "{time:?} {weather:?}: the highlight moved {slide:.2} m"
            ));
        }
        gleams.push(json!({
            "time": time, "weather": weather, "lamplight": lamplight,
            "slide_m": (lamplight > NO_LIGHT).then_some(slide),
        }));
    }

    let pan: Vec<_> = (0..PAN).map(|turn| &find(Look::Pan(turn)).frame).collect();
    let flashing = sparkle(&pan);
    if flashing > MAX_SPARKLE_PCT {
        failures.push(format!("{flashing:.3}% of pixels sparkle in a pan"));
    }

    let [shaded, plain] = [true, false].map(|occlusion| find(Look::Base { occlusion }));
    let strip = |gap: f32| {
        let mean = |still: &Still| {
            let points = (-20..=20).map(|i| site.wall + Vec3::new(i as f32 * 0.05, 0., -gap));
            let light: Vec<_> = points
                .filter_map(|p| still.sight.read(&still.frame, p))
                .collect();
            light.iter().sum::<f64>() / light.len().max(1) as f64
        };
        100. * (1. - mean(shaded) / mean(plain))
    };
    // The open ground keeps some shade from the grass around it.
    let profile = [0.05, 0.1, 0.15, 0.2, 0.3, 0.5, 1., 1.5].map(|gap| (gap, strip(gap)));
    let foot = profile[..5].iter().map(|p| p.1).fold(f64::MIN, f64::max);
    let open = profile[7].1;
    let deeper = 100. * (1. - (100. - foot) / (100. - open));
    if deeper.is_nan() || deeper < MIN_BASE_DROP_PCT {
        failures.push(format!("wall foot dims {foot:.1}%, open ground {open:.1}%"));
    }

    let mut portraits = vec![];
    for body in [false, true] {
        let frames = [0, 1, 2].map(|hidden| &find(Look::Portrait { body, hidden }).frame);
        let read = contrast(frames);
        let ratio = read.face / read.background;
        if read.face_px < 2000 || ratio.is_nan() || ratio < MIN_FACE_CONTRAST {
            failures.push(format!(
                "face {ratio:.2} times its background over {} pixels",
                read.face_px
            ));
        }
        portraits.push(json!({
            "view": if body { "Body" } else { "Face" }, "ratio": ratio, "face": read.face,
            "background": read.background, "face_px": read.face_px,
        }));
    }
    let report = json!({
        "play": play, "lamp_highlight": gleams, "pan_sparkle_pct": flashing,
        "wall_foot_beyond_open_pct": deeper,
        "wall_foot": profile.map(|(gap, drop)| json!({"gap_m": gap, "drop_pct": drop})),
        "portraits": portraits,
        "shop_badge": badge_report(),
        "limits": {
            "clipped_pct": MAX_CLIPPED_PCT, "near_black_pct": MAX_BLACK_PCT,
            "face_contrast": MIN_FACE_CONTRAST, "slide_m": MIN_SLIDE_M,
            "no_light": NO_LIGHT, "base_drop_pct": MIN_BASE_DROP_PCT,
            "sparkle_pct": MAX_SPARKLE_PCT, "badge_gap_px": MIN_GAP_PX,
        },
    });
    (report, failures)
}

impl Still {
    pub fn file(&self) -> String {
        format!("look-{}.png", self.look.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(value: u8) -> RgbImage {
        RgbImage::from_pixel(SIZE.0, SIZE.1, image::Rgb([value; 3]))
    }

    #[test]
    fn plan_pairs_every_comparison_and_hides_the_avatar_last() {
        let looks = plan(4);
        assert_eq!(looks.len(), 12 + 8 + PAN + 2 + 6);
        for (i, look) in looks.iter().enumerate() {
            assert!(!looks[..i].contains(look), "{look:?} twice");
            let twin = match *look {
                Look::Gleam { light, eye, lamps } => Look::Gleam {
                    light,
                    eye,
                    lamps: !lamps,
                },
                Look::Base { occlusion } => Look::Base {
                    occlusion: !occlusion,
                },
                same => same,
            };
            assert!(looks.contains(&twin));
        }
        let first = looks
            .iter()
            .position(|l| matches!(l, Look::Portrait { .. }));
        assert_eq!(first, Some(looks.len() - 6));
        assert_eq!(LIGHTS[DUSK].0, elnath_sim::TimeOfDay::Dusk);
        assert_eq!(LIGHTS[DUSK].1, elnath_sim::Weather::Rain);
    }

    #[test]
    fn a_sight_finds_points_where_the_camera_draws_them() {
        let sight = Sight {
            eye: Transform::from_xyz(0., 2., 5.).looking_at(Vec3::Y * 2., Vec3::Y),
            fov: FOV,
        };
        assert_eq!(sight.pixel(Vec3::Y * 2.), Some((SIZE.0 / 2, SIZE.1 / 2)));
        let (x, y) = sight.pixel(Vec3::new(1., 3., 0.)).unwrap();
        assert!(x > SIZE.0 / 2 && y < SIZE.1 / 2);
        // The top edge of the view, 5 m away.
        let edge = 5. * (FOV / 2.).tan();
        assert!(sight.pixel(Vec3::Y * (2. + edge * 0.99)).unwrap().1 < 10);
        assert_eq!(sight.pixel(Vec3::Y * (2. + edge * 1.01)), None);
        assert_eq!(sight.pixel(Vec3::new(0., 2., 9.)), None, "behind the eye");
    }

    #[test]
    fn highlight_follows_the_spot_the_lamp_adds() {
        let sight = Sight {
            eye: Transform::from_xyz(0., 4., 0.).looking_at(Vec3::ZERO, Vec3::Z),
            fov: FOV,
        };
        let paving: Vec<_> = (-50..=50)
            .flat_map(|x| (-30..=30).map(move |z| Vec3::new(x as f32, 0., z as f32) * 0.04))
            .collect();
        let dark = flat(60);
        let spot = |centre: Vec3| {
            let mut lit = flat(60);
            let (cx, cy) = sight.pixel(centre).unwrap();
            for y in cy - 55..cy + 55 {
                for x in cx - 55..cx + 55 {
                    lit[(x, y)] = image::Rgb([200; 3]);
                }
            }
            highlight(&lit, &dark, sight, &paving).unwrap()
        };
        let [a, b] = [-0.8, 0.8].map(|x| spot(Vec3::X * x));
        assert!((a.at.x + 0.8).abs() < 0.05 && (b.at.x - 0.8).abs() < 0.05);
        assert!(a.light > 0.3);
        let none = highlight(&dark, &dark, sight, &paving).unwrap();
        assert_eq!(none.light, 0.);
    }

    #[test]
    fn sparkle_counts_flashes_but_not_a_steady_slide() {
        let ramp = |shift: u32| {
            RgbImage::from_fn(300, 10, |x, _| image::Rgb([((x + shift) / 2) as u8; 3]))
        };
        let slide = [ramp(0), ramp(1), ramp(2), ramp(3)];
        assert_eq!(sparkle(&slide.each_ref()), 0.);
        let mut flash = slide.clone();
        for x in 0..30 {
            flash[1][(x, 0)] = image::Rgb([255; 3]);
        }
        // 30 of 3000 pixels in one of two inner frames.
        assert!((sparkle(&flash.each_ref()) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn contrast_and_exposure_read_the_right_pixels() {
        let paint = |face: u8, coat: u8| {
            RgbImage::from_fn(100, 100, |x, _| {
                image::Rgb(
                    [match x {
                        0..10 => face,
                        10..40 => coat,
                        _ => 40,
                    }; 3],
                )
            })
        };
        let read = contrast([&paint(200, 120), &paint(200, 190), &paint(40, 40)]);
        assert_eq!(read.face_px, 1000);
        assert!((read.face - luminance(&image::Rgb([200; 3]))).abs() < 1e-9);
        assert!((read.background - luminance(&image::Rgb([40; 3]))).abs() < 1e-9);
        assert_eq!(exposure(&paint(255, 5)), [10., 30.]);
    }

    #[test]
    fn a_badge_narrows_with_angle_and_distance_and_never_reads_mirrored() {
        let mut observations = 0;
        let mut unreadable = 0;
        let mut table = [[[0.; 6]; 3]; 2];
        for (s, side) in [1., -1.].into_iter().enumerate() {
            for (d, distance) in BADGE_DISTANCES_M.into_iter().enumerate() {
                let mut last: Option<BadgeRead> = None;
                for (a, angle) in BADGE_ANGLES_DEG.into_iter().enumerate() {
                    let (sight, badge) = badge_view(side, angle, distance);
                    let read = read_badge(&sight, &badge, &[]).unwrap();
                    let name = format!("side {side}, {distance} m, {angle} deg: {read:?}");
                    assert!(!read.mirrored, "{name}");
                    assert!(read.gap_px.is_finite() && read.min_edge_px() > 0., "{name}");
                    assert_eq!(read.readable(), read.gap_px >= 2., "{name}");
                    if let Some(last) = last {
                        assert!(read.gap_px < last.gap_px, "{name} after {last:?}");
                        assert!(
                            read.min_edge_px() < last.min_edge_px(),
                            "{name} after {last:?}"
                        );
                    }
                    println!("{name}");
                    table[s][d][a] = read.gap_px;
                    unreadable += usize::from(!read.readable());
                    observations += 1;
                    last = Some(read);
                }
            }
        }
        assert_eq!(observations, 36);
        for side in table {
            // The eye is 1.65 m below the badge. Past 60 degrees a nearer eye
            // looks up at a steeper slant, which can cost more than size gains.
            for a in 0..4 {
                assert!(side[0][a] > side[1][a] && side[1][a] > side[2][a]);
            }
            // Close and square on it reads. Far along the wall it does not.
            assert!(side[0][0] >= MIN_GAP_PX && side[2][5] < MIN_GAP_PX);
        }
        println!("{unreadable} of {observations} below {MIN_GAP_PX} px");
        assert_eq!(badge_report().len(), observations);
    }

    #[test]
    fn a_flat_view_measures_the_badge_by_hand() {
        // Square on, 5 m away, no wind: pixels per metre at the field's depth.
        let badge = street::badge_pose();
        let eye = badge.translation + Vec3::X * 5.;
        let eye = Transform::from_translation(eye).looking_at(badge.translation, Vec3::Y);
        let read = read_badge(&Sight { eye, fov: FOV }, &badge, &[]).unwrap();
        let px_per_m = |depth: f32| SIZE.1 as f32 / 2. / (FOV / 2.).tan() / depth;
        // The camera sees the field between the foot of the rim and the boss.
        let gap = 0.034 * px_per_m(5. - 0.016);
        let edge = 0.018 * px_per_m(5. - 0.015);
        assert!((read.gap_px - gap).abs() < 0.01, "{} {gap}", read.gap_px);
        for px in read.edge_px {
            assert!((px - edge).abs() < 0.01, "{px} {edge}");
        }
        // The control: a sign put up in mirror writing.
        let mut flipped = badge;
        flipped.scale.z = -1.;
        let read = read_badge(&Sight { eye, fov: FOV }, &flipped, &[]).unwrap();
        assert!(read.mirrored && read.gap_px >= MIN_GAP_PX && !read.readable());
    }

    #[test]
    fn a_badge_out_of_sight_is_unscorable_and_says_why() {
        let (sight, badge) = badge_view(1., 30., 4.);
        let read = |sight: &Sight, blockers: &[Blocker]| read_badge(sight, &badge, blockers);
        assert!(read(&sight, &[]).is_ok());

        let mut away = sight;
        away.eye.rotate_y(std::f32::consts::PI);
        assert_eq!(read(&away, &[]), Err(Unscorable::Behind));
        let mut aside = sight;
        aside.eye.rotate_y(1.2);
        assert_eq!(read(&aside, &[]), Err(Unscorable::OffFrame));
        // Looking along the badge with its middle on the near plane.
        let mut close = sight;
        close.eye = Transform::from_translation(
            badge.translation + badge.rotation * Vec3::new(0.05, NEAR_M, 0.),
        )
        .looking_at(badge.translation + badge.rotation * Vec3::X * 0.05, Vec3::Y);
        assert_eq!(read(&close, &[]), Err(Unscorable::Clipped));
        let mut along = sight;
        along.eye = Transform::from_translation(badge.translation + badge.rotation * Vec3::Y * 3.)
            .looking_at(badge.translation, Vec3::Y);
        assert_eq!(read(&along, &[]), Err(Unscorable::EdgeOn));

        let cube = |at: Vec3, half: f32| Blocker {
            min: at - half,
            max: at + half,
        };
        let eye = sight.eye.translation;
        let halfway = (eye + badge.translation) / 2.;
        assert_eq!(
            read(&sight, &[cube(halfway, 0.2)]),
            Err(Unscorable::Occluded)
        );
        // One hidden corner is enough.
        let corner = badge.transform_point(street::badge_corner(street::BADGE_EDGE_M, 1., 0));
        let post = cube(eye.lerp(corner, 0.5), 0.005);
        assert_eq!(read(&sight, &[post]), Err(Unscorable::Occluded));
        let beyond = badge.translation + (badge.translation - eye) * 0.5;
        for clear in [beyond, eye - (halfway - eye), halfway + Vec3::Y] {
            assert!(read(&sight, &[cube(clear, 0.2)]).is_ok(), "{clear}");
        }
    }
}
