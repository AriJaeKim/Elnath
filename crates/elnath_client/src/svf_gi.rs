//! 2D building-footprint Sky View Factor (SVF), bent-normal, and eave-shelter
//! lookup map (`P51`). One bilinear lookup in a `64 KiB` texture per sample; no
//! frame time has been measured.
//!
//! Presentation only: bakes a deterministic `128 x 128 x 4` byte (`65_536 B`
//! exact) RGBA8 lookup texture over a `128 m` region from building wall and
//! roof/porch footprints, plus zero-allocation bilinear sampling, Jimenez 2016
//! GTAO multi-bounce energy restoration, and Frostbite specular occlusion.
//! Never writes to `Journal`, `Simulation`, saves, or replay digests.
//!
//! The map holds one value per ground texel, so it is an approximation:
//!
//! - Values are for a point at street level. Higher up they are too dark, since
//!   walls rise less far above the point. See [`SvfGiMap::sample_world_xyz`].
//! - Every wall stands on the same flat ground as the texel. Terrain slopes and
//!   base height differences between buildings are ignored.
//! - Walls block the sky up to the eave. The gable and ridge above it do not, so
//!   SVF beside a steep roof is slightly too bright.

use crate::{
    atmosphere::{PORCH_HOOD_DEPTH_M, PORCH_HOOD_HALF_W_M, RoofFootprint},
    facade::EAVE_M,
};
use bevy::{
    asset::RenderAssetUsages,
    image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use elnath_core::Building;
use std::f32::consts::TAU;

/// Side length of the 2D SVF/bent-normal GI lookup map in texels.
pub(crate) const SVF_MAP_SIDE_PX: usize = 128;
/// RGBA8 channels per texel (`R = SVF`, `GB = bent-normal XZ`, `A = eave shelter`).
pub(crate) const SVF_MAP_CHANNELS: usize = 4;
/// Exact byte footprint of the baked 2D RGBA8 lookup table (`64 KiB` = `65_536 B`).
pub(crate) const SVF_MAP_BYTES: usize = SVF_MAP_SIDE_PX * SVF_MAP_SIDE_PX * SVF_MAP_CHANNELS;
/// Default world-space extent of one region along X and Z in metres (`1 m/texel`).
pub(crate) const SVF_REGION_EXTENT_M: f32 = 128.0;
/// Uniform azimuth rays cast per texel during region-load SVF/bent-normal bake.
pub(crate) const SVF_AZIMUTH_RAYS: usize = 16;
/// Maximum horizontal distance (m) at which a building wall contributes horizon occlusion.
pub(crate) const SVF_MAX_RAY_M: f32 = 32.0;
/// Fallback representative eave height above street ground (m) when no buildings are present.
pub(crate) const DEFAULT_EAVE_HEIGHT_M: f32 = 4.5;

/// Fraction of sky-view luminance attenuated directly under an overhanging eave or porch roof.
const SVF_EAVE_OVERHEAD_DAMP: f32 = 0.35;
/// Minimum wall hit distance (m) preventing division blow-up right against a wall seam.
const SVF_MIN_WALL_DIST_M: f32 = 0.05;
/// Texels that exterior values spread into a wall. Bilinear sampling outside a wall reads one
/// texel past its face; the second covers surfaces recessed into the wall box.
const SVF_DILATE_TEXELS: isize = 2;
/// Height (m) over which a sample above the eave fades to open sky.
const SVF_HEIGHT_FADE_M: f32 = 1.0;
/// Minimum finite extent/slope epsilon (m).
const SVF_EPS: f32 = 1e-6;

// Jimenez et al. (2016) SIGGRAPH "Practical Real-Time Strategies for Accurate Indirect Occlusion"
// 5-FMA cubic GTAO multi-bounce approximation coefficients.
const GTAO_A_MUL: f32 = 2.0404;
const GTAO_A_ADD: f32 = -0.3324;
const GTAO_B_MUL: f32 = -4.7951;
const GTAO_B_ADD: f32 = 0.6417;
const GTAO_C_MUL: f32 = 2.7552;
const GTAO_C_ADD: f32 = 0.6903;

// Lagarde & de Rousiers (2014) SIGGRAPH "Moving Frostbite to PBR" specular occlusion constants.
const SPEC_OCC_ROUGH_SLOPE: f32 = -16.0;
const SPEC_OCC_ROUGH_BIAS: f32 = -1.0;

/// Axis-aligned building wall, eave, and optional front porch footprint in world metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BuildingBox {
    /// Minimum `(x, z)` of the opaque wall volume in world metres.
    pub(crate) min_xz_m: Vec2,
    /// Maximum `(x, z)` of the opaque wall volume in world metres.
    pub(crate) max_xz_m: Vec2,
    /// Occluding wall height above local street level in metres.
    pub(crate) wall_height_m: f32,
    /// Roof eave projection past the opaque walls along X and Z in metres.
    pub(crate) eave_overhang_m: f32,
    /// Minimum `(x, z)` of the front doorway porch hood in world metres (when `has_porch`).
    pub(crate) porch_min_xz_m: Vec2,
    /// Maximum `(x, z)` of the front doorway porch hood in world metres (when `has_porch`).
    pub(crate) porch_max_xz_m: Vec2,
    /// Whether this building carries a front doorway porch hood.
    pub(crate) has_porch: bool,
}

impl BuildingBox {
    /// Constructs a sanitized axis-aligned building wall box with roof eave overhang.
    pub(crate) fn new(
        min_xz_m: Vec2,
        max_xz_m: Vec2,
        wall_height_m: f32,
        eave_overhang_m: f32,
    ) -> Self {
        let a = sanitize_vec2(min_xz_m);
        let b = sanitize_vec2(max_xz_m);
        let min_xz = a.min(b);
        let max_xz = a.max(b);
        Self {
            min_xz_m: min_xz,
            max_xz_m: max_xz,
            wall_height_m: sanitize_non_neg(wall_height_m),
            eave_overhang_m: sanitize_non_neg(eave_overhang_m),
            porch_min_xz_m: Vec2::ZERO,
            porch_max_xz_m: Vec2::ZERO,
            has_porch: false,
        }
    }

    /// Attaches an axis-aligned front doorway porch hood footprint in world metres.
    pub(crate) fn with_porch(mut self, porch_min_xz_m: Vec2, porch_max_xz_m: Vec2) -> Self {
        let a = sanitize_vec2(porch_min_xz_m);
        let b = sanitize_vec2(porch_max_xz_m);
        self.porch_min_xz_m = a.min(b);
        self.porch_max_xz_m = a.max(b);
        self.has_porch = true;
        self
    }

