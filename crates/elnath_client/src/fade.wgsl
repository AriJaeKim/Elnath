// Screen-door LOD crossfade, shared by every pass that draws one. No imports:
// each shader appends this file, so all of them drop exactly the same pixels.

// Matches FADE_LEVELS in fade.rs, and the levels Bevy's vertex shader sends.
const FADE_LEVELS = 16;

// Interleaved gradient noise in [0, 1). Any 3x3 block holds nine well spread
// values, so a fade reads as even grain rather than a grid.
fn gradient_noise(pixel: vec2<f32>) -> f32 {
    let p = floor(pixel);
    return fract(52.9829189 * fract(0.06711056 * p.x + 0.00583715 * p.y));
}

// True where a surface has faded from this pixel. A level climbs from -16
// (absent) to 0 (whole) on the way in, and from 0 to 16 (absent) on the way
// out. The surface going out at level l and the one coming in at l - 16 share
// the pixels between them: each is drawn by exactly one.
fn faded(pixel: vec2<f32>, level: i32) -> bool {
    // A whole surface keeps every pixel, so it needs no noise.
    if level == 0 {
        return false;
    }
    let noise = gradient_noise(pixel);
    if level < 0 {
        return noise >= f32(level + FADE_LEVELS) / f32(FADE_LEVELS);
    }
    return noise < f32(level) / f32(FADE_LEVELS);
}
