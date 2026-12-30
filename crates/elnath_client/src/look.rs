//! The `look` part of `--render-qa`: stills of the lit world and what they must
//! show. Measures read display pixels, after bloom and the AgX grade, except for
//! the geometric readability of the shop badge.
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
/// Turn around the head between two stills of the avatar pan. The hair moves by
/// about a third of a pixel, so its crest slides without jumping.
const AVATAR_PAN_RAD: f32 = 0.0015;
/// Fewer pixels than this and the avatar pan has missed the avatar.
const MIN_AVATAR_PX: usize = 2000;

/// Shares of the whole frame, lamps and lit windows included.
const MAX_CLIPPED_PCT: f64 = 1.;
const MAX_BLACK_PCT: f64 = 15.;
const MIN_FACE_CONTRAST: f64 = 1.5;
/// Fewest pixels of face, and of backdrop, that a portrait is judged on.
const MIN_PORTRAIT_PX: usize = 2000;
/// A backdrop darker than this is black, under one 8-bit step of display light,
/// and nothing can be divided by it.
const MIN_BACKDROP: f64 = 1e-4;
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
    /// The head from a slowly turning camera, with and without the avatar.
    AvatarPan {
        turn: usize,
        shown: bool,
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
            Self::Base { .. } | Self::AvatarPan { .. } => NOON,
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
            Self::AvatarPan { turn, shown } => format!("avatar-pan-{turn}-{}", on(shown)),
            Self::Portrait { body, hidden } => {
                format!("{}-{hidden}", if body { "body" } else { "face" })
            }
        }
        .to_lowercase()
    }
}

/// How far the camera of an avatar pan has turned from the middle still.
pub(crate) fn avatar_turn(turn: usize) -> Quat {
    Quat::from_rotation_y((turn as f32 - (PAN / 2) as f32) * AVATAR_PAN_RAD)
}

/// The avatar pan and the portraits come last, because they move the avatar to
/// its own layers.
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
    for turn in 0..PAN {
        looks.extend([true, false].map(|shown| Look::AvatarPan { turn, shown }));
    }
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

/// The projected geometry of a shop badge, in pixels. It says nothing about
/// light, grading or antialiasing.
#[derive(Clone, Copy, PartialEq, Debug)]
struct BadgeRead {
    /// Narrowest width of the rim along each of the four edges, across that edge.
    edge_px: [f32; 4],
    /// The narrowest strip of field in sight between the rim and the boss.
    gap_px: f32,
    /// The corners run the wrong way round.
    mirrored: bool,
}