    /// Derives a [`BuildingBox`] directly from an [`atmosphere::RoofFootprint`].
    pub(crate) fn from_roof_footprint(roof: &RoofFootprint) -> Self {
        let wall_half = (roof.half_xz - Vec2::splat(EAVE_M)).max(Vec2::ZERO);
        let min_xz = roof.center_xz - wall_half;
        let max_xz = roof.center_xz + wall_half;
        let wall_height_m = (roof.eave_y - roof.base_y).max(0.0);
        let porch_min = Vec2::new(roof.center_xz.x - PORCH_HOOD_HALF_W_M, roof.front_wall_z);
        let porch_max = Vec2::new(
            roof.center_xz.x + PORCH_HOOD_HALF_W_M,
            roof.front_wall_z + PORCH_HOOD_DEPTH_M,
        );
        Self::new(min_xz, max_xz, wall_height_m, EAVE_M).with_porch(porch_min, porch_max)
    }

    /// Derives a [`BuildingBox`] from a region [`Building`] via [`RoofFootprint::from_building`].
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "convenience builder exercised in unit tests")
    )]
    pub(crate) fn from_building(building: &Building) -> Self {
        let roof = RoofFootprint::from_building(building);
        Self::from_roof_footprint(&roof)
    }

    #[inline]
    fn contains_wall_xz(&self, p: Vec2) -> bool {
        p.x >= self.min_xz_m.x
            && p.x <= self.max_xz_m.x
            && p.y >= self.min_xz_m.y
            && p.y <= self.max_xz_m.y
    }

    /// True when `p` lies beneath this building's roof/eave overhang or front porch hood.
    #[inline]
    pub(crate) fn shelters_eave_xz(&self, p: Vec2) -> bool {
        let eave_min = self.min_xz_m - Vec2::splat(self.eave_overhang_m);
        let eave_max = self.max_xz_m + Vec2::splat(self.eave_overhang_m);
        let under_roof =
            p.x >= eave_min.x && p.x <= eave_max.x && p.y >= eave_min.y && p.y <= eave_max.y;
        if under_roof {
            return true;
        }
        self.has_porch
            && p.x >= self.porch_min_xz_m.x
            && p.x <= self.porch_max_xz_m.x
            && p.y >= self.porch_min_xz_m.y
            && p.y <= self.porch_max_xz_m.y
    }

    /// Nearest positive 2D ray-AABB entry distance along `(origin, dir)` within `(0, SVF_MAX_RAY_M]`.
    #[inline]
    fn ray_entry_m(&self, origin: Vec2, dir: Vec2) -> Option<f32> {
        let mut t_min = 0.0_f32;
        let mut t_max = SVF_MAX_RAY_M;

        if dir.x.abs() <= SVF_EPS {
            if origin.x < self.min_xz_m.x || origin.x > self.max_xz_m.x {
                return None;
            }
        } else {
            let inv_x = 1.0 / dir.x;
            let tx0 = (self.min_xz_m.x - origin.x) * inv_x;
            let tx1 = (self.max_xz_m.x - origin.x) * inv_x;
            t_min = t_min.max(tx0.min(tx1));
            t_max = t_max.min(tx0.max(tx1));
            if t_max < t_min {
                return None;
            }
        }

        if dir.y.abs() <= SVF_EPS {
            if origin.y < self.min_xz_m.y || origin.y > self.max_xz_m.y {
                return None;
            }
        } else {
            let inv_z = 1.0 / dir.y;
            let tz0 = (self.min_xz_m.y - origin.y) * inv_z;
            let tz1 = (self.max_xz_m.y - origin.y) * inv_z;
            t_min = t_min.max(tz0.min(tz1));
            t_max = t_max.min(tz0.max(tz1));
            if t_max < t_min {
                return None;
            }
        }

        (t_min > 0.0 && t_min <= SVF_MAX_RAY_M).then_some(t_min)
    }
}

/// Decoded world-space GI sample from [`SvfGiMap::sample_world_xz`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SvfGiSample {
    /// Sky View Factor in `[0, 1]` (`1.0` = open sky, `< 0.5` = narrow alley / courtyard).
    pub(crate) svf: f32,
    /// Horizontal bent-normal XZ direction (`length <= 1`), pointing away from walls toward open sky.
    pub(crate) bent_normal_xz: Vec2,
    /// Unit 3D hemisphere bent normal `(bx, by, bz)` with `by >= 0`.
    pub(crate) bent_normal: Vec3,
    /// Eave/roof shelter factor in `[0, 1]` (`1.0` under eave/porch, `0.0` open sky).
    pub(crate) eave_shelter: f32,
}

impl SvfGiSample {
    /// Safe open-sky fallback returned for non-finite query coordinates.
    pub(crate) const OPEN_SKY: Self = Self {
        svf: 1.0,
        bent_normal_xz: Vec2::ZERO,
        bent_normal: Vec3::Y,
        eave_shelter: 0.0,
    };

    /// Builds a sample from filtered channels, keeping the bent normal a unit vector.
    #[inline]
    fn from_channels(svf: f32, mut bent_xz: Vec2, eave_shelter: f32) -> Self {
        let len_sq = bent_xz.length_squared();
        if len_sq > 1.0 {
            bent_xz /= len_sq.sqrt();
        }
        let bent_y = (1.0 - bent_xz.length_squared()).max(0.0).sqrt();
        Self {
            svf: svf.clamp(0.0, 1.0),
            bent_normal_xz: bent_xz,
            bent_normal: Vec3::new(bent_xz.x, bent_y, bent_xz.y).normalize_or(Vec3::Y),
            eave_shelter: eave_shelter.clamp(0.0, 1.0),
        }
    }
}

/// Deterministic `128 x 128 x 4` (`65_536 B` exact) RGBA8 2D GI lookup map.
#[derive(Resource, Clone, Debug, PartialEq)]
pub(crate) struct SvfGiMap {
    origin_xz_m: Vec2,
    extent_m: f32,
    texels: Box<[u8; SVF_MAP_BYTES]>,
}

impl SvfGiMap {
    /// Bakes a `65_536 B` RGBA8 SVF / bent-normal / eave-shelter map over `[0, 128] m`.
    pub(crate) fn bake(buildings: &[BuildingBox]) -> Self {
        Self::bake_in_bounds(Vec2::ZERO, SVF_REGION_EXTENT_M, buildings)
    }

