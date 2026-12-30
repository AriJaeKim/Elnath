//! Shared opaque lamp paper with a house-local interior on near panes.
use crate::fade::Pane;
use bevy::{
    asset::uuid_handle,
    material::OpaqueRendererMethod,
    mesh::MeshTag,
    pbr::{ExtendedMaterial, MaterialExtension},
    prelude::*,
    render::render_resource::AsBindGroup,
    shader::ShaderRef,
};

const ROOM: Handle<Shader> = uuid_handle!("5e371a20-6df2-4fa7-820e-d780da288ba9");
pub(crate) type RoomMaterial = ExtendedMaterial<StandardMaterial, Room>;

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub(crate) struct Room {
    #[uniform(100)]
    near_m: f32,
    #[uniform(100)]
    fade_end_m: f32,
    #[uniform(100)]
    fresnel_f0: f32,
    #[uniform(100)]
    feather: f32,
}

impl MaterialExtension for Room {
    fn fragment_shader() -> ShaderRef {
        ROOM.into()
    }

    fn prepass_fragment_shader() -> ShaderRef {
        crate::fade::PREPASS.into()
    }
}

pub(crate) fn register(app: &mut App) {
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(
            ROOM.id(),
            Shader::from_wesl(
                concat!(include_str!("room.wesl"), "\n", include_str!("fade.wgsl")),
                "elnath_room.wesl",
            ),
        )
        .unwrap();
    app.add_plugins(MaterialPlugin::<RoomMaterial>::default());
}

pub(crate) fn window(paper: &StandardMaterial) -> RoomMaterial {
    RoomMaterial {
        base: StandardMaterial {
            opaque_render_method: OpaqueRendererMethod::Forward,
            ..paper.clone()
        },
        extension: Room {
            near_m: 20.,
            fade_end_m: 28.,
            fresnel_f0: 0.04,
            feather: 0.008,
        },
    }
}

pub(crate) fn footprint([w, _, d]: [u32; 3]) -> Option<MeshTag> {
    let valid = 1..=u32::from(u16::MAX);
    (valid.contains(&w) && valid.contains(&d)).then(|| MeshTag::new(w | (d << 16)))
}

pub(crate) struct Glazing {
    pub paper: Handle<Pane>,
    pub room: Option<Handle<RoomMaterial>>,
}

