// Haze over the active region, shared by the world and the characters in it.
// `mist` holds steady past NEAR_HAZE_M. `layered_mist` carries the world on
// from there to the skyline.
const NEAR_HAZE_M = 68.0;
const FULL_HAZE = 0.94;
// Clear air in front of the camera, and how fast the haze gathers behind it.
const HAZE_START_M = 6.0;
const HAZE_PER_M2 = 0.00044;
// Metres past NEAR_HAZE_M over which the near curve levels off. Without them
// the haze stops thickening at once and draws a band across the street.
const HAZE_KNEE_M = 16.0;

fn mist(distance_m: f32) -> f32 {
    let near = min(distance_m, NEAR_HAZE_M);
    return FULL_HAZE * (1.0 - exp(-HAZE_PER_M2 * pow(max(near - HAZE_START_M, 0.0), 2.0)));
}

// Equals `mist` up to NEAR_HAZE_M, leaves it at the same slope and reaches
// `far_share` at `far_m`. It never thins with distance.
fn layered_mist(distance_m: f32, far_m: f32, far_share: f32) -> f32 {
    let near = mist(distance_m);
    if distance_m <= NEAR_HAZE_M {
        return near;
    }
    let slope_per_m = 2.0 * HAZE_PER_M2 * (NEAR_HAZE_M - HAZE_START_M) * (FULL_HAZE - near);
    let left = 1.0 - min((distance_m - NEAR_HAZE_M) / HAZE_KNEE_M, 1.0);
    let knee = slope_per_m * HAZE_KNEE_M / 3.0 * (1.0 - left * left * left);
    return mix(near + knee, far_share, smoothstep(NEAR_HAZE_M, far_m, distance_m));
}