    /// Bakes a `65_536 B` RGBA8 map over `[origin_xz_m, origin_xz_m + extent_m]`.
    ///
    /// Texels just inside a wall take the SVF and bent normal of the nearest open air, so
    /// bilinear samples beside the wall do not blend with a black interior. Texels deeper
    /// inside stay at zero. Eave shelter is never spread: a wall is under its own roof.
    pub(crate) fn bake_in_bounds(
        origin_xz_m: Vec2,
        extent_m: f32,
        buildings: &[BuildingBox],
    ) -> Self {
        Self::bake_with(origin_xz_m, extent_m, buildings, |p, dirs| {
            horizon_slopes(p, dirs, buildings, BuildingBox::ray_entry_m)
        })
    }

    fn bake_with(
        origin_xz_m: Vec2,
        extent_m: f32,
        buildings: &[BuildingBox],
        mut horizon: impl FnMut(Vec2, &[Vec2; SVF_AZIMUTH_RAYS]) -> [f32; SVF_AZIMUTH_RAYS],
    ) -> Self {
        let origin = sanitize_vec2(origin_xz_m);
        let extent = if extent_m.is_finite() && extent_m > SVF_EPS {
            extent_m
        } else {
            SVF_REGION_EXTENT_M
        };
        let cell_m = extent / SVF_MAP_SIDE_PX as f32;
        let ray_dirs = azimuth_directions();

        // Bake-time scratch. `None` marks a texel centre inside a wall.
        let mut open_air: Vec<Option<(f32, Vec2)>> =
            Vec::with_capacity(SVF_MAP_SIDE_PX * SVF_MAP_SIDE_PX);
        // The exact 64 KiB buffer; steady-state sampling allocates 0 B.
        let mut texels = Box::new([0_u8; SVF_MAP_BYTES]);

        for z in 0..SVF_MAP_SIDE_PX {
            let wz = origin.y + (z as f32 + 0.5) * cell_m;
            for x in 0..SVF_MAP_SIDE_PX {
                let wx = origin.x + (x as f32 + 0.5) * cell_m;
                let p = Vec2::new(wx, wz);

                let sheltered = buildings.iter().any(|b| b.shelters_eave_xz(p));
                let inside_wall = buildings.iter().any(|b| b.contains_wall_xz(p));
                open_air.push(
                    (!inside_wall).then(|| sky_at(&ray_dirs, horizon(p, &ray_dirs), sheltered)),
                );

                let base = (z * SVF_MAP_SIDE_PX + x) * SVF_MAP_CHANNELS;
                texels[base + 3] = encode_unorm8(if sheltered { 1.0 } else { 0.0 });
            }
        }

        let (pixels, _) = texels.as_chunks_mut::<SVF_MAP_CHANNELS>();
        for (index, px) in pixels.iter_mut().enumerate() {
            let (svf, bent_xz) = open_air[index]
                .or_else(|| nearest_open_air(&open_air, index))
                .unwrap_or((0.0, Vec2::ZERO));
            px[0] = encode_unorm8(svf);
            px[1] = encode_snorm8_to_unorm8(bent_xz.x);
            px[2] = encode_snorm8_to_unorm8(bent_xz.y);
        }

        Self {
            origin_xz_m: origin,
            extent_m: extent,
            texels,
        }
    }

    /// Convenience wrapper baking directly from a region's [`Building`] slice.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "convenience builder exercised in unit tests")
    )]
    pub(crate) fn bake_from_buildings(buildings: &[Building]) -> Self {
        let boxes: Vec<BuildingBox> = buildings.iter().map(BuildingBox::from_building).collect();
        Self::bake(&boxes)
    }

    /// Convenience wrapper baking directly from [`RoofFootprint`] slices.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "convenience builder exercised in unit tests")
    )]
    pub(crate) fn bake_from_roofs(roofs: &[RoofFootprint]) -> Self {
        let boxes: Vec<BuildingBox> = roofs.iter().map(BuildingBox::from_roof_footprint).collect();
        Self::bake(&boxes)
    }

    /// Exact `65_536`-byte RGBA8 backing buffer.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "buffer accessor exercised in unit tests")
    )]
    #[inline]
    pub(crate) fn as_bytes(&self) -> &[u8; SVF_MAP_BYTES] {
        &self.texels
    }

    /// Returns the raw RGBA8 texel at `(x, z)` clamped to `[0, 127]`.
    #[inline]
    pub(crate) fn texel_rgba(&self, x: usize, z: usize) -> [u8; 4] {
        let cx = x.min(SVF_MAP_SIDE_PX - 1);
        let cz = z.min(SVF_MAP_SIDE_PX - 1);
        let idx = (cz * SVF_MAP_SIDE_PX + cx) * SVF_MAP_CHANNELS;
        [
            self.texels[idx],
            self.texels[idx + 1],
            self.texels[idx + 2],
            self.texels[idx + 3],
        ]
    }

    /// Converts the baked lookup table into a GPU-ready `128 x 128` `Rgba8Unorm` Bevy [`Image`]
    /// with linear clamp-to-edge filtering.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "GPU texture upload helper verified in unit tests")
    )]
    pub(crate) fn to_image(&self) -> Image {
        let mut image = Image::new(
            Extent3d {
                width: SVF_MAP_SIDE_PX as u32,
                height: SVF_MAP_SIDE_PX as u32,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            self.texels.as_slice().to_vec(),
            TextureFormat::Rgba8Unorm,
            RenderAssetUsages::default(),
        );
        image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::ClampToEdge,
            address_mode_v: ImageAddressMode::ClampToEdge,
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            ..default()
        });
        image
    }

    /// Zero-allocation bilinear world-space sampler matching GPU `Rgba8Unorm` linear clamp-to-edge.
    ///
    /// Valid at street level only. For anything that can rise above an eave, such as a roof,
    /// use [`Self::sample_world_xyz`].
    ///
    /// Non-finite coordinates safely return [`SvfGiSample::OPEN_SKY`].
    #[inline]
    pub(crate) fn sample_world_xz(&self, world_xz_m: Vec2) -> SvfGiSample {
        if !world_xz_m.is_finite() {
            return SvfGiSample::OPEN_SKY;
        }
        let max_idx = (SVF_MAP_SIDE_PX - 1) as f32;
        let side_f = SVF_MAP_SIDE_PX as f32;
        let u = (((world_xz_m.x - self.origin_xz_m.x) / self.extent_m).clamp(0.0, 1.0) * side_f
            - 0.5)
            .clamp(0.0, max_idx);
        let v = (((world_xz_m.y - self.origin_xz_m.y) / self.extent_m).clamp(0.0, 1.0) * side_f
            - 0.5)
            .clamp(0.0, max_idx);

        let x0 = u.floor() as usize;
        let z0 = v.floor() as usize;
        let x1 = (x0 + 1).min(SVF_MAP_SIDE_PX - 1);
        let z1 = (z0 + 1).min(SVF_MAP_SIDE_PX - 1);
        let fx = (u - x0 as f32).clamp(0.0, 1.0);
        let fz = (v - z0 as f32).clamp(0.0, 1.0);

        let c00 = decode_rgba8(self.texel_rgba(x0, z0));
        let c10 = decode_rgba8(self.texel_rgba(x1, z0));
        let c01 = decode_rgba8(self.texel_rgba(x0, z1));
        let c11 = decode_rgba8(self.texel_rgba(x1, z1));

        let top = c00.lerp(c10, fx);
        let bot = c01.lerp(c11, fx);
        let rgba = top.lerp(bot, fz);

        let bent_xz = Vec2::new(rgba.y * 2.0 - 1.0, rgba.z * 2.0 - 1.0);
        SvfGiSample::from_channels(rgba.x, bent_xz, rgba.w)
    }

    /// [`Self::sample_world_xz`] for a point at any height.
    ///
    /// Up to `eave_height_m` above `ground_y_m` this is the street-level sample, which errs
    /// dark on upper walls. It then fades to [`SvfGiSample::OPEN_SKY`] over 1 m. The map
    /// stores no heights, so the caller passes the ground and eave of the building at or
    /// nearest to the point. A taller neighbour does not shade a roof.
    #[inline]
    pub(crate) fn sample_world_xyz(
        &self,
        world_m: Vec3,
        ground_y_m: f32,
        eave_height_m: f32,
    ) -> SvfGiSample {
        if !world_m.is_finite() || !ground_y_m.is_finite() {
            return SvfGiSample::OPEN_SKY;
        }
        let street = self.sample_world_xz(world_m.xz());
        let above_eave_m = world_m.y - ground_y_m - sanitize_non_neg(eave_height_m);
        let t = (above_eave_m / SVF_HEIGHT_FADE_M).clamp(0.0, 1.0);
        let open = t * t * (3.0 - 2.0 * t);
        SvfGiSample::from_channels(
            street.svf + (1.0 - street.svf) * open,
            street.bent_normal_xz * (1.0 - open),
            street.eave_shelter * (1.0 - open),
        )
    }
}