// Headless scenery fixtures supply only plain paper.
impl From<&Handle<Pane>> for Glazing {
    fn from(paper: &Handle<Pane>) -> Self {
        Self {
            paper: paper.clone(),
            room: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::DVec3;

    fn exit(p: Vec3, ray: Vec3, lo: Vec3, hi: Vec3) -> Option<Vec3> {
        if ray.length() < 1e-6 {
            return None;
        }
        let d = ray.normalize();
        let speed = d.abs();
        let travel = Vec3::select(d.cmpgt(Vec3::ZERO), hi - p, p - lo);
        let time = Vec3::select(
            speed.cmplt(Vec3::splat(1e-6)),
            Vec3::splat(10_000.),
            travel / speed.max(Vec3::splat(1e-6)),
        );
        Some(p + time.min_element() * d)
    }

    // Intersect all six planes in f64 without normalising the direction.
    fn oracle(p: Vec3, ray: Vec3, lo: Vec3, hi: Vec3) -> DVec3 {
        let (p, ray) = (p.as_dvec3(), ray.as_dvec3());
        let mut first = f64::INFINITY;
        for plane in [lo.as_dvec3(), hi.as_dvec3()] {
            for i in 0..3 {
                if ray[i] != 0. {
                    let t = (plane[i] - p[i]) / ray[i];
                    if t > 0. {
                        first = first.min(t);
                    }
                }
            }
        }
        p + first * ray
    }

    #[test]
    fn room_exit_matches_24_double_precision_rays() {
        let mut max_um = 0_f64;
        let mut cases = 0;
        for (floor, top, front) in [(0.26, 2.40, 3.), (2.40, 5.15, 3.45)] {
            let lo = Vec3::new(-3.5, floor, -3.);
            let hi = Vec3::new(3.5, top, front);
            let p = Vec3::new(1.73, floor + 1.32, front - 0.21);
            assert!(exit(p, Vec3::ZERO, lo, hi).is_none());
            for ray in [
                Vec3::X,
                Vec3::NEG_X,
                Vec3::Y,
                Vec3::NEG_Y,
                Vec3::Z,
                Vec3::NEG_Z,
                Vec3::new(1e-7, -1e-7, -1.),
                Vec3::new(0.3, 0.08, -1.),
                Vec3::new(-0.56, -0.25, -1.),
                Vec3::new(0.002, 0.45, -1.),
                Vec3::new(-1., -0.1, -0.52),
                hi - p,
            ] {
                let hit = exit(p, ray, lo, hi).unwrap();
                let um = hit.as_dvec3().distance(oracle(p, ray, lo, hi)) * 1e6;
                assert!(um <= 50., "{ray:?} missed by {um} um");
                max_um = max_um.max(um);
                cases += 1;
            }
        }
        assert_eq!(cases, 24);
        println!("{cases} rays, maximum exit error {max_um:.6} um");
    }

    fn smooth(a: f32, b: f32, x: f32) -> f32 {
        let t = ((x - a) / (b - a)).clamp(0., 1.);
        t * t * (3. - 2. * t)
    }

    const TRIM_SOFT_PER_M: f32 = 0.001;
    const TRIM_MAX_SOFT: f32 = 0.03;

    fn trim(q: Vec3, soft: f32) -> Vec3 {
        let band = |x: f32, centre: f32, half: f32, soft: f32| {
            1. - smooth(-soft, soft, (x - centre).abs() - half)
        };
        let [u, v, k] = q.to_array();
        let rear = 1. - smooth(0., 0.18, k);
        let moulding = rear * band(v, 0.862, 0.01, soft).max(band(v, 0.316, 0.008, soft));
        let d = u.min(1. - u).min(k.min(1. - k));
        let parquet = (1. - smooth(0., 0.02, v))
            * band(d, 0.09, 0.025, soft)
            * (1. - 0.6 * band(d, 0.09, 0.006, soft));
        let oval = ((Vec2::new(u, k) - 0.5) / Vec2::new(0.34, 0.26)).length();
        let wide = soft / 0.26;
        let ceiling =
            smooth(0.98, 1., v) * band(oval, 1., 0.05, wide).max(band(oval, 0.3, 0.06, wide));
        Vec3::new(moulding, parquet, ceiling)
    }

    fn interior(q: Vec3, feather: f32) -> f32 {
        let strip = |x: f32, centre: f32, half: f32| {
            1. - smooth(-feather, feather, (x - centre).abs() - half)
        };
        let [u, v, k] = q.to_array();
        let rear = 1. - smooth(0., 0.18, k);
        let l = 1. / (1. + 12. * q.distance_squared(Vec3::new(0.55, 0.59, 0.12)));
        let w = 1. - smooth(0.32, 0.36, v);
        let r = strip(v, 0.35, 0.016);
        let c = rear
            * strip((u - 0.5).abs(), 0.39, 0.07)
            * strip(v, 0.58, 0.38)
            * (0.82 + 0.18 * (144. * u).cos());
        let s = rear * strip(u, 0.32, 0.14) * strip(v, 0.48, 0.017);
        let b =
            rear * strip(u, 0.31, 0.102) * strip(v, 0.56, 0.064) * (0.74 + 0.26 * (228. * u).cos());
        let t = Vec3::ONE - Vec3::new(0.28, 0.3, 0.18) * trim(q, feather);
        t.element_product()
            * (0.72 + 0.24 * l)
            * (1. - 0.32 * w)
            * (1. - 0.35 * r)
            * (1. - 0.68 * c)
            * (1. - 0.72 * s)
            * (1. - 0.52 * b)
    }

    #[test]
    fn front_and_side_share_a_wall_and_mullions_do_not_reset_the_field() {
        let room = window(&default()).extension;
        let lo = Vec3::new(-3.5, 0.26, -3.);
        let hi = Vec3::new(3.5, 2.40, 3.);
        let target = Vec3::new(-1.42, 1.46, -3.);
        let sample = |p: Vec3, ray: Vec3| {
            let hit = exit(p, ray, lo, hi).unwrap();
            let q = ((hit - lo) / (hi - lo)).clamp(Vec3::ZERO, Vec3::ONE);
            (hit, interior(q, room.feather))
        };
        let front = Vec3::new(1.85, 1.51, 2.8);
        let side = Vec3::new(3.3, 1.45, 0.);
        let (a, m) = sample(front, target - front);
        let (b, n) = sample(side, target - side);
        assert!(a.distance(b) < 5e-6 && (m - n).abs() < 1e-5);
        let eye = front + (front - target) * 0.8;
        let across = |offset| {
            let p = front + Vec3::X * offset;
            sample(p, p - eye)
        };
        let (left, l) = across(-1e-5);
        let (right, r) = across(1e-5);
        assert!(left.distance(right) < 50e-6 && (l - r).abs() < 0.001);
        assert!(across(0.1).0.distance(a) > 0.2);
        let at = |u, v| interior(Vec3::new(u, v, 0.), room.feather);
        for dark in [
            at(0.11, 0.6),
            at(0.5, 0.35),
            at(0.5, 0.1),
            at(0.31, 0.48),
            at(0.31, 0.56),
        ] {
            assert!(dark > 0. && dark < at(0.55, 0.59));
        }
    }

    #[test]
    fn mouldings_parquet_and_ceiling_are_bounded_and_never_overlap() {
        let feather = window(&default()).extension.feather;
        let mut seen = [0_usize; 3];
        for soft in [feather, TRIM_MAX_SOFT] {
            for x in 0..=100 {
                for y in 0..=200 {
                    for z in 0..=100 {
                        let q = Vec3::new(x as f32 / 100., y as f32 / 200., z as f32 / 100.);
                        let t = trim(q, soft);
                        assert!(t.cmpge(Vec3::ZERO).all() && t.cmple(Vec3::ONE).all(), "{q}");
                        let live = t.to_array().map(|c| c > 0.);
                        assert!(live.iter().filter(|&&on| on).count() <= 1, "{q} {t}");
                        for (count, on) in seen.iter_mut().zip(live) {
                            *count += usize::from(on);
                        }
                        // The ovals and border stay off the walls, so faces join.
                        if x == 0 || x == 100 || z == 0 {
                            assert_eq!((t.y, t.z), (0., 0.), "{q}");
                        }
                        let light = interior(q, soft);
                        assert!(light.is_finite() && (0. ..=1.).contains(&light), "{q}");
                    }
                }
            }
        }
        assert!(seen.iter().all(|&count| count > 0), "{seen:?}");
        for (q, zone) in [
            (Vec3::new(0.6, 0.862, 0.), Vec3::X),
            (Vec3::new(0.6, 0.316, 0.), Vec3::X),
            (Vec3::new(0.09, 0., 0.5), Vec3::Y * 0.4),
            (Vec3::new(0.84, 1., 0.5), Vec3::Z),
            (Vec3::new(0.602, 1., 0.5), Vec3::Z),
        ] {
            let t = trim(q, feather);
            assert!(t.abs_diff_eq(zone, 0.05), "{q} {t}");
        }
    }

    #[test]
    fn the_shader_uses_the_tested_trim() {
        let shader = include_str!("room.wesl").replace('\r', "");
        for line in [
            format!("const TRIM_SOFT_PER_M = {TRIM_SOFT_PER_M:?};"),
            format!("const TRIM_MAX_SOFT = {TRIM_MAX_SOFT:?};"),
            "let moulding = rear * max(band(v, 0.862, 0.01, soft), band(v, 0.316, 0.008, soft));"
                .into(),
            "let parquet = (1.0 - smoothstep(0.0, 0.02, v)) * band(d, 0.09, 0.025, soft)".into(),
            "* (1.0 - 0.6 * band(d, 0.09, 0.006, soft));".into(),
            "let oval = length((q.xz - vec2<f32>(0.5)) / vec2<f32>(0.34, 0.26));".into(),
            "* max(band(oval, 1.0, 0.05, wide), band(oval, 0.3, 0.06, wide));".into(),
            "let t = vec3<f32>(1.0) - vec3<f32>(0.28, 0.3, 0.18) * trim(q, soft);".into(),
            "let soft = clamp(TRIM_SOFT_PER_M * ray_m, room.feather, TRIM_MAX_SOFT);".into(),
        ] {
            assert!(shader.contains(&line), "{line}");
        }
    }

    #[test]
    fn valid_tags_and_fade_to_paper_before_the_lod_switch() {
        for size in [[0, 0, 1], [1, 0, 0], [65536, 0, 1], [1, 0, 65536]] {
            assert!(footprint(size).is_none());
        }
        assert_eq!(footprint([1, 0, 65535]).unwrap().value, 0xffff0001);
        assert_eq!(footprint([65535, 0, 1]).unwrap().value, 0x0001ffff);
        let room = window(&default()).extension;
        let weight = |distance| 1. - smooth(room.near_m, room.fade_end_m, distance);
        assert_eq!(
            [0., 20., 24., 28., 30., 100.].map(weight),
            [1., 1., 0.5, 0., 0., 0.]
        );
        let fresnel = |n: f32| room.fresnel_f0 + (1. - room.fresnel_f0) * (1. - n).powi(5);
        assert_eq!([0., 1.].map(fresnel), [1., 0.04]);
    }

    /// Where the one house with the leaf stands in the first world.
    const LEAF_HOUSE_M: Vec3 = Vec3::new(72.0, 9.297, 52.0);
    const LEAF_HOUSE_TOLERANCE_M: f32 = 0.005;
    const LEAF_OFFSET_M: f32 = 0.115;
    const LEAF_HEIGHT_M: f32 = 1.52;
    const LEAF_HALF_M: f32 = 0.065;
    const LEAF_FEATHER_M: f32 = 0.0015;
    const LEAF_FEATHER_PER_M: f32 = 0.001;
    const LEAF_GILT: Vec3 = Vec3::new(0.44, 0.29, 0.11);
    const LEAF_FRONT_COS: f32 = 0.9;
    const LEAF_FIRST_FLOOR_M: f32 = 1.;
    const NOON: Vec3 = Vec3::ONE;

    fn window_x(half_width_m: f32) -> f32 {
        (0.62 * half_width_m).min(half_width_m - 1.045)
    }

    // The functions below mirror room.wesl line by line.
    fn leaf_shape(a: Vec2, feather: f32) -> f32 {
        if a.abs().cmpgt(Vec2::splat(1. + feather)).any() {
            return 0.;
        }
        let x = a.x - 0.3 * a.y * a.y;
        let taper = (1. - a.y) * (a.y + 0.7);
        let half_width = if x > 0. { 0.72 } else { 0.42 } * taper;
        let inside = |distance| 1. - smooth(-feather, feather, distance);
        let blade = inside(x.abs() - half_width);
        let vein = inside((x.abs() - 0.05).max(a.y - 0.5));
        let stem = inside((x.abs() - 0.05).max((a.y + 0.8).abs() - 0.2));
        (blade * (1. - vein)).max(stem)
    }

    /// The leaf's own coordinates for a point on a front pane.
    fn artwork(p: Vec3, normal: Vec3, half_width_m: f32) -> Vec2 {
        let indoors_right = normal.cross(Vec3::Y).normalize();
        let across = p.dot(indoors_right) + window_x(half_width_m) + LEAF_OFFSET_M;
        Vec2::new(-across, p.y - LEAF_HEIGHT_M) / LEAF_HALF_M
    }

    fn is_study_house(base: Vec3) -> bool {
        !(base - LEAF_HOUSE_M)
            .abs()
            .cmpgt(Vec3::splat(LEAF_HOUSE_TOLERANCE_M))
            .any()
    }

    fn leaf_mask(
        base: Vec3,
        p: Vec3,
        normal: Vec3,
        half_width_m: f32,
        floor_m: f32,
        ray_m: f32,
    ) -> f32 {
        if !is_study_house(base) {
            return 0.;
        }
        if normal.z < LEAF_FRONT_COS || floor_m > LEAF_FIRST_FLOOR_M {
            return 0.;
        }
        let feather_m = LEAF_FEATHER_M.max(LEAF_FEATHER_PER_M * ray_m);
        leaf_shape(artwork(p, normal, half_width_m), feather_m / LEAF_HALF_M)
    }

    fn mix(a: Vec3, b: Vec3, t: f32) -> Vec3 {
        a * (1. - t) + b * t
    }

    fn sky(up: f32, hour: Vec3) -> Vec3 {
        Vec3::new(0.21, 0.34, 0.52) * (0.7 + 0.3 * up) * hour
    }

    fn luma(color: Vec3) -> f32 {
        color.dot(Vec3::new(0.2126, 0.7152, 0.0722))
    }

    const HALF: Vec3 = Vec3::new(3.5, 0., 3.);
    const SPAN: [f32; 2] = [0.26, 2.40];

    /// A point on the right front pane, `across` and `up` from the leaf's centre.
    fn on_pane(across: f32, up: f32) -> Vec3 {
        let x = window_x(HALF.x) + LEAF_OFFSET_M + across;
        Vec3::new(x, LEAF_HEIGHT_M + up, HALF.z - 0.36)
    }

    fn rear_hit(p: Vec3, eye: Vec3) -> Vec3 {
        let (lo, hi) = (HALF.with_y(-SPAN[0]) * -1., HALF.with_y(SPAN[1]));
        exit(p, p - eye, lo, hi).unwrap()
    }

    #[test]
    fn the_leaf_reads_the_right_way_round_from_the_street() {
        // Someone in the street faces -Z with +X on their right.
        let eye = Vec3::new(2., 1.6, 6.);
        let right = (-Vec3::Z).cross(Vec3::Y);
        assert_eq!(right, Vec3::X);
        let centre = on_pane(0., 0.);
        assert!(artwork(centre, Vec3::Z, HALF.x).length() < 1e-5);
        let step = artwork(centre + right * LEAF_HALF_M, Vec3::Z, HALF.x);
        assert!(step.abs_diff_eq(Vec2::X, 1e-4), "{step}");
        let step = artwork(centre + Vec3::Y * LEAF_HALF_M, Vec3::Z, HALF.x);
        assert!(step.abs_diff_eq(Vec2::Y, 1e-4), "{step}");
        // The gilder indoors faces +Z and sees the reverse.
        let gilder_right = Vec3::Z.cross(Vec3::Y);
        let step = artwork(centre + gilder_right * LEAF_HALF_M, Vec3::Z, HALF.x);
        assert!(step.abs_diff_eq(Vec2::NEG_X, 1e-4), "{step}");

        // The drawing itself has a side: more gold right of the vein.
        let gold = |mirror: f32| -> [f32; 2] {
            let mut sides = [0.; 2];
            for x in -40..=40 {
                for y in -40..=40 {
                    let at = Vec2::new(x as f32, y as f32) / 40.;
                    let p = on_pane(mirror * at.x * LEAF_HALF_M, at.y * LEAF_HALF_M);
                    let mask =
                        leaf_mask(LEAF_HOUSE_M, p, Vec3::Z, HALF.x, SPAN[0], p.distance(eye));
                    assert!((0. ..=1.).contains(&mask));
                    sides[usize::from(at.x > 0.)] += mask;
                }
            }
            sides
        };
        let [left, right] = gold(1.);
        assert!(left > 0. && right > 1.8 * left, "{left} {right}");
        let [left, right] = gold(-1.);
        assert!(left > 1.8 * right, "a flipped pane reads flipped");
        println!("gold left and right of the leaf's axis: {:?}", gold(1.));
    }

    #[test]
    fn the_leaf_stays_on_the_pane_while_the_room_slides_behind_it() {
        let p = on_pane(0.012, 0.01);
        let eyes = [-1.2, 0., 1.2].map(|x| Vec3::new(p.x + x, 1.6, 6.));
        let masks =
            eyes.map(|eye| leaf_mask(LEAF_HOUSE_M, p, Vec3::Z, HALF.x, SPAN[0], p.distance(eye)));
        assert!(masks[1] > 0.9, "{masks:?}");
        assert!((masks[0] - masks[1]).abs() < 0.05 && (masks[2] - masks[1]).abs() < 0.05);
        let hits = eyes.map(|eye| rear_hit(p, eye));
        // Moving right uncovers more of the left of the room.
        assert!(
            hits[0].x > hits[1].x + 0.5 && hits[1].x > hits[2].x + 0.5,
            "{hits:?}"
        );
        // The leaf leaves the room coordinates alone.
        let q = |eye| ((rear_hit(p, eye) + HALF) / (2. * HALF)).x;
        assert!((q(eyes[0]) - q(eyes[2])).abs() > 0.15);
    }

    #[test]
    fn no_leaf_or_a_full_fade_leaves_the_pane_unchanged() {
        let paper = Vec3::new(1.7, 0.93, 0.31);
        let eye = Vec3::new(1.4, 1.6, 7.);
        let leaf = LEAF_GILT * NOON;
        let mut bare = 0;
        for (p, normal, floor) in [
            (on_pane(0.2, 0.), Vec3::Z, SPAN[0]),
            (on_pane(0., 0.2), Vec3::Z, SPAN[0]),
            (on_pane(0., 0.), Vec3::X, SPAN[0]),
            (on_pane(0., 0.), Vec3::NEG_Z, SPAN[0]),
            (on_pane(0., 0.), Vec3::Y, SPAN[0]),
            (on_pane(0., 0.), Vec3::Z, 2.40),
            (on_pane(0., 0.) * Vec3::new(-1., 1., 1.), Vec3::Z, SPAN[0]),
        ] {
            let mask = leaf_mask(LEAF_HOUSE_M, p, normal, HALF.x, floor, p.distance(eye));
            assert_eq!(mask, 0., "{p} {normal} {floor}");
            for share in [0.2, 0.7, 1.] {
                let room = paper * share;
                for f in [0.04, 0.3, 1.] {
                    let sky = sky(0.4, NOON);
                    let before = mix(room, sky, f);
                    let after = mix(mix(room, leaf, mask), sky, f);
                    assert_eq!(
                        before.to_array().map(f32::to_bits),
                        after.to_array().map(f32::to_bits)
                    );
                    bare += 1;
                }
            }
        }
        assert_eq!(bare, 63);
        // The distance fade is the outer mix, so gold goes with the room.
        let glass = mix(mix(paper * 0.6, leaf, 1.), sky(0.4, NOON), 0.04);
        assert_ne!(glass, paper);
        assert_eq!(mix(paper, glass, 0.), paper);
        // At a grazing angle only the reflected sky is left.
        assert_eq!(mix(mix(paper, leaf, 1.), sky(0., NOON), 1.), sky(0., NOON));
    }

    #[test]
    fn the_leaf_stays_dark_metal_under_the_real_clear_night_palette() {
        use crate::{exposure::paper_emissive_rgba, scenery};
        use elnath_sim::{TimeOfDay, Weather, WorldClock};
        let light = |time| {
            let clock = WorldClock {
                time,
                weather: Weather::Clear,
                ..WorldClock::at(42, 0)
            };
            scenery::hour(scenery::palette(clock).0)
        };
        assert!(light(TimeOfDay::Midday).abs_diff_eq(NOON, 1e-6));
        let night = light(TimeOfDay::Night);
        let leaf = luma(LEAF_GILT * night);
        assert!((leaf - 0.0343).abs() < 5e-4, "{leaf}");
        // The metal only reflects: the hour dims it as much as the sky on the pane.
        assert!(luma(LEAF_GILT) < luma(sky(1., NOON)));
        assert!(leaf < luma(sky(1., night)));
        assert!(leaf < 0.12 * luma(LEAF_GILT), "{leaf}");

        // The lamp paper before the extra gain it gets at night, so the darker case.
        let paper = paper_emissive_rgba(LinearRgba::rgb(4.6, 1.55, 0.22));
        let paper = Vec3::new(paper.red, paper.green, paper.blue);
        let feather = window(&default()).extension.feather;
        let mut least = f32::INFINITY;
        for x in [-1.2, 0., 1.2] {
            for (across, up) in [(-0.06, 0.), (0.06, 0.), (0., -0.06), (0., 0.06), (0., 0.)] {
                let p = on_pane(across, up);
                let hit = rear_hit(p, Vec3::new(p.x + x, 1.6, 6.));
                let lo = Vec3::new(-HALF.x, SPAN[0], -HALF.z);
                let hi = Vec3::new(HALF.x, SPAN[1], HALF.z);
                let room = paper * interior((hit - lo) / (hi - lo), feather);
                let glass = |mask| mix(mix(room, LEAF_GILT * night, mask), sky(0.4, night), 0.04);
                least = least.min(luma(glass(0.)) / luma(glass(1.)));
            }
        }
        // A dark leaf on a lit window, even in front of the darkest furniture.
        assert!(least > 3., "{least}");
        println!("clear night: leaf {leaf:.4}, lit room at least {least:.1} times brighter");
        // Without any light there is no patch of gold.
        assert_eq!(mix(Vec3::ZERO, LEAF_GILT * Vec3::ZERO, 1.), Vec3::ZERO);
    }

    #[test]
    fn one_house_in_the_first_world_has_the_leaf() {
        use crate::{REGION, Valley, facade::tests::bundles};
        use elnath_core::{Region, RegionId};
        let marked = |region: &Region| {
            let houses = Valley::new(region).houses;
            let p = on_pane(0.012, 0.01);
            let count = houses
                .iter()
                .map(|house| Vec3::from_array(house.base.metres()))
                .filter(|&base| leaf_mask(base, p, Vec3::Z, HALF.x, SPAN[0], 4.) > 0.9)
                .count();
            (count, houses.len())
        };
        let first = elnath_worldgen::generate(REGION).unwrap().region;
        let (count, houses) = marked(&first);
        assert_eq!(count, 1);
        assert!(houses > 1);

        // Every region starts its coordinates again, so look for a stray match.
        let mut others = 0;
        for bundle in bundles().iter().filter(|b| b.region.id != REGION) {
            assert_eq!(marked(&bundle.region).0, 0, "{:?}", bundle.region.id);
            others += 1;
        }
        for (x, z) in (-2..=2).flat_map(|x| (-2..=2).map(move |z| (x, z))) {
            let id = RegionId { x, z, ..REGION };
            if id != REGION {
                let region = elnath_worldgen::generate(id).unwrap().region;
                assert_eq!(marked(&region).0, 0, "{id:?}");
                others += 1;
            }
        }
        assert_eq!(others, 63 + 24);
        println!("1 of {houses} houses has the leaf, none in {others} other regions");
    }

    // The shader finds the window from the footprint. Hold it to the real panes of
    // every house, so the study pane can move to any of them.
    #[test]
    fn the_leaf_position_lies_on_a_real_pane_of_every_house() {
        use crate::facade::{Facade, Finish, tests::bundles};
        let mut fronts = 0;
        for house in bundles()
            .iter()
            .flat_map(|b| &b.region.settlement.buildings)
        {
            let half = house.size_mm[0] as f32 / 2000.;
            let near = Facade::build(house).near;
            let glass = near.iter().find(|p| p.finish == Finish::Glass).unwrap();
            let read = |attribute| {
                glass
                    .mesh
                    .attribute(attribute)
                    .unwrap()
                    .as_float3()
                    .unwrap()
            };
            let points = read(Mesh::ATTRIBUTE_POSITION);
            let normals = read(Mesh::ATTRIBUTE_NORMAL);
            let faces: Vec<_> = points
                .as_chunks::<3>()
                .0
                .iter()
                .zip(normals.as_chunks::<3>().0)
                .filter(|(_, n)| n[0][2] > LEAF_FRONT_COS)
                .map(|(face, _)| face.map(|p| Vec3::from_array(p).xy()))
                .collect();
            let covered = |at: Vec2| {
                faces.iter().any(|[a, b, c]| {
                    let turn = |a: Vec2, b: Vec2| (b - a).perp_dot(at - a) >= -1e-6;
                    turn(*a, *b) && turn(*b, *c) && turn(*c, *a)
                })
            };
            let centre = Vec2::new(window_x(half) + LEAF_OFFSET_M, LEAF_HEIGHT_M);
            for corner in [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.], [0., 0.]] {
                let at = centre + Vec2::from(corner) * LEAF_HALF_M;
                assert!(covered(at), "{:?} misses at {at}", house.size_mm);
            }
            fronts += 1;
        }
        assert!(fronts > 400);
        println!("{fronts} houses have a pane where the leaf would lie");
    }

    #[test]
    fn the_shader_uses_the_tested_leaf() {
        let shader = include_str!("room.wesl");
        for (name, value) in [
            ("HOUSE_TOLERANCE_M", LEAF_HOUSE_TOLERANCE_M),
            ("WINDOW_SHARE", 0.62),
            ("WINDOW_INSET_M", 1.045),
            ("OFFSET_M", LEAF_OFFSET_M),
            ("HEIGHT_M", LEAF_HEIGHT_M),
            ("HALF_M", LEAF_HALF_M),
            ("FEATHER_M", LEAF_FEATHER_M),
            ("FEATHER_PER_M", LEAF_FEATHER_PER_M),
            ("FRONT_COS", LEAF_FRONT_COS),
            ("FIRST_FLOOR_M", LEAF_FIRST_FLOOR_M),
        ] {
            let line = format!("const LEAF_{name} = {value:?};");
            assert!(shader.contains(&line), "{line}");
        }
        let [x, y, z] = LEAF_HOUSE_M.to_array();
        let line = format!("const LEAF_HOUSE_M = vec3<f32>({x:?}, {y:?}, {z:?});");
        assert!(shader.contains(&line), "{line}");
        for line in [
            "if any(abs(base - LEAF_HOUSE_M) > vec3<f32>(LEAF_HOUSE_TOLERANCE_M)) {",
            "let mask = leaf_mask(base, p, normal, half_m.x, span.x, ray_m);",
            "const LEAF_GILT = vec3<f32>(0.44, 0.29, 0.11);",
            "let x = a.x - 0.3 * a.y * a.y;",
            "let taper = (1.0 - a.y) * (a.y + 0.7);",
            "select(0.42, 0.72, x > 0.0) * taper",
            "let art = vec2<f32>(-across, p.y - LEAF_HEIGHT_M) / LEAF_HALF_M;",
            "let leaf = LEAF_GILT * hour();",
            "return mix(mix(paper * interior(q, soft), leaf, mask), sky, f);",
            "lit = vec4<f32>(mix(paper.rgb, glass, weight), paper.a);",
        ] {
            assert!(shader.contains(line), "{line}");
        }
        // No texture is read for it.
        assert!(!shader.contains("textureSample") && !shader.contains("textureLoad"));
    }
}