impl BadgeRead {
    fn geometrically_readable(&self) -> bool {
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

/// Shortest distance on screen from a projected badge edge to the landmark on
/// the far side of its strip, square to the edge unless that misses its ends.
/// Zero once the landmark crosses the edge. `winding` has the sign of the
/// outline's area.
fn strip_px(edge: [Vec2; 2], landmark: [Vec2; 2], winding: f32) -> f32 {
    let along = (edge[1] - edge[0]) * winding.signum();
    if landmark.iter().any(|&p| along.perp_dot(p - edge[0]) <= 0.) {
        return 0.;
    }
    let reach = |p: Vec2, [a, b]: [Vec2; 2]| {
        let t = (p - a).dot(b - a) / a.distance_squared(b).max(f32::MIN_POSITIVE);
        p.distance(a.lerp(b, t.clamp(0., 1.)))
    };
    // Two segments that do not cross are nearest at an end of one of them.
    let ends = landmark.map(|p| reach(p, edge));
    let starts = edge.map(|p| reach(p, landmark));
    ends.into_iter().chain(starts).fold(f32::INFINITY, f32::min)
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
    let mut edge_px = [0.; 4];
    let mut gap_px = f32::INFINITY;
    for (k, edge_px) in edge_px.iter_mut().enumerate() {
        // Each ring runs from corner `k` to the next along this edge.
        let edge = |ring| -> Result<[Vec2; 2], Unscorable> {
            let end = |k| sight.project(corner(ring, k)).ok_or(Unscorable::Clipped);
            Ok([end(k)?, end(k + 1)?])
        };
        *edge_px = strip_px(edge(BADGE_EDGE_M)?, edge(BADGE_FIELD_OUT_M)?, twice_area);
        // At a slant the raised rim or boss hides part of the sunk field.
        for rim in [BADGE_FIELD_OUT_M, BADGE_CREST_IN_M] {
            for boss in [BADGE_FIELD_IN_M, BADGE_BOSS_M] {
                gap_px = gap_px.min(strip_px(edge(rim)?, edge(boss)?, twice_area));
            }
        }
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

/// Geometric readability of the shop badge, from its projected edges alone. It
/// reads no pixels. Only a GPU capture shows the badge after the grade, and no
/// control here compares the two.
fn badge_geometry() -> Vec<Value> {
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
                        row["geometrically_readable"] = json!(read.geometrically_readable());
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
            Look::Exposure { .. } | Look::AvatarPan { .. } | Look::Portrait { .. } => return None,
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

/// Whether the middle of three readings of a pixel stands alone.
fn flash([a, b, c]: [f64; 3]) -> bool {
    const FLASH: f64 = 0.12;
    (b - a.max(c)).max(a.min(c) - b) > FLASH
}

/// Share of pixels that flash on or off for one frame of a pan, in percent. A
/// texture sliding by moves its pixels steadily and does not count.
fn sparkle(frames: &[&RgbImage]) -> f64 {
    let light: Vec<Vec<f64>> = frames
        .iter()
        .map(|frame| frame.pixels().map(luminance).collect())
        .collect();
    let mut flashes = 0;
    for run in light.windows(3) {
        for ((a, b), c) in run[0].iter().zip(&run[1]).zip(&run[2]) {
            flashes += usize::from(flash([*a, *b, *c]));
        }
    }
    100. * flashes as f64 / ((light.len() - 2) * light[0].len()) as f64
}

/// Whether two stills differ enough for something to have been drawn there.
fn moved(a: &image::Rgb<u8>, b: &image::Rgb<u8>) -> bool {
    const MOVED: u8 = 12;
    (0..3).any(|c| a.0[c].abs_diff(b.0[c]) > MOVED)
}

/// Pixels the avatar paints in any still of its pan. `pairs` hold each turn with
/// the avatar and without it.
fn avatar_mask(pairs: &[[&RgbImage; 2]]) -> Vec<bool> {
    let mut mask = vec![];
    for [shown, empty] in pairs {
        mask.resize(shown.pixels().len(), false);
        for ((hit, a), b) in mask.iter_mut().zip(shown.pixels()).zip(empty.pixels()) {
            *hit |= moved(a, b);
        }
    }
    mask
}

/// `sparkle` over the masked pixels alone. `None` when there is nothing to
/// measure: under three stills, an empty mask or sizes that do not match.
fn masked_sparkle(frames: &[&RgbImage], mask: &[bool]) -> Option<f64> {
    let samples = mask.iter().filter(|&&hit| hit).count();
    if frames.len() < 3 || samples == 0 || frames.iter().any(|f| f.pixels().len() != mask.len()) {
        return None;
    }
    let mut flashes = 0;
    for run in frames.windows(3) {
        let pixels = run[0].pixels().zip(run[1].pixels()).zip(run[2].pixels());
        for (_, ((a, b), c)) in mask.iter().zip(pixels).filter(|(hit, _)| **hit) {
            flashes += usize::from(flash([a, b, c].map(luminance)));
        }
    }
    Some(100. * flashes as f64 / ((frames.len() - 2) * samples) as f64)
}

struct Contrast {
    face: f64,
    background: f64,
    face_px: usize,
    background_px: usize,
    /// Face pixels that are white in every channel.
    blown_px: usize,
    /// Every face pixel is the same colour.
    flat: bool,
}

impl Contrast {
    /// Face light over backdrop light, or why the portrait cannot say.
    fn ratio(&self) -> Result<f64, &'static str> {
        if self.face_px < MIN_PORTRAIT_PX {
            Err("too few face pixels")
        } else if self.background_px < MIN_PORTRAIT_PX {
            Err("too few backdrop pixels")
        } else if self.background < MIN_BACKDROP {
            Err("black backdrop")
        } else if 2 * self.blown_px > self.face_px {
            Err("face mostly blown out")
        } else if self.flat {
            Err("flat face")
        } else {
            Ok(self.face / self.background)
        }
    }
}

/// `frames` hold the avatar, its face alone and neither. A face pixel is one
/// the face paints and no hair or cloth covers. Bloom stays under the threshold.
fn contrast(frames: [&RgbImage; 3]) -> Contrast {
    let [mut face, mut background] = [(0., 0); 2];
    let (mut blown_px, mut first, mut flat) = (0, None, true);
    // Zipped pixels of unlike frames would pair up the wrong places.
    let alike = frames
        .iter()
        .all(|f| f.dimensions() == frames[0].dimensions());
    for ((all, face_only), empty) in frames[0]
        .pixels()
        .zip(frames[1].pixels())
        .zip(frames[2].pixels())
        .take(if alike { usize::MAX } else { 0 })
    {
        let sum = if moved(face_only, empty) && !moved(all, face_only) {
            blown_px += usize::from(all.0.iter().all(|&c| c >= 254));
            flat &= *first.get_or_insert(*all) == *all;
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
        background_px: background.1,
        blown_px,
        flat,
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

    let pairs: Vec<[&RgbImage; 2]> = (0..PAN)
        .map(|turn| [true, false].map(|shown| &find(Look::AvatarPan { turn, shown }).frame))
        .collect();
    let mask = avatar_mask(&pairs);
    let avatar_px = mask.iter().filter(|&&hit| hit).count();
    let shown: Vec<_> = pairs.iter().map(|pair| pair[0]).collect();
    let shimmer = masked_sparkle(&shown, &mask);
    if avatar_px < MIN_AVATAR_PX || shimmer.is_none() {
        failures.push(format!("avatar pan measured {avatar_px} avatar pixels"));
    }

    let mut portraits = vec![];
    for body in [false, true] {
        let frames = [0, 1, 2].map(|hidden| &find(Look::Portrait { body, hidden }).frame);
        let read = contrast(frames);
        let view = if body { "Body" } else { "Face" };
        let ratio = read.ratio();
        match ratio {
            Ok(ratio) if ratio >= MIN_FACE_CONTRAST => {}
            Ok(ratio) => failures.push(format!(
                "face {ratio:.2} times its background over {} pixels",
                read.face_px
            )),
            Err(why) => failures.push(format!(
                "{view} portrait contrast unsupported: {why} ({} face, {} backdrop pixels)",
                read.face_px, read.background_px
            )),
        }
        portraits.push(json!({
            "view": view, "ratio": ratio.ok(), "rejected": ratio.err(),
            "face": read.face, "background": read.background,
            "face_px": read.face_px, "background_px": read.background_px,
        }));
    }
    let report = json!({
        "play": play, "lamp_highlight": gleams, "pan_sparkle_pct": flashing,
        "wall_foot_beyond_open_pct": deeper,
        "wall_foot": profile.map(|(gap, drop)| json!({"gap_m": gap, "drop_pct": drop})),
        "portraits": portraits,
        "avatar_pan": {"frames": shown.len(), "pixels": avatar_px, "sparkle_pct": shimmer},
        "shop_badge_geometric_readability": badge_geometry(),
        "limits": {
            "clipped_pct": MAX_CLIPPED_PCT, "near_black_pct": MAX_BLACK_PCT,
            "face_contrast": MIN_FACE_CONTRAST, "slide_m": MIN_SLIDE_M,
            "no_light": NO_LIGHT, "base_drop_pct": MIN_BASE_DROP_PCT,
            "sparkle_pct": MAX_SPARKLE_PCT, "badge_geometric_gap_px": MIN_GAP_PX,
            "avatar_pan_px": MIN_AVATAR_PX,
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
        assert_eq!(looks.len(), 12 + 8 + PAN + 2 + 2 * PAN + 6);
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
                Look::AvatarPan { turn, shown } => Look::AvatarPan {
                    turn,
                    shown: !shown,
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
    fn avatar_motion_ignores_a_sliding_stripe_and_counts_a_flash() {
        let stripe = |at: u32| {
            RgbImage::from_fn(100, 20, |x, _| {
                image::Rgb([if x.abs_diff(at) < 8 { 220 } else { 40 }; 3])
            })
        };
        let slide: Vec<_> = (0..PAN as u32).map(|turn| stripe(30 + turn)).collect();
        let empty = RgbImage::from_pixel(100, 20, image::Rgb([40; 3]));
        let pairs: Vec<_> = slide.iter().map(|shown| [shown, &empty]).collect();
        let mask = avatar_mask(&pairs);
        // The union of every place the 15 px stripe has been.
        assert_eq!(mask.iter().filter(|&&hit| hit).count(), 23 * 20);
        let frames: Vec<_> = slide.iter().collect();
        assert_eq!(masked_sparkle(&frames, &mask), Some(0.));

        // Ten pixels the stripe does not reach in the stills around this one.
        let mut flashed = slide.clone();
        for y in 0..5 {
            for x in [23, 24] {
                flashed[4][(x, y)] = image::Rgb([255; 3]);
            }
        }
        let frames: Vec<_> = flashed.iter().collect();
        let read = masked_sparkle(&frames, &mask).unwrap();
        assert!((read - 100. * 10. / (7. * 460.)).abs() < 1e-9, "{read}");

        // Missing samples are refused, never read as a calm pan.
        let none = vec![false; 2000];
        assert_eq!(masked_sparkle(&frames, &none), None);
        assert_eq!(masked_sparkle(&frames, &avatar_mask(&[])), None);
        assert_eq!(masked_sparkle(&frames[..2], &mask), None);
        assert_eq!(masked_sparkle(&frames, &mask[..100]), None);
    }

    fn shader() -> &'static str {
        include_str!("silk.wesl")
    }

    fn constant(name: &str) -> Vec<f32> {
        let (_, rest) = shader().split_once(&format!("const {name}: ")).unwrap();
        let (_, value) = rest.split_once("= ").unwrap();
        let value = value.split_once(';').unwrap().0;
        let value = value.trim_start_matches("vec2<f32>(").trim_end_matches(')');
        value
            .split(',')
            .map(|n| n.trim().parse().unwrap())
            .collect()
    }

    fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
        let t = ((x - a) / (b - a)).clamp(0., 1.);
        t * t * (3. - 2. * t)
    }

    /// CPU copy of `root_sense`.
    fn root_sense(d: [Vec3; 2], du: Vec2, dv: Vec2, n: Vec3, bone: Vec3, v: f32) -> Vec2 {
        let det = du.x * dv.y - du.y * dv.x;
        if !det.is_finite() || det.abs() < constant("STRAND_AREA")[0] {
            return Vec2::ZERO;
        }
        let edge = (d[1] * du.x - d[0] * du.y) / det;
        let climb = edge - n * n.dot(edge);
        let size = climb.abs().max_element();
        if !climb.is_finite() || size <= 1e-20 {
            return Vec2::ZERO;
        }
        let agree = (climb / size).normalize().dot(bone);
        let ease = |name: &str, x: f32| {
            let edges = constant(name);
            smoothstep(edges[0], edges[1], x)
        };
        let steep = du.abs().max_element().min(dv.abs().max_element());
        let width = (dv.x.abs() + dv.y.abs()).min(constant("FOOTPRINT_LIMIT")[0]);
        let slack = constant("ROOT_UNIT_SLACK")[0].max(width);
        let trust = ease("STRAND_ALIGN", agree.abs())
            * ease("STRAND_SLOPE", steep)
            * ease("STRAND_SINE", det.abs() / du.length() / dv.length())
            * (1. - smoothstep(0., slack, (-v).max(v - 1.)));
        Vec2::new(if agree > 0. { 1. } else { 0. }, trust)
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Map {
        Longitudinal,
        Reversed,
        /// Turned in the sheet's plane by this many degrees.
        Rotated(f32),
        Tiled,
        Collapsed,
        Missing,
    }

    /// A lock 0.04 m wide and 0.6 m long that hangs from the crown.
    const WIDTH_M: f32 = 0.04;
    const LENGTH_M: f32 = 0.6;

    /// `silk.custom` for bundled painted, imported and bundled Yura hair.
    const PAINTED: u32 = 0;
    const IMPORTED: u32 = 1;
    const YURA: u32 = 2;

    /// Ring visibility `rooted` at `down` metres from the top of the lock, on a
    /// pixel `px` metres wide where the normal rises `rise` above the horizon,
    /// plus what the original path gives there.
    fn rooted(custom: u32, map: Map, down: f32, px: f32, rise: f32) -> (f32, f32) {
        let uv = |x: f32, down: f32| {
            let (u, v) = (x / WIDTH_M + 0.5, down / LENGTH_M);
            match map {
                Map::Longitudinal | Map::Missing => Vec2::new(u, v),
                Map::Reversed => Vec2::new(u, 1. - v),
                Map::Rotated(deg) => {
                    Vec2::from_angle(deg.to_radians()).rotate(Vec2::new(u - 0.5, v - 0.5)) + 0.5
                }
                Map::Tiled => Vec2::new(u, v + 2.),
                Map::Collapsed => Vec2::new(u, 0.5),
            }
        };
        // Screen x runs across the lock and screen y down it.
        let (dx, dy) = (Vec3::X * px, Vec3::NEG_Y * px);
        let here = uv(0., down);
        let (a, b) = (uv(px, down) - here, uv(0., down + px) - here);
        let (du, dv) = (Vec2::new(a.x, b.x), Vec2::new(a.y, b.y));
        let from = |v_slope: Vec2, v: f32| {
            let area = (a.x * v_slope.y - v_slope.x * b.x).abs().max(1e-12);
            v * (dy * a.x - dx * b.x).length() / area
        };
        // The front of the lock. Its bone axis is head-up on the surface.
        let n = Vec3::Z;
        let sense = root_sense([dx, dy], du, dv, n, Vec3::Y, here.y);
        // `root_distance_m` on uv and on (u, 1 - v), whose dv is negated.
        let head_m = from(Vec2::new(a.y, b.y), here.y);
        let tail_m = {
            let area = (a.x * -b.y - -a.y * b.x).abs().max(1e-12);
            (1. - here.y) * (dy * a.x - dx * b.x).length() / area
        };
        let imported = custom == IMPORTED;
        let root_m = if imported && sense.x > 0.5 {
            tail_m
        } else {
            head_m
        };
        let fade = |m: f32| 1. - smoothstep(0.12, 0.28, m);
        let edges = constant("CROWN_ENVELOPE");
        let envelope = smoothstep(edges[0], edges[1], rise);
        let sheet = map != Map::Missing;
        let gate = |m: f32| {
            if sheet && custom != PAINTED {
                fade(m)
            } else {
                1.
            }
        };
        let trust = if sheet { sense.y } else { 0. };
        let ring = if imported {
            envelope + (gate(root_m) - envelope) * trust
        } else {
            gate(root_m)
        };
        (ring, gate(head_m))
    }

    #[test]
    fn hair_roots_stay_bounded_on_every_map_and_match_on_the_validated_path() {
        const PIXELS_M: [f32; 3] = [0.000_5, 0.002, 0.008];
        let maps = [
            Map::Longitudinal,
            Map::Reversed,
            Map::Rotated(90.),
            Map::Tiled,
            Map::Collapsed,
            Map::Missing,
        ];
        let mut bounded = 0;
        for map in maps {
            for px in PIXELS_M {
                let fine = [0.02, 0.1, 0.2, 0.3, 0.55].into_iter().all(|down| {
                    [-1., 0.1, 0.4, 1.].into_iter().all(|rise| {
                        let (ring, _) = rooted(IMPORTED, map, down, px, rise);
                        ring.is_finite() && (0. ..=1.).contains(&ring)
                    })
                });
                assert!(fine, "{map:?} at {px} m");
                bounded += 1;
            }
        }
        assert_eq!(bounded, 18);

        for px in PIXELS_M {
            for step in 0..=55 {
                let down = step as f32 * 0.01;
                // A sheet that already read correctly is untouched.
                for rise in [-1., 0.1, 1.] {
                    let (ring, before) = rooted(IMPORTED, Map::Longitudinal, down, px, rise);
                    assert_eq!(ring, before, "{down} m, {px} m");
                    let (turned, _) = rooted(IMPORTED, Map::Reversed, down, px, rise);
                    assert!((turned - ring).abs() < 0.02, "{down} {px} {turned} {ring}");
                }
                // Sheets with no readable root follow the head, not v.
                for map in [Map::Rotated(90.), Map::Tiled, Map::Collapsed, Map::Missing] {
                    let [low, high] = [0.1, 1.].map(|rise| rooted(IMPORTED, map, down, px, rise).0);
                    assert_eq!((low, high), (0., 1.), "{map:?} {down} {px}");
                }
            }
        }
        // Turning a sheet passes from one reading to the other without a step.
        // The lock is 15 times longer than wide, so near a quarter turn the
        // direction of v swings fast: take tenths of a degree.
        for down in [0.05, 0.2, 0.4] {
            let at = |tenth: u32| {
                let map = Map::Rotated(tenth as f32 / 10.);
                rooted(IMPORTED, map, down, 0.002, 0.4).0
            };
            // Where the middle of the turned lock stays on the unit tile.
            let on_tile = |tenth: u32| {
                let cos = (tenth as f32 / 10.).to_radians().cos();
                (0. ..=1.).contains(&(cos * (down / LENGTH_M - 0.5) + 0.5))
            };
            for tenth in (0..3600).filter(|&t| on_tile(t) && on_tile(t + 1)) {
                let step = (at(tenth + 1) - at(tenth)).abs();
                assert!(step < 0.2, "{down} m, {tenth} tenths: {step}");
            }
        }
    }

    #[test]
    fn bundled_hair_keeps_its_prior_root_fade_on_reversed_triangles() {
        let maps = [
            Map::Longitudinal,
            Map::Reversed,
            Map::Rotated(90.),
            Map::Tiled,
            Map::Collapsed,
            Map::Missing,
        ];
        for map in maps {
            for px in [0.000_5, 0.002, 0.008] {
                for down in [0.02, 0.1, 0.2, 0.3, 0.55] {
                    for rise in [-1., 0.1, 0.4, 1.] {
                        for custom in [YURA, PAINTED] {
                            let (ring, before) = rooted(custom, map, down, px, rise);
                            assert_eq!(ring, before, "{custom} {map:?} {down} {px} {rise}");
                        }
                        assert_eq!(rooted(PAINTED, map, down, px, rise).0, 1.);
                    }
                }
            }
        }
        // Near the tip of a reversed triangle, Yura still measures from v = 0,
        // while imported hair finds the root at v = 1.
        let at = |custom| rooted(custom, Map::Reversed, 0.55, 0.002, 1.).0;
        assert_eq!((at(YURA), at(IMPORTED), at(PAINTED)), (1., 0., 1.));
    }

    #[test]
    fn hair_root_mirrors_match_the_shader() {
        let shader = shader().replace("\r\n", "\n");
        for line in [
            "let slack = max(ROOT_UNIT_SLACK, min(abs(dv.x) + abs(dv.y), FOOTPRINT_LIMIT));",
            "let tiled = smoothstep(0.0, slack, max(-v, v - 1.0));",
            "return vec2<f32>(select(0.0, 1.0, dot(read.xyz, bone) > 0.0), read.w * (1.0 - tiled));",
            "let slopes = transpose(mat2x2<f32>(dpdx(uv), dpdy(uv)));",
            "let imported = silk.custom == 1u;",
            "let root_m = select(head_m, tail_m, imported && rooting.x > 0.5);",
            "let envelope = box_ramp(CROWN_ENVELOPE.x, CROWN_ENVELOPE.y, rise, min(fwidth(rise), FOOTPRINT_LIMIT));",
            "let trust = select(0.0, rooting.y, sheet);",
            "rooted = select(rooted, mix(envelope, rooted, trust), imported);",
            "let tail_m = root_distance_m(in.point, vec2<f32>(uv.x, 1.0 - uv.y));",
        ] {
            assert_eq!(shader.matches(line).count(), 1, "{line}");
        }
        let body = shader.split_once("fn root_sense(").unwrap().1;
        let body = body.split_once("\n}").unwrap().0;
        assert!(body.contains("let read = strand_read(dx, dy, du, dv, n, bone);"));
        assert_eq!(shader.matches(" root_sense(").count(), 2);
        assert_eq!(shader.matches(" root_axis(").count(), 2);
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
    fn unsupported_portraits_have_no_contrast() {
        // A face in the left 30 columns, shaded unless one value is given, then a
        // backdrop.
        let portrait = |face: fn(u32) -> u8, backdrop: u8| {
            let shown = RgbImage::from_fn(100, 100, |x, y| {
                image::Rgb([if x < 30 { face(y) } else { backdrop }; 3])
            });
            // Differs from every face pixel, so the whole face counts.
            let empty = RgbImage::from_pixel(100, 100, image::Rgb([backdrop; 3]));
            contrast([&shown, &shown, &empty])
        };
        let shaded: fn(u32) -> u8 = |y| 180 + (y % 40) as u8;
        let good = portrait(shaded, 40);
        assert_eq!((good.face_px, good.background_px), (3000, 7000));
        assert!(good.ratio().unwrap() > MIN_FACE_CONTRAST);
        // A dim face is measured and left to the limit.
        assert!(portrait(|y| 60 + (y % 4) as u8, 40).ratio().is_ok());

        assert_eq!(portrait(shaded, 0).ratio(), Err("black backdrop"));
        assert_eq!(portrait(|_| 200, 40).ratio(), Err("flat face"));
        assert_eq!(
            portrait(|y| if y < 60 { 255 } else { 200 }, 40).ratio(),
            Err("face mostly blown out")
        );
        assert!(
            portrait(|y| if y < 40 { 255 } else { 200 }, 40)
                .ratio()
                .is_ok()
        );

        let few = Contrast {
            face_px: MIN_PORTRAIT_PX - 1,
            ..good
        };
        assert_eq!(few.ratio(), Err("too few face pixels"));
        let crowded = Contrast {
            face_px: 3000,
            background_px: 0,
            background: 0.,
            ..few
        };
        assert_eq!(crowded.ratio(), Err("too few backdrop pixels"));
        let other = flat(40);
        let unlike = contrast([&other, &RgbImage::new(100, 100), &other]);
        assert_eq!(unlike.ratio(), Err("too few face pixels"));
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
                    assert_eq!(read.geometrically_readable(), read.gap_px >= 2., "{name}");
                    if let Some(last) = last {
                        assert!(read.gap_px < last.gap_px, "{name} after {last:?}");
                        assert!(
                            read.min_edge_px() < last.min_edge_px(),
                            "{name} after {last:?}"
                        );
                    }
                    println!("{name}");
                    table[s][d][a] = read.gap_px;
                    unreadable += usize::from(!read.geometrically_readable());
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
        assert_eq!(badge_geometry().len(), observations);
    }

    #[test]
    fn a_flat_view_measures_the_badge_by_hand() {
        // Square on, 5 m away, no wind. Nearer rings are drawn larger.
        let badge = street::badge_pose();
        let eye = badge.translation + Vec3::X * 5.;
        let eye = Transform::from_translation(eye).looking_at(badge.translation, Vec3::Y);
        let read = read_badge(&Sight { eye, fov: FOV }, &badge, &[]).unwrap();
        let at = |ring: Vec2| ring.x * SIZE.1 as f32 / 2. / (FOV / 2.).tan() / (5. - ring.y);
        // The camera sees the field between the foot of the rim and the boss.
        let gap = at(street::BADGE_FIELD_OUT_M) - at(street::BADGE_FIELD_IN_M);
        let edge = at(street::BADGE_EDGE_M) - at(street::BADGE_FIELD_OUT_M);
        assert!((read.gap_px - gap).abs() < 0.01, "{} {gap}", read.gap_px);
        for px in read.edge_px {
            assert!((px - edge).abs() < 0.01, "{px} {edge}");
        }
        // The control: a sign put up in mirror writing.
        let mut flipped = badge;
        flipped.scale.z = -1.;
        let read = read_badge(&Sight { eye, fov: FOV }, &flipped, &[]).unwrap();
        assert!(read.mirrored && read.gap_px >= MIN_GAP_PX && !read.geometrically_readable());
    }

    #[test]
    fn strips_match_the_nearest_of_many_points_on_the_projected_edges() {
        const STEPS: usize = 600;
        let mut observations = 0;
        let mut most_px = 0_f32;
        let mut most_taper_px = 0_f32;
        for side in [1., -1.] {
            for distance in BADGE_DISTANCES_M {
                for angle in BADGE_ANGLES_DEG {
                    let (sight, badge) = badge_view(side, angle, distance);
                    let read = read_badge(&sight, &badge, &[]).unwrap();
                    for (k, px) in read.edge_px.into_iter().enumerate() {
                        // Project points along the solid edges, not their ends.
                        let line = |ring| -> Vec<Vec2> {
                            let [a, b] = [k, k + 1].map(|k| {
                                badge.transform_point(street::badge_corner(ring, side, k))
                            });
                            (0..=STEPS)
                                .map(|i| a.lerp(b, i as f32 / STEPS as f32))
                                .map(|p| sight.project(p).unwrap())
                                .collect()
                        };
                        let outer = line(street::BADGE_EDGE_M);
                        let inner = line(street::BADGE_FIELD_OUT_M);
                        let to_outer = |p: &Vec2| {
                            outer
                                .iter()
                                .map(|q| p.distance(*q))
                                .fold(f32::MAX, f32::min)
                        };
                        let least = inner.iter().map(to_outer).fold(f32::MAX, f32::min);
                        most_px = most_px.max((px - least).abs());
                        most_taper_px = most_taper_px.max(to_outer(&inner[STEPS / 2]) - least);
                        observations += 1;
                    }
                }
            }
        }
        assert_eq!(observations, 144);
        assert!(most_px < 0.01, "{most_px}");
        // Strips taper, so the middle of an edge overstates its narrowest part.
        assert!(most_taper_px > 0.01, "{most_taper_px}");
        println!("{observations} strips within {most_px} px, taper up to {most_taper_px} px");

        // By hand: a landmark that closes on a level edge, then crosses it.
        let edge = [Vec2::ZERO, Vec2::X * 10.];
        let ends = |a, b| [Vec2::new(2., a), Vec2::new(8., b)];
        assert_eq!(strip_px(edge, ends(5., 3.), 1.), 3.);
        assert_eq!(strip_px(edge, ends(-5., -3.), -1.), 3.);
        assert_eq!(strip_px(edge, ends(5., -1.), 1.), 0.);
        // Square to the edge only past its end, so the end is nearest.
        let past = [Vec2::new(13., 4.), Vec2::new(20., 4.)];
        assert_eq!(strip_px(edge, past, 1.), 5.);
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

    #[test]
    fn arcade_screen_clears_the_high_cue_in_both_directions() {
        let screens = [-1.0, 0.0, 1.0].map(|c| Blocker {
            min: Vec3::new(c - 0.5, 0.0, 2.0),
            max: Vec3::new(c + 0.5, 1.5, 3.0),
        });
        let eye = Vec3::new(0.0, 1.0, 0.0);
        let low = [0b11000, 0b00100, 0b00011];
        let (mut hidden, mut clear) = (0, 0);
        for (h, expected) in [(1.0, low), (1.75, low), (2.0, [0; 3])] {
            let points = [-2.0, -1.0, 0.0, 1.0, 2.0].map(|x| Vec3::new(x, h, 4.0));
            for reversed in [false, true] {
                // The leftmost bit is the point at x = -2.
                let masks = screens.map(|screen| {
                    points.iter().fold(0_u8, |mask, &point| {
                        let (from, to) = if reversed { (point, eye) } else { (eye, point) };
                        let hit = screen.hides(from, to);
                        hidden += u32::from(hit);
                        clear += u32::from(!hit);
                        mask << 1 | u8::from(hit)
                    })
                });
                assert_eq!(masks, expected, "h = {h}, reversed = {reversed}");
            }
        }
        assert_eq!((hidden, clear), (20, 70));
    }
}