/// Live `64 KiB` (`65_536 B`) plaza/valley Sky View Factor, bent-normal, and eave-shelter map.
///
/// Baked on a region cache miss from the building footprints ([`BuildingBox`]es) and
/// sampled read-only by presentation systems. Never touches simulation or replay state.
#[derive(Resource, Clone, Debug, PartialEq)]
pub(crate) struct PlazaSvfGi {
    map: std::sync::Arc<SvfGiMap>,
    eave_height_m: f32,
    building_count: usize,
}

impl Default for PlazaSvfGi {
    fn default() -> Self {
        Self::bake(&[])
    }
}

impl PlazaSvfGi {
    #[cfg(test)]
    pub(crate) fn shares_map(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.map, &other.map)
    }

    /// Bakes a deterministic `65_536 B` plaza GI resource from axis-aligned [`BuildingBox`]es.
    pub(crate) fn bake(buildings: &[BuildingBox]) -> Self {
        let mut height_sum = 0.0_f32;
        let mut height_count = 0_usize;
        for b in buildings {
            if b.wall_height_m.is_finite() && b.wall_height_m > 0.0 {
                height_sum += b.wall_height_m;
                height_count += 1;
            }
        }
        let eave_height_m = if height_count > 0 {
            height_sum / height_count as f32
        } else {
            DEFAULT_EAVE_HEIGHT_M
        };
        Self {
            map: std::sync::Arc::new(SvfGiMap::bake(buildings)),
            eave_height_m,
            building_count: buildings.len(),
        }
    }

    /// Bakes a [`PlazaSvfGi`] resource directly from spawned [`RoofFootprint`]s.
    pub(crate) fn from_roofs(roofs: &[RoofFootprint]) -> Self {
        let boxes: Vec<BuildingBox> = roofs.iter().map(BuildingBox::from_roof_footprint).collect();
        Self::bake(&boxes)
    }

    /// Exact byte footprint of the baked RGBA8 map (`65_536 B`).
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "inspected by unit tests and diagnostics")
    )]
    #[inline]
    pub(crate) fn byte_len(&self) -> usize {
        self.map.as_bytes().len()
    }

    /// Representative building eave height above local street ground in metres.
    #[inline]
    pub(crate) fn eave_height_m(&self) -> f32 {
        self.eave_height_m
    }

    /// Number of building footprints baked into this resource.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "inspected by unit tests and diagnostics")
    )]
    #[inline]
    pub(crate) fn building_count(&self) -> usize {
        self.building_count
    }

    /// Zero-allocation 3D world-space SVF, bent-normal, and eave-shelter sample.
    #[inline]
    pub(crate) fn sample_world_xyz(
        &self,
        world_m: Vec3,
        ground_y_m: f32,
        eave_height_m: f32,
    ) -> SvfGiSample {
        self.map
            .sample_world_xyz(world_m, ground_y_m, eave_height_m)
    }
}

/// Initializes the default [`PlazaSvfGi`] resource before the first region streams.
pub(crate) fn register(app: &mut App) {
    app.init_resource::<PlazaSvfGi>();
}

/// Warm lantern air-glow and fill contrast multiplier from local SVF and eave shelter.
///
/// Returns `1.0` in open sky (`svf == 1.0, eave_shelter == 0.0`) and rises smoothly up to
/// `1.30` under overhanging eaves or inside narrow alleys. Zero heap allocations.
#[inline]
pub(crate) fn lantern_shelter_gain(sample: SvfGiSample) -> f32 {
    let occlusion = (1.0 - sanitize_unit(sample.svf)).clamp(0.0, 1.0);
    let shelter = sanitize_unit(sample.eave_shelter);
    1.0 + 0.18 * shelter + 0.12 * occlusion
}

