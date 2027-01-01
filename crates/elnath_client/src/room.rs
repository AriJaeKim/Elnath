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
    #[uniform(100)]
    pub(crate) air: crate::atmosphere::Air,
}

impl MaterialExtension for Room {
    fn fragment_shader() -> ShaderRef {
        ROOM.into()
    }

    fn prepass_fragment_shader() -> ShaderRef {
        crate::fade::PREPASS.into()
    }
}

const SHADER_SOURCE: &str = concat!(
    include_str!("room.wesl"),
    "\n",
    include_str!("fade.wgsl"),
    "\n",
    include_str!("mist.wgsl")
);

pub(crate) fn register(app: &mut App) {
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(
            ROOM.id(),
            Shader::from_wesl(SHADER_SOURCE, "elnath_room.wesl"),
        )
        .unwrap();
    app.add_plugins(MaterialPlugin::<RoomMaterial>::default());
}

pub(crate) fn window(paper: &StandardMaterial) -> RoomMaterial {
    RoomMaterial {
        base: StandardMaterial {
            opaque_render_method: OpaqueRendererMethod::Forward,
            // room.wesl applies the world veil before Bevy post-processing.
            fog_enabled: false,
            ..paper.clone()
        },
        extension: Room {
            near_m: 20.,
            fade_end_m: 28.,
            fresnel_f0: 0.04,
            feather: 0.008,
            air: crate::atmosphere::Air::NEUTRAL,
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
        let t = time.min_element().max(0.);
        (t > 0.).then_some(p + t * d)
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
    fn room_wesl_parses_with_shared_shader_modules() {
        // Bevy returns an empty import list if the WESL translation unit fails to parse.
        let shader = Shader::from_wesl(SHADER_SOURCE, "elnath_room.wesl");
        assert!(!shader.imports.is_empty());
    }

    #[test]
    fn backward_exits_skip_the_room_and_reflection() {
        for axis in [
            Vec3::X,
            Vec3::Y,
            Vec3::Z,
            Vec3::NEG_X,
            Vec3::NEG_Y,
            Vec3::NEG_Z,
        ] {
            for distance in [1., 1.0001, 2.] {
                let p = axis * distance;
                assert!(exit(p, axis, -Vec3::ONE, Vec3::ONE).is_none());
                assert!(
                    exit(p, -axis, -Vec3::ONE, Vec3::ONE)
                        .unwrap()
                        .distance(-axis)
                        < 1e-6
                );
            }
        }
        let shader = include_str!("room.wesl");
        let (_, tail) = shader
            .split_once("let exit_t = max(0.0, min(times.x, min(times.y, times.z)));")
            .unwrap();
        let guard = tail.split_once("let hit =").unwrap().0;
        assert!(guard.contains("if exit_t <= 0.0") && guard.contains("return paper;"));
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
        interior_in(q, feather, false)
    }

    fn interior_in(q: Vec3, feather: f32, study: bool) -> f32 {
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
        let books = if study && theatre_bay(q.xy()) {
            0.
        } else {
            rear
        };
        let b = books
            * strip(u, 0.31, 0.102)
            * strip(v, 0.56, 0.064)
            * (0.74 + 0.26 * (228. * u).cos());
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
            "return mix(mix(room_color, leaf, mask), sky, f);",
            "lit = vec4<f32>(mix(paper.rgb, glass, weight), paper.a);",
        ] {
            assert!(shader.contains(line), "{line}");
        }
        // No texture is read for it.
        assert!(!shader.contains("textureSample") && !shader.contains("textureLoad"));
    }

    const THEATRE_MIN: Vec2 = Vec2::new(0.2, 0.497);
    const THEATRE_MAX: Vec2 = Vec2::new(0.44, 0.72);
    const FRONT_Z: f32 = 0.08;
    const REAR_Z: f32 = 0.04;
    const PARALLEL: f32 = 0.0001;
    const SOFT_M: f32 = 0.002;
    const SOFT_PER_M: f32 = 0.0005;
    const INK: Vec3 = Vec3::new(0.07, 0.07, 0.1);
    const OXBLOOD: Vec3 = Vec3::new(0.3, 0.05, 0.05);
    const GOLD: Vec3 = Vec3::new(0.55, 0.38, 0.14);
    const PALE: Vec3 = Vec3::new(0.95, 0.93, 0.9);
    const SHELF: f32 = 0.28;
    const PAPER: Vec3 = Vec3::new(1.7, 0.93, 0.31);
    /// Half the height of a 1080p frame over the tangent of half the camera's 55 degrees.
    fn focal_px() -> f32 {
        540. / 27.5_f32.to_radians().tan()
    }

    fn theatre_bay(at: Vec2) -> bool {
        at.cmpge(THEATRE_MIN).all() && at.cmple(THEATRE_MAX).all()
    }

    fn study_room(base: Vec3, floor_m: f32) -> bool {
        is_study_house(base) && floor_m <= LEAF_FIRST_FLOOR_M
    }

    fn theatre_lamp(q: Vec3) -> f32 {
        0.72 + 0.24 / (1. + 12. * q.distance_squared(Vec3::new(0.55, 0.59, 0.12)))
    }

    fn card_hit(p: Vec3, d: Vec3, lo: Vec3, hi: Vec3, exit_t: f32, z: f32) -> Option<(Vec2, f32)> {
        if d.z.abs() < PARALLEL {
            return None;
        }
        let t = (lo.z + (hi.z - lo.z) * z - p.z) / d.z;
        if t <= 0. || t > exit_t {
            return None;
        }
        let q = (p + t * d - lo) / (hi - lo);
        theatre_bay(q.xy()).then(|| {
            let a = (q.xy() - THEATRE_MIN) / (THEATRE_MAX - THEATRE_MIN);
            (a, theatre_lamp(q.xy().extend(z)))
        })
    }

    fn cut(distance_m: f32, soft_m: f32) -> f32 {
        1. - smooth(-soft_m, soft_m, distance_m)
    }

    fn cut_box(a: Vec2, centre: Vec2, half: Vec2, size_m: Vec2) -> f32 {
        (((a - centre).abs() - half) * size_m).max_element()
    }

    fn lay(under: Vec4, pigment: Vec3, cover: f32) -> Vec4 {
        under * (1. - cover) + pigment.extend(1.) * cover
    }

    fn front_card(a: Vec2, size_m: Vec2, soft_m: f32) -> Vec4 {
        let edge = 0.5 - (a.x - 0.5).abs();
        let dome = 1. - 4. * (a.x - 0.5) * (a.x - 0.5);
        let wing = (edge - (0.13 + 0.05 * a.y * a.y + 0.012 * (19. * a.y).cos())) * size_m.x;
        let lintel = (0.66 + 0.18 * dome - a.y) * size_m.y;
        let crest = (a.y - (0.84 + 0.16 * dome)) * size_m.y;
        let opening = wing.min(lintel);
        let sheet = crest.max(opening);
        let mut card = lay(Vec4::ZERO, OXBLOOD, cut(sheet, soft_m));
        card = lay(card, GOLD, cut(sheet.max(-0.014 - opening), soft_m));
        card = lay(card, INK, cut(sheet.max((edge - 0.05) * size_m.x), soft_m));
        let line = (edge - 0.05).abs() * size_m.x - 0.006;
        card = lay(card, GOLD, cut(crest.max(line), soft_m));
        lay(card, GOLD, cut((a.y - 0.06) * size_m.y, soft_m))
    }

    fn rear_card(a: Vec2, size_m: Vec2, soft_m: f32) -> Vec4 {
        let x = (a.x - 0.5).abs();
        let dome = 1. - 4. * (a.x - 0.5) * (a.x - 0.5);
        let drop = ((x - 0.44) * size_m.x).max((a.y - (0.8 + 0.15 * dome)) * size_m.y);
        let mut card = lay(Vec4::ZERO, INK, cut(drop, soft_m));
        let wing = (0.44 - x - (0.06 + 0.12 * (1. - a.y))) * size_m.x;
        card = lay(card, OXBLOOD, cut(drop.max(wing), soft_m));
        let m = Vec2::new(x, a.y);
        let part = |cx, cy, hx, hy| cut_box(m, Vec2::new(cx, cy), Vec2::new(hx, hy), size_m);
        let seat = part(0., 0.3, 0.085, 0.032);
        let legs = part(0.07, 0.13, 0.012, 0.16);
        let posts = part(0.066, 0.49, 0.012, 0.19);
        let rail = part(0., 0.66, 0.08, 0.04);
        let splat = part(0., 0.48, 0.022, 0.16);
        let chair = seat.min(legs).min(posts.min(rail.min(splat)));
        card = lay(card, PALE, cut(chair, soft_m));
        let finial = part(0.066, 0.73, 0.014, 0.028);
        let welt = part(0., 0.325, 0.085, 0.01);
        lay(card, GOLD, cut(finial.min(welt), soft_m))
    }

    #[allow(clippy::too_many_arguments)]
    fn theatre(
        rear: Vec3,
        paper: Vec3,
        p: Vec3,
        d: Vec3,
        lo: Vec3,
        hi: Vec3,
        exit_t: f32,
        ray_m: f32,
    ) -> Vec3 {
        if d.z > -PARALLEL {
            return rear;
        }
        let size_m = (THEATRE_MAX - THEATRE_MIN) * (hi.xy() - lo.xy());
        let soft_m = SOFT_M.max(SOFT_PER_M * ray_m);
        let mut color = rear;
        if let Some((a, light)) = card_hit(p, d, lo, hi, exit_t, REAR_Z) {
            let ink = rear_card(a, size_m, soft_m);
            color = color * (1. - ink.w) + paper * ink.truncate() * light;
        }
        if d.y > PARALLEL {
            let t = (lo.y + (hi.y - lo.y) * THEATRE_MIN.y - p.y) / d.y;
            let q = (p + t * d - lo) / (hi - lo);
            if t > 0.
                && t <= exit_t
                && q.x >= THEATRE_MIN.x
                && q.x <= THEATRE_MAX.x
                && q.z <= FRONT_Z
            {
                color = paper * SHELF * theatre_lamp(q);
            }
        }
        if let Some((a, light)) = card_hit(p, d, lo, hi, exit_t, FRONT_Z) {
            let ink = front_card(a, size_m, soft_m);
            color = color * (1. - ink.w) + paper * ink.truncate() * light;
        }
        color
    }

    /// The ground-floor box of the study house, as the shader builds it from the tag.
    fn study_box() -> (Vec3, Vec3) {
        let region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        let house = region
            .settlement
            .buildings
            .iter()
            .find(|house| is_study_house(Vec3::from_array(house.base.metres())))
            .expect("study house");
        let half = Vec2::new(house.size_mm[0] as f32, house.size_mm[2] as f32) / 2000.;
        (
            Vec3::new(-half.x, SPAN[0], -half.y),
            Vec3::new(half.x, SPAN[1], half.y),
        )
    }

    /// A point in box units, in metres around the house.
    fn in_box((lo, hi): (Vec3, Vec3), u: f32, v: f32, k: f32) -> Vec3 {
        lo + (hi - lo) * Vec3::new(u, v, k)
    }

    fn on_card(room: (Vec3, Vec3), a: Vec2, z: f32) -> Vec3 {
        let at = THEATRE_MIN + a * (THEATRE_MAX - THEATRE_MIN);
        in_box(room, at.x, at.y, z)
    }

    struct Seen {
        with: Vec3,
        without: Vec3,
        rear: Vec3,
        front_hit: Option<(Vec2, f32)>,
        back_hit: Option<(Vec2, f32)>,
        q: Vec3,
    }

    /// The pane's room as seen along the line from `eye` to `target`, with the
    /// theatre (`with`) and with the books (`without`).
    fn look(room: (Vec3, Vec3), eye: Vec3, target: Vec3) -> Seen {
        let (lo, hi) = room;
        let d = (target - eye).normalize();
        // The glass is the front face of the box.
        let p = eye + d * ((hi.z - eye.z) / d.z);
        let hit = exit(p, d, lo, hi).unwrap();
        let exit_t = hit.distance(p);
        let q = ((hit - lo) / (hi - lo)).clamp(Vec3::ZERO, Vec3::ONE);
        let feather = window(&default()).extension.feather;
        let rear = PAPER * interior_in(q, feather, true);
        Seen {
            with: theatre(rear, PAPER, p, d, lo, hi, exit_t, p.distance(eye)),
            without: PAPER * interior(q, feather),
            rear,
            front_hit: card_hit(p, d, lo, hi, exit_t, FRONT_Z),
            back_hit: card_hit(p, d, lo, hi, exit_t, REAR_Z),
            q,
        }
    }

    #[test]
    fn the_nearer_card_covers_the_farther_one_and_the_rear_wall() {
        let room = study_box();
        let size_m = (THEATRE_MAX - THEATRE_MIN) * (room.1.xy() - room.0.xy());
        // Straight in: both cards and the wall share x and y.
        let straight = |a: Vec2| {
            let target = on_card(room, a, FRONT_Z);
            look(room, target.with_z(room.1.z + 2.), target)
        };
        let flat = |a: Vec2, pigment: Vec3, z: f32| {
            let seen = straight(a);
            let want = PAPER * pigment * theatre_lamp(on_card_q(a, z));
            assert!(
                seen.with.abs_diff_eq(want, 1e-4),
                "{a} {} {want}",
                seen.with
            );
        };
        fn on_card_q(a: Vec2, z: f32) -> Vec3 {
            (THEATRE_MIN + a * (THEATRE_MAX - THEATRE_MIN)).extend(z)
        }
        // The front wing over the rear card, which is opaque behind it.
        let wing = Vec2::new(0.09, 0.4);
        assert_eq!(rear_card(wing, size_m, SOFT_M).w, 1.);
        flat(wing, OXBLOOD, FRONT_Z);
        // The arch over the backdrop.
        let arch = Vec2::new(0.3, 0.9);
        assert_eq!(rear_card(arch, size_m, SOFT_M).w, 1.);
        flat(arch, OXBLOOD, FRONT_Z);
        // Through the opening: the chair, the inner wing and the backdrop.
        for (a, pigment) in [
            (Vec2::new(0.5, 0.48), PALE),
            (Vec2::new(0.18, 0.2), OXBLOOD),
            (Vec2::new(0.3, 0.5), INK),
        ] {
            assert_eq!(front_card(a, size_m, SOFT_M).w, 0., "{a}");
            flat(a, pigment, REAR_Z);
            assert!(!straight(a).with.abs_diff_eq(straight(a).rear, 0.02), "{a}");
        }
        // Above both silhouettes the wall shows.
        let corner = straight(Vec2::new(0.02, 0.97));
        assert_eq!(corner.with, corner.rear);
    }

    #[test]
    fn the_theatre_stands_on_the_shelf_from_any_height() {
        let room = study_box();
        let height = room.1.y - room.0.y;
        let size_m = (THEATRE_MAX - THEATRE_MIN) * (room.1.xy() - room.0.xy());
        // The painted shelf, strip(v, 0.48, 0.017), ends where the cards begin.
        assert!((0.48 + 0.017 - THEATRE_MIN.y).abs() < 1e-6);
        // Both footed pieces are opaque down to the clip line.
        for x in 0..=100 {
            let a = Vec2::new(x as f32 / 100., 0.);
            assert_eq!(front_card(a, size_m, SOFT_M).w, 1., "{a}");
        }
        for x in [-0.07, 0.07] {
            assert_eq!(rear_card(Vec2::new(0.5 + x, 0.), size_m, SOFT_M).w, 1.);
        }
        let mut worst_px = 0.0_f32;
        let mut rays = 0;
        for distance in [2., 4., 8.] {
            for eye_y in [0.5, 0.9, 1.3, 1.6, 2.2, 3.5] {
                for a_x in [0.03, 0.25, 0.5, 0.75, 0.97] {
                    let foot = on_card(room, Vec2::new(a_x, 0.), FRONT_Z);
                    let eye = Vec3::new(foot.x, eye_y, room.1.z + distance);
                    // Sweep a column of pixels about the foot, a quarter pixel apart.
                    let px_m = eye.distance(foot) / focal_px();
                    let mut bare = 0;
                    for step in -80..=80 {
                        let target = foot + Vec3::Y * (step as f32 * 0.25 * px_m);
                        let seen = look(room, eye, target);
                        // Lit wall above the shelf, where paper should stand.
                        let above = (seen.q.y - THEATRE_MIN.y) * height > 1e-4;
                        let near_foot = seen.front_hit.is_none_or(|(a, _)| a.y * size_m.y < 0.01);
                        let below = target.y < foot.y + 0.005;
                        if above && near_foot && below && seen.with == seen.rear {
                            bare += 1;
                        } else {
                            bare = 0;
                        }
                        worst_px = worst_px.max(bare as f32 * 0.25);
                        rays += 1;
                    }
                }
            }
        }
        assert!(worst_px <= 1., "{worst_px}");
        println!("{rays} rays, widest gap under the theatre {worst_px} px");
    }

    #[test]
    fn nothing_outside_the_bay_or_the_study_changes_colour() {
        let room = study_box();
        let (mut same, mut changed) = (0, 0);
        for eye_x in [-6., -2., 0., 2., 6.] {
            for eye_y in [0.6, 1.6, 3.] {
                for x in 0..=80 {
                    for y in 0..=60 {
                        let target = in_box(room, x as f32 / 80., y as f32 / 60., 0.);
                        let eye = Vec3::new(eye_x, eye_y, room.1.z + 2.5);
                        let seen = look(room, eye, target);
                        assert!(seen.with.is_finite());
                        // The shelf board's underside lies inside the bay's width.
                        let board = seen.with != seen.rear
                            && seen.front_hit.is_none()
                            && seen.back_hit.is_none();
                        if board {
                            assert!(target.y >= eye_y || eye.y < room.0.y + 2.14 * 0.5);
                        }
                        if seen.front_hit.is_none()
                            && seen.back_hit.is_none()
                            && !theatre_bay(seen.q.xy())
                            && !board
                        {
                            assert_eq!(
                                seen.with.to_array().map(f32::to_bits),
                                seen.without.to_array().map(f32::to_bits)
                            );
                            same += 1;
                        } else if seen.with != seen.without {
                            changed += 1;
                        }
                    }
                }
            }
        }
        assert!(same > 50_000 && changed > 1_000, "{same} {changed}");
        // Only the ground-floor room of the one house is the study.
        assert!(study_room(LEAF_HOUSE_M, SPAN[0]));
        assert!(!study_room(LEAF_HOUSE_M, SPAN[1]));
        for offset in [Vec3::X, Vec3::Y, Vec3::Z] {
            assert!(!study_room(LEAF_HOUSE_M + offset * 0.02, SPAN[0]));
        }
        // Far facades keep their own material and no tag.
        assert!(include_str!("scenery.rs").contains("(facade.far, far, None)"));
        println!("{same} rays unchanged, {changed} changed");
    }

    #[test]
    fn parallel_rays_and_hits_past_the_box_are_rejected() {
        let (lo, hi) = study_box();
        let p = in_box((lo, hi), 0.32, 0.6, 1.);
        for d in [
            Vec3::X,
            Vec3::Y,
            Vec3::NEG_X,
            Vec3::new(1., 0., -1e-6).normalize(),
        ] {
            for z in [FRONT_Z, REAR_Z] {
                assert!(card_hit(p, d, lo, hi, 100., z).is_none(), "{d}");
            }
            assert_eq!(theatre(PAPER, PAPER, p, d, lo, hi, 100., 3.), PAPER);
        }
        // Behind the ray, and beyond where it leaves the box.
        assert!(card_hit(p, Vec3::Z, lo, hi, 100., FRONT_Z).is_none());
        let reach = (hi.z - lo.z) * (1. - FRONT_Z);
        assert!(card_hit(p, Vec3::NEG_Z, lo, hi, reach + 0.01, FRONT_Z).is_some());
        assert!(card_hit(p, Vec3::NEG_Z, lo, hi, reach - 0.01, FRONT_Z).is_none());
        assert_eq!(
            theatre(PAPER, PAPER, p, Vec3::NEG_Z, lo, hi, reach - 0.01, 3.),
            PAPER
        );
    }

    #[test]
    fn the_front_wing_slides_against_the_chair() {
        let room = study_box();
        // The inner edge of the left wing, and the chair's left post.
        let wing = Vec2::new(0.12, 0.5);
        let post = Vec2::new(0.434, 0.5);
        let a = on_card(room, wing, FRONT_Z);
        let b = on_card(room, post, REAR_Z);
        // The same wing laid flat on the chair's card, to take foreshortening out.
        let flat = on_card(room, wing, REAR_Z);
        let centre = on_card(room, Vec2::splat(0.5), 0.).with_z(room.1.z);
        let eye = |distance: f32, degrees: f32| {
            let turn = degrees.to_radians();
            centre + Vec3::new(turn.sin(), 0., turn.cos()) * distance
        };
        let screen_x = |eye: Vec3, at: Vec3| {
            let forward = (centre - eye).normalize();
            let right = forward.cross(Vec3::Y).normalize();
            focal_px() * (at - eye).dot(right) / (at - eye).dot(forward)
        };
        let parallax = |distance, degrees| {
            let eye = eye(distance, degrees);
            screen_x(eye, a) - screen_x(eye, flat)
        };
        for distance in [2., 4., 8.] {
            for degrees in [-30., -15., 0., 15., 30.] {
                // The shader's own intersection finds both points where drawn.
                let near = look(room, eye(distance, degrees), a).front_hit.unwrap().0;
                let far = look(room, eye(distance, degrees), b).back_hit.unwrap().0;
                assert!(near.abs_diff_eq(wing, 1e-3) && far.abs_diff_eq(post, 1e-3));
            }
            for degrees in [15., 30.] {
                let sweep = (parallax(distance, degrees) - parallax(distance, -degrees)).abs();
                let one_side = (parallax(distance, degrees) - parallax(distance, 0.)).abs();
                let raw = |turn| {
                    let eye = eye(distance, turn);
                    screen_x(eye, a) - screen_x(eye, b)
                };
                let raw = (raw(degrees) - raw(-degrees)).abs();
                println!(
                    "{distance} m, {degrees} deg: {sweep:.2} px across, {one_side:.2} px from \
                     centre, {raw:.2} px wing against post"
                );
                assert!(
                    sweep >= 2. && raw >= 2.,
                    "{distance} {degrees} {sweep} {raw}"
                );
            }
        }
    }

    /// Glazing bars and the porch are not counted, only the panes themselves.
    #[test]
    fn the_chair_and_both_wings_show_through_the_real_panes() {
        use crate::facade::{Facade, Finish};
        let region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        let house = region
            .settlement
            .buildings
            .iter()
            .find(|house| is_study_house(Vec3::from_array(house.base.metres())))
            .expect("study house");
        let near = Facade::build(house).near;
        let glass = near.iter().find(|p| p.finish == Finish::Glass).unwrap();
        let points = glass
            .mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap();
        let panes: Vec<[Vec3; 3]> = points
            .as_chunks::<3>()
            .0
            .iter()
            .map(|face| face.map(Vec3::from_array))
            .filter(|[a, b, c]| {
                (*b - *a).cross(*c - *a).normalize().z > LEAF_FRONT_COS && a.y < SPAN[1]
            })
            .collect();
        let through = |eye: Vec3, target: Vec3| {
            panes.iter().any(|[a, b, c]| {
                let t = (a.z - eye.z) / (target.z - eye.z);
                let at = eye.lerp(target, t).xy();
                let turn = |a: Vec3, b: Vec3| (b.xy() - a.xy()).perp_dot(at - a.xy()) >= 0.;
                turn(*a, *b) && turn(*b, *c) && turn(*c, *a)
            })
        };
        let room = study_box();
        for (name, a, z) in [
            ("left wing", Vec2::new(0.09, 0.5), FRONT_Z),
            ("right wing", Vec2::new(0.91, 0.5), FRONT_Z),
            ("chair", Vec2::new(0.5, 0.48), REAR_Z),
        ] {
            let target = on_card(room, a, z);
            let (mut seen, mut eyes) = (0, 0);
            // A walker's and a chase camera's heights, across the street front.
            for x in -16..=16 {
                for y in [1.3, 1.6, 2.2] {
                    for distance in [2., 4., 8.] {
                        let eye = Vec3::new(x as f32 * 0.25, y, room.1.z + distance);
                        seen += usize::from(through(eye, target));
                        eyes += 1;
                    }
                }
            }
            println!("{name}: seen through a pane from {seen} of {eyes} eyes");
            assert!(seen > 0, "{name}");
        }
    }

    #[test]
    fn the_shader_uses_the_tested_theatre() {
        let shader = include_str!("room.wesl").replace('\r', "");
        let vec3 = |v: Vec3| format!("vec3<f32>({:?}, {:?}, {:?});", v.x, v.y, v.z);
        for line in [
            format!(
                "const THEATRE_MIN = vec2<f32>({:?}, {:?});",
                THEATRE_MIN.x, THEATRE_MIN.y
            ),
            format!(
                "const THEATRE_MAX = vec2<f32>({:?}, {:?});",
                THEATRE_MAX.x, THEATRE_MAX.y
            ),
            format!("const THEATRE_FRONT_Z = {FRONT_Z:?};"),
            format!("const THEATRE_REAR_Z = {REAR_Z:?};"),
            format!("const THEATRE_PARALLEL = {PARALLEL:?};"),
            format!("const THEATRE_SOFT_M = {SOFT_M:?};"),
            format!("const THEATRE_SOFT_PER_M = {SOFT_PER_M:?};"),
            format!("const THEATRE_INK = {}", vec3(INK)),
            format!("const THEATRE_OXBLOOD = {}", vec3(OXBLOOD)),
            format!("const THEATRE_GOLD = {}", vec3(GOLD)),
            format!("const THEATRE_PALE = {}", vec3(PALE)),
            format!("const THEATRE_SHELF = {SHELF:?};"),
        ] {
            assert!(shader.contains(&line), "{line}");
        }
        for line in [
            "* select(1.0, 0.0, study && theatre_bay(q.xy));",
            "let wing = (edge - (0.13 + 0.05 * a.y * a.y + 0.012 * cos(19.0 * a.y))) * size_m.x;",
            "let lintel = (0.66 + 0.18 * dome - a.y) * size_m.y;",
            "let crest = (a.y - (0.84 + 0.16 * dome)) * size_m.y;",
            "cut(max(sheet, -0.014 - opening), soft_m)",
            "cut(max(crest, abs(edge - 0.05) * size_m.x - 0.006), soft_m)",
            "return lay(card, THEATRE_GOLD, cut((a.y - 0.06) * size_m.y, soft_m));",
            "let drop = max((x - 0.44) * size_m.x, (a.y - (0.8 + 0.15 * dome)) * size_m.y);",
            "let wing = (0.44 - x - (0.06 + 0.12 * (1.0 - a.y))) * size_m.x;",
            "vec2<f32>(0.0, 0.3), vec2<f32>(0.085, 0.032)",
            "vec2<f32>(0.07, 0.13), vec2<f32>(0.012, 0.16)",
            "vec2<f32>(0.066, 0.49), vec2<f32>(0.012, 0.19)",
            "vec2<f32>(0.0, 0.66), vec2<f32>(0.08, 0.04)",
            "vec2<f32>(0.0, 0.48), vec2<f32>(0.022, 0.16)",
            "vec2<f32>(0.066, 0.73), vec2<f32>(0.014, 0.028)",
            "vec2<f32>(0.0, 0.325), vec2<f32>(0.085, 0.01)",
            "if d.z > -THEATRE_PARALLEL {",
            "if t <= 0.0 || t > exit_t {",
            "&& q.z <= THEATRE_FRONT_Z {",
            "color = paper * THEATRE_SHELF * theatre_lamp(q);",
            "&& floor_m <= LEAF_FIRST_FLOOR_M;",
            "let study = study_room(base, span.x);",
            "room_color = theatre(room_color, paper, p, d, lo, hi, exit_t, ray_m);",
        ] {
            assert!(shader.contains(line), "{line}");
        }
        // The farther card is laid before the nearer one.
        let back = shader.find("let ink = rear_card(").unwrap();
        assert!(back < shader.find("let ink = front_card(").unwrap());
    }
}
