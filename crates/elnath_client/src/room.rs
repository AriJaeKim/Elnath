//! Shared opaque lamp paper with a house-local interior on near panes.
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
}

pub(crate) fn register(app: &mut App) {
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(
            ROOM.id(),
            Shader::from_wesl(include_str!("room.wesl"), "elnath_room.wesl"),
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
    pub paper: Handle<StandardMaterial>,
    pub room: Option<Handle<RoomMaterial>>,
}

// Headless scenery fixtures supply only standard paper.
impl From<&Handle<StandardMaterial>> for Glazing {
    fn from(paper: &Handle<StandardMaterial>) -> Self {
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
        (0.72 + 0.24 * l)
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
}