/// Reject distant walls once per texel, then test only rays whose bounds
/// overlap the wall. Work in ray-relative coordinates like ray_entry_m.
fn horizon_slopes(
    p: Vec2,
    ray_dirs: &[Vec2; SVF_AZIMUTH_RAYS],
    buildings: &[BuildingBox],
    mut trace: impl FnMut(&BuildingBox, Vec2, Vec2) -> Option<f32>,
) -> [f32; SVF_AZIMUTH_RAYS] {
    // Round outwards so a reciprocal/multiply rounded to the inclusive
    // distance limit in the slab test cannot be culled at the endpoint.
    const REACH_M: f32 = SVF_MAX_RAY_M * (1.0 + 4.0 * f32::EPSILON);
    let mut slopes = [0.0_f32; SVF_AZIMUTH_RAYS];
    for b in buildings {
        let lo = b.min_xz_m - p;
        let hi = b.max_xz_m - p;
        if b.wall_height_m <= 0.0 || lo.max_element() > REACH_M || hi.min_element() < -REACH_M {
            continue;
        }
        for (&dir, slope) in ray_dirs.iter().zip(&mut slopes) {
            let end = dir * REACH_M;
            if lo.cmpgt(end.max(Vec2::ZERO)).any() || hi.cmplt(end.min(Vec2::ZERO)).any() {
                continue;
            }
            if let Some(hit_m) = trace(b, p, dir) {
                *slope = slope.max(b.wall_height_m / hit_m.max(SVF_MIN_WALL_DIST_M));
            }
        }
    }
    slopes
}

/// SVF and horizontal bent normal at a street-level point outside every wall.
fn sky_at(
    ray_dirs: &[Vec2; SVF_AZIMUTH_RAYS],
    slopes: [f32; SVF_AZIMUTH_RAYS],
    sheltered: bool,
) -> (f32, Vec2) {
    let inv_rays = 1.0 / SVF_AZIMUTH_RAYS as f32;
    let mut svf_sum = 0.0_f32;
    let mut bent_xz_sum = Vec2::ZERO;
    let mut bent_y_sum = 0.0_f32;

    for (&dir, max_slope) in ray_dirs.iter().zip(slopes) {
        // Exact Lambertian horizon integral:
        // cos^2(alpha) = 1 / (1 + tan^2(alpha)), sin(alpha) = tan(alpha) * cos(alpha).
        let cos2 = 1.0 / (1.0 + max_slope * max_slope);
        let cos_a = cos2.sqrt();
        let cos3 = cos2 * cos_a;
        let sin_a = (max_slope * cos_a).clamp(0.0, 1.0);
        let sin3 = sin_a * sin_a * sin_a;

        svf_sum += cos2;
        bent_xz_sum += dir * cos3;
        bent_y_sum += 1.0 - sin3;
    }

    let mut svf = (svf_sum * inv_rays).clamp(0.0, 1.0);
    if sheltered {
        svf *= 1.0 - SVF_EAVE_OVERHEAD_DAMP;
    }
    let bent = Vec3::new(
        bent_xz_sum.x * inv_rays,
        (bent_y_sum * inv_rays).max(SVF_EPS),
        bent_xz_sum.y * inv_rays,
    )
    .normalize_or(Vec3::Y);
    (svf, Vec2::new(bent.x, bent.z))
}

/// Value of the open-air texel nearest to `index` within [`SVF_DILATE_TEXELS`], if any.
///
/// Equally near texels are averaged, so a corner or a one-texel wall favors neither side.
fn nearest_open_air(open_air: &[Option<(f32, Vec2)>], index: usize) -> Option<(f32, Vec2)> {
    let side = SVF_MAP_SIDE_PX as isize;
    let (x, z) = (index as isize % side, index as isize / side);
    let mut nearest_sq = isize::MAX;
    let mut sum = (0.0_f32, Vec2::ZERO);
    let mut count = 0.0_f32;
    for dz in -SVF_DILATE_TEXELS..=SVF_DILATE_TEXELS {
        for dx in -SVF_DILATE_TEXELS..=SVF_DILATE_TEXELS {
            let (nx, nz) = (x + dx, z + dz);
            if !(0..side).contains(&nx) || !(0..side).contains(&nz) {
                continue;
            }
            let Some((svf, bent_xz)) = open_air[(nz * side + nx) as usize] else {
                continue;
            };
            let dist_sq = dx * dx + dz * dz;
            if dist_sq < nearest_sq {
                nearest_sq = dist_sq;
                sum = (0.0, Vec2::ZERO);
                count = 0.0;
            }
            if dist_sq == nearest_sq {
                sum.0 += svf;
                sum.1 += bent_xz;
                count += 1.0;
            }
        }
    }
    (count > 0.0).then(|| (sum.0 / count, sum.1 / count))
}

