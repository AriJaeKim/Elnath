// Haze over the active region, shared by the world and the characters in it.
// It holds steady past NEAR_HAZE_M, where `haze` in world.wgsl takes over.
const NEAR_HAZE_M = 68.0;
const FULL_HAZE = 0.94;

fn mist(distance_m: f32) -> f32 {
    let near = min(distance_m, NEAR_HAZE_M);
    return FULL_HAZE * (1.0 - exp(-0.00044 * pow(max(near - 6.0, 0.0), 2.0)));
}