/// Jimenez (2016) 5-FMA cubic GTAO multi-bounce energy restoration.
///
/// Restores chromatic interreflection in occluded corners so red brick and warm
/// plaster do not collapse to muddy gray. Strictly finite and bounded in `[0, 1]`.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU GI helper verified in svf_gi unit tests")
)]
#[inline]
pub(crate) fn gtao_multi_bounce(ao: f32, albedo: Vec3) -> Vec3 {
    let ao_safe = if ao.is_finite() {
        ao.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let alb = Vec3::new(
        sanitize_unit(albedo.x),
        sanitize_unit(albedo.y),
        sanitize_unit(albedo.z),
    );
    let a = alb * GTAO_A_MUL + Vec3::splat(GTAO_A_ADD);
    let b = alb * GTAO_B_MUL + Vec3::splat(GTAO_B_ADD);
    let c = alb * GTAO_C_MUL + Vec3::splat(GTAO_C_ADD);
    let poly = ((a * ao_safe + b) * ao_safe + c) * ao_safe;
    poly.max(Vec3::splat(ao_safe)).clamp(Vec3::ZERO, Vec3::ONE)
}

/// Lagarde & de Rousiers (2014) Frostbite specular occlusion helper.
///
/// Attenuates grazing sky/environment specular reflections inside occluded alleys
/// and overhangs while converging smoothly to diffuse `ao` on rough surfaces.
/// Strictly finite and bounded in `[0, 1]`.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU GI helper verified in svf_gi unit tests")
)]
#[inline]
pub(crate) fn specular_occlusion(n_dot_v: f32, ao: f32, roughness: f32) -> f32 {
    let ndv = sanitize_unit(n_dot_v);
    let ao_safe = if ao.is_finite() {
        ao.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let rough = if roughness.is_finite() {
        roughness.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let exp = (SPEC_OCC_ROUGH_SLOPE * rough + SPEC_OCC_ROUGH_BIAS).exp2();
    let base = (ndv + ao_safe).max(0.0);
    (base.powf(exp) - 1.0 + ao_safe).clamp(0.0, 1.0)
}

#[inline]
fn azimuth_directions() -> [Vec2; SVF_AZIMUTH_RAYS] {
    std::array::from_fn(|i| {
        let angle = (i as f32 + 0.5) * (TAU / SVF_AZIMUTH_RAYS as f32);
        let (sin_a, cos_a) = angle.sin_cos();
        Vec2::new(cos_a, sin_a)
    })
}

#[inline]
fn sanitize_vec2(v: Vec2) -> Vec2 {
    Vec2::new(
        if v.x.is_finite() { v.x } else { 0.0 },
        if v.y.is_finite() { v.y } else { 0.0 },
    )
}

#[inline]
fn sanitize_non_neg(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

#[inline]
fn sanitize_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn encode_unorm8(v: f32) -> u8 {
    (sanitize_unit(v) * 255.0).round() as u8
}

#[inline]
fn encode_snorm8_to_unorm8(v: f32) -> u8 {
    let clamped = if v.is_finite() {
        v.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    ((clamped * 0.5 + 0.5) * 255.0).round() as u8
}

#[inline]
fn decode_rgba8(px: [u8; 4]) -> Vec4 {
    const INV_255: f32 = 1.0 / 255.0;
    Vec4::new(
        px[0] as f32 * INV_255,
        px[1] as f32 * INV_255,
        px[2] as f32 * INV_255,
        px[3] as f32 * INV_255,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

    #[test]
    fn svf_pruning_preserves_every_baked_byte_and_skips_distant_walls() {
        let region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        let walls: Vec<_> = region
            .settlement
            .buildings
            .iter()
            .map(BuildingBox::from_building)
            .collect();
        assert_eq!(walls.len(), 16);
        let mut before = 0;
        let reference = SvfGiMap::bake_with(Vec2::ZERO, SVF_REGION_EXTENT_M, &walls, |p, dirs| {
            // Original ray-major scan, independent of both broad-phase checks.
            dirs.map(|dir| {
                let mut slope = 0.0_f32;
                for wall in &walls {
                    if wall.wall_height_m <= 0.0 {
                        continue;
                    }
                    before += 1;
                    if let Some(hit) = wall.ray_entry_m(p, dir) {
                        slope = slope.max(wall.wall_height_m / hit.max(SVF_MIN_WALL_DIST_M));
                    }
                }
                slope
            })
        });
        let mut after = 0;
        let pruned = SvfGiMap::bake_with(Vec2::ZERO, SVF_REGION_EXTENT_M, &walls, |p, dirs| {
            horizon_slopes(p, dirs, &walls, |wall, origin, dir| {
                after += 1;
                wall.ray_entry_m(origin, dir)
            })
        });
        println!("SVF: {before} -> {after} ray-wall tests");
        assert_eq!(reference.as_bytes(), pruned.as_bytes());
        assert_eq!(pruned.as_bytes(), SvfGiMap::bake(&walls).as_bytes());
        assert_eq!((before, after), (4_037_632, 123_264));
        assert!(after * 100 <= before * 15);
    }

    #[test]
    fn svf_ray_bounds_keep_inclusive_endpoint_hits() {
        let dirs = azimuth_directions();
        for (i, &dir) in dirs.iter().enumerate() {
            let end = dir * SVF_MAX_RAY_M;
            let wall = BuildingBox::new(end, end + dir.signum(), 4., 0.);
            let hit = wall.ray_entry_m(Vec2::ZERO, dir);
            let slopes = horizon_slopes(Vec2::ZERO, &dirs, &[wall], BuildingBox::ray_entry_m);
            assert_eq!(slopes[i], hit.map_or(0., |d| 4. / d));
        }
    }

    #[test]
    fn bake_exact_64_kib_footprint_and_determinism() {
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let buildings = &bundle.region.settlement.buildings;
        assert!(!buildings.is_empty());

        let map_a = SvfGiMap::bake_from_buildings(buildings);
        let map_b = SvfGiMap::bake_from_buildings(buildings);
        assert_eq!(map_a.as_bytes().len(), 65_536);
        assert_eq!(map_a.as_bytes(), map_b.as_bytes());

        let roofs: Vec<RoofFootprint> =
            buildings.iter().map(RoofFootprint::from_building).collect();
        let map_c = SvfGiMap::bake_from_roofs(&roofs);
        assert_eq!(map_a.as_bytes(), map_c.as_bytes());

        let image = map_a.to_image();
        assert_eq!(image.width(), 128);
        assert_eq!(image.height(), 128);
        assert_eq!(image.texture_descriptor.format, TextureFormat::Rgba8Unorm);
        assert_eq!(image.data.as_ref().unwrap().len(), 65_536);
    }

    #[test]
    fn open_plaza_vs_narrow_alley_and_courtyard_svf_ordering() {
        // Synthetic layout over [0, 128] m:
        // - Open plaza around (100.5, 100.5) far (> 32 m) from all walls.
        // - Narrow 3 m wide alley along Z centered at x = 31.5, z = 40.5 between 6 m walls.
        // - Enclosed 4 m x 4 m courtyard centered at (64.5, 64.5) surrounded by 6 m walls.
        let buildings = [
            // Narrow alley walls on X = [22, 30] and X = [33, 41], Z = [24, 56].
            BuildingBox::new(Vec2::new(22.0, 24.0), Vec2::new(30.0, 56.0), 6.0, EAVE_M),
            BuildingBox::new(Vec2::new(33.0, 24.0), Vec2::new(41.0, 56.0), 6.0, EAVE_M),
            // Courtyard walls enclosing [62.5, 66.5] x [62.5, 66.5].
            BuildingBox::new(Vec2::new(56.0, 56.0), Vec2::new(62.0, 73.0), 6.0, 0.0),
            BuildingBox::new(Vec2::new(67.0, 56.0), Vec2::new(73.0, 73.0), 6.0, 0.0),
            BuildingBox::new(Vec2::new(62.0, 56.0), Vec2::new(67.0, 62.0), 6.0, 0.0),
            BuildingBox::new(Vec2::new(62.0, 67.0), Vec2::new(67.0, 73.0), 6.0, 0.0),
        ];
        let map = SvfGiMap::bake(&buildings);

        let plaza = map.sample_world_xz(Vec2::new(108.5, 108.5));
        let alley = map.sample_world_xz(Vec2::new(31.5, 40.5));
        let courtyard = map.sample_world_xz(Vec2::new(64.5, 64.5));

        assert!(
            (plaza.svf - 1.0).abs() < 1e-3,
            "open plaza SVF should be ~1.0, got {}",
            plaza.svf
        );
        assert!(
            alley.svf < 0.5,
            "narrow 3 m alley SVF should be < 0.5, got {}",
            alley.svf
        );
        assert!(
            courtyard.svf < alley.svf && alley.svf < plaza.svf,
            "expected courtyard ({}) < alley ({}) < plaza ({})",
            courtyard.svf,
            alley.svf,
            plaza.svf
        );

        // Real generated seed-42 settlement: open plaza center is brighter than a building wall side.
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let region = &bundle.region;
        let settlement_map = SvfGiMap::bake_from_buildings(&region.settlement.buildings);
        let plaza_centre = Vec3::from_array(region.settlement.centre.metres()).xz();
        let house = &region.settlement.buildings[0];
        let [w, _, _] = house.size_mm.map(|mm| mm as f32 / 1000.0);
        let wall_side = Vec3::from_array(house.base.metres()).xz() + Vec2::new(w * 0.5 + 0.5, 0.0);

        let open_sample = settlement_map.sample_world_xz(plaza_centre);
        let wall_sample = settlement_map.sample_world_xz(wall_side);
        assert!(
            open_sample.svf > wall_sample.svf,
            "plaza center ({}) should have higher SVF than wall side ({})",
            open_sample.svf,
            wall_sample.svf
        );
    }

    #[test]
    fn bent_normal_points_away_from_occluding_wall_toward_open_sky() {
        // Wall immediately to the -X side of (41.5, 64.5), open sky to +X.
        let west_wall = [BuildingBox::new(
            Vec2::new(30.0, 50.0),
            Vec2::new(40.0, 78.0),
            6.5,
            0.0,
        )];
        let map_w = SvfGiMap::bake(&west_wall);
        let beside_west = map_w.sample_world_xz(Vec2::new(41.5, 64.5));
        assert!(
            beside_west.bent_normal_xz.x > 0.25,
            "expected bent normal pointing +X away from -X wall, got {:?}",
            beside_west.bent_normal_xz
        );
        assert!(
            beside_west.bent_normal_xz.y.abs() < 0.08,
            "expected near-zero Z bias, got {:?}",
            beside_west.bent_normal_xz
        );
        assert!((beside_west.bent_normal.length() - 1.0).abs() < 1e-4);

        // Wall immediately to the +Z side of (64.5, 38.5), open sky to -Z.
        let south_wall = [BuildingBox::new(
            Vec2::new(50.0, 40.0),
            Vec2::new(78.0, 50.0),
            6.5,
            0.0,
        )];
        let map_s = SvfGiMap::bake(&south_wall);
        let beside_south = map_s.sample_world_xz(Vec2::new(64.5, 38.5));
        assert!(
            beside_south.bent_normal_xz.y < -0.25,
            "expected bent normal pointing -Z away from +Z wall, got {:?}",
            beside_south.bent_normal_xz
        );

        // Open sky far from walls points straight up.
        let open = map_w.sample_world_xz(Vec2::new(110.5, 110.5));
        assert!(
            open.bent_normal_xz.length() < 0.02,
            "open sky bent_normal_xz should be ~0, got {:?}",
            open.bent_normal_xz
        );
        assert!(open.bent_normal.y > 0.99);
    }

    #[test]
    fn eave_and_porch_shelter_channel_matches_roof_footprint() {
        let building = BuildingBox::new(Vec2::new(40.0, 40.0), Vec2::new(48.0, 46.0), 5.0, 1.2)
            .with_porch(Vec2::new(42.5, 46.0), Vec2::new(45.5, 48.0));
        let map = SvfGiMap::bake(&[building]);

        // Directly under the +X eave overhang at (48.5, 43.5).
        let under_eave = map.sample_world_xz(Vec2::new(48.5, 43.5));
        assert!(
            (under_eave.eave_shelter - 1.0).abs() < 1e-4,
            "expected eave_shelter == 1.0 under eave, got {}",
            under_eave.eave_shelter
        );

        // Directly under the front porch hood at (44.5, 47.5).
        let under_porch = map.sample_world_xz(Vec2::new(44.5, 47.5));
        assert!(
            (under_porch.eave_shelter - 1.0).abs() < 1e-4,
            "expected eave_shelter == 1.0 under porch, got {}",
            under_porch.eave_shelter
        );

        // Open sky well outside eaves and porch.
        let open_sky = map.sample_world_xz(Vec2::new(90.5, 90.5));
        assert_eq!(open_sky.eave_shelter, 0.0);
    }

    #[test]
    fn samples_beside_a_wall_match_the_open_air_there() {
        // A 5 m wall box whose faces lie on texel boundaries.
        let wall = [BuildingBox::new(
            Vec2::new(40.0, 40.0),
            Vec2::new(52.0, 50.0),
            5.0,
            EAVE_M,
        )];
        let map = SvfGiMap::bake(&wall);
        let rays = azimuth_directions();
        for (at, out, min_lean) in [
            (Vec2::new(52.01, 45.3), Vec2::X, 0.75),
            (Vec2::new(39.99, 45.3), Vec2::NEG_X, 0.75),
            (Vec2::new(46.2, 50.01), Vec2::Y, 0.75),
            (Vec2::new(46.2, 39.99), Vec2::NEG_Y, 0.75),
            // The bent normal swings round a corner within one texel, so the filter rounds it.
            (Vec2::new(52.01, 49.99), Vec2::X, 0.6),
        ] {
            let sample = map.sample_world_xz(at);
            let slopes = horizon_slopes(at, &rays, &wall, BuildingBox::ray_entry_m);
            let (svf, bent_xz) = sky_at(&rays, slopes, true);
            assert!(
                (sample.svf - svf).abs() < 0.06,
                "SVF beside the wall at {at} is {}, open air there is {svf}",
                sample.svf
            );
            assert!(
                sample.bent_normal_xz.dot(out) > min_lean * bent_xz.dot(out),
                "bent normal at {at} is {}, open air there is {bent_xz}",
                sample.bent_normal_xz
            );
            assert!((sample.eave_shelter - 1.0).abs() < 1e-4);
        }

        // Shelter is not spread, and the middle of the building stays closed.
        assert_eq!(map.texel_rgba(46, 45)[0], 0);
        assert_eq!(map.texel_rgba(51, 45)[3], 255);
        assert_eq!(map.texel_rgba(53, 45)[3], 0);
    }

    #[test]
    fn a_thin_wall_favors_neither_side() {
        let map = SvfGiMap::bake(&[BuildingBox::new(
            Vec2::new(40.0, 20.0),
            Vec2::new(41.0, 80.0),
            5.0,
            0.0,
        )]);
        let [svf, bent_x, _, _] = map.texel_rgba(40, 50);
        assert_eq!(svf, map.texel_rgba(39, 50)[0]);
        assert!(bent_x.abs_diff(128) <= 1, "{bent_x}");
    }

    #[test]
    fn samples_fade_to_open_sky_above_the_eave() {
        let (ground_y, eave) = (3.0, 5.0);
        let map = SvfGiMap::bake(&[BuildingBox::new(
            Vec2::new(40.0, 40.0),
            Vec2::new(52.0, 50.0),
            eave,
            EAVE_M,
        )]);
        let at = |height: f32| {
            map.sample_world_xyz(Vec3::new(52.3, ground_y + height, 45.5), ground_y, eave)
        };
        let street = map.sample_world_xz(Vec2::new(52.3, 45.5));
        for height in [-1.0, 0.0, 1.7, eave] {
            assert_eq!(at(height), street, "{height} m");
        }

        let mut last = street;
        for step in 1..=10 {
            let next = at(eave + step as f32 * 0.1 * SVF_HEIGHT_FADE_M);
            assert!(next.svf > last.svf && next.svf - last.svf < 0.15);
            assert!(next.eave_shelter < last.eave_shelter);
            assert!(next.bent_normal.y > last.bent_normal.y);
            assert!((next.bent_normal.length() - 1.0).abs() < 1e-4);
            last = next;
        }
        assert!((last.svf - 1.0).abs() < 1e-4 && last.eave_shelter < 1e-4);
        assert_eq!(at(40.0), SvfGiSample::OPEN_SKY);

        // A roof over the closed middle of the building sees the sky.
        let roof = map.sample_world_xyz(Vec3::new(46.0, ground_y + 7.0, 45.0), ground_y, eave);
        assert_eq!(roof, SvfGiSample::OPEN_SKY);

        for (point, ground) in [(Vec3::NAN, 0.0), (Vec3::ZERO, f32::INFINITY)] {
            assert_eq!(
                map.sample_world_xyz(point, ground, eave),
                SvfGiSample::OPEN_SKY
            );
        }
        let bad_eave = map.sample_world_xyz(Vec3::new(52.3, 3.5, 45.5), ground_y, f32::NAN);
        assert!((0.0..=1.0).contains(&bad_eave.svf) && bad_eave.bent_normal.is_finite());
    }

    #[test]
    fn sample_world_xz_is_zero_alloc_and_nan_safe() {
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let map = SvfGiMap::bake_from_buildings(&bundle.region.settlement.buildings);

        // Warm up before counting steady-state allocations.
        let _ = black_box(map.sample_world_xz(Vec2::new(64.25, 64.75)));

        let mut acc = 0.0_f32;
        let alloc_count = crate::heap::allocs(|| {
            for i in 0..1024_u32 {
                let x = (i % 64) as f32 * 2.0 + 0.37;
                let z = (i / 64) as f32 * 8.0 + 0.63;
                let sample = map.sample_world_xz(black_box(Vec2::new(x, z)));
                acc += sample.svf + sample.eave_shelter + sample.bent_normal.y;
                acc += map
                    .sample_world_xyz(black_box(Vec3::new(x, 5.5, z)), 0.0, 5.0)
                    .svf;
            }
        });
        assert_eq!(
            alloc_count, 0,
            "SvfGiMap sampling must make 0 steady-state heap allocations"
        );
        assert!(acc.is_finite() && acc > 0.0);

        for bad in [
            Vec2::NAN,
            Vec2::new(f32::INFINITY, 10.0),
            Vec2::new(10.0, f32::NEG_INFINITY),
            Vec2::new(-500.0, 500.0),
            Vec2::new(1e9, -1e9),
        ] {
            let s = map.sample_world_xz(bad);
            assert!(s.svf.is_finite() && (0.0..=1.0).contains(&s.svf));
            assert!(s.bent_normal_xz.is_finite());
            assert!(s.bent_normal.is_finite() && (s.bent_normal.length() - 1.0).abs() < 1e-4);
            assert!(s.eave_shelter.is_finite() && (0.0..=1.0).contains(&s.eave_shelter));
        }
    }

    #[test]
    fn gtao_multi_bounce_restores_chroma_and_guards_extremes() {
        let brick = Vec3::new(0.85, 0.25, 0.12);
        assert_eq!(gtao_multi_bounce(0.0, brick), Vec3::ZERO);
        assert_eq!(gtao_multi_bounce(1.0, brick), Vec3::ONE);
        assert_eq!(gtao_multi_bounce(0.45, Vec3::ZERO), Vec3::splat(0.45));

        let mid = gtao_multi_bounce(0.45, brick);
        assert!(
            mid.x > 0.45 && mid.x > mid.y && mid.y > mid.z && mid.z >= 0.45,
            "warm brick should bounce more red than blue without dropping below ao: {mid:?}"
        );

        let hi = gtao_multi_bounce(0.75, brick);
        assert!(hi.x > mid.x && hi.y > mid.y && hi.z > mid.z);

        for (ao, alb) in [
            (f32::NAN, brick),
            (f32::INFINITY, Vec3::NAN),
            (-5.0, Vec3::new(f32::NEG_INFINITY, 2.0, -1.0)),
            (5.0, Vec3::splat(f32::INFINITY)),
        ] {
            let out = gtao_multi_bounce(ao, alb);
            assert!(out.is_finite());
            assert!(out.min_element() >= 0.0 && out.max_element() <= 1.0);
        }
    }

    #[test]
    fn specular_occlusion_matches_frostbite_and_guards_extremes() {
        assert!((specular_occlusion(0.5, 1.0, 0.2) - 1.0).abs() < 1e-6);
        assert!((specular_occlusion(0.5, 0.0, 0.2) - 0.0).abs() < 1e-6);

        // Grazing reflection on smooth stone in an occluded alley is attenuated more than head-on.
        let grazing = specular_occlusion(0.05, 0.4, 0.15);
        let head_on = specular_occlusion(0.95, 0.4, 0.15);
        assert!(
            grazing < head_on && grazing >= 0.0 && head_on <= 1.0,
            "expected grazing ({grazing}) < head_on ({head_on})"
        );

        // Fully rough surface converges closely to diffuse AO.
        let rough = specular_occlusion(0.5, 0.4, 1.0);
        assert!(
            (rough - 0.4).abs() < 0.02,
            "rough surface specular occlusion should track diffuse AO, got {rough}"
        );

        for (ndv, ao, r) in [
            (f32::NAN, 0.5, 0.5),
            (0.5, f32::NAN, 0.5),
            (0.5, 0.5, f32::NAN),
            (f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY),
            (0.0, 0.0, 0.0),
            (2.0, -1.0, 10.0),
        ] {
            let out = specular_occlusion(ndv, ao, r);
            assert!(out.is_finite() && (0.0..=1.0).contains(&out));
        }
    }
}
