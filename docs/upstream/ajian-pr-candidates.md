# Ajian Motion pull request candidates

**Held for Ariel's approval. No issue, fork or pull request has been opened.**

These came from reading the MIT engine code of [Ajian Motion](https://github.com/Ajian-Motion/ajian-motion) at `2a2ae27e8c56b0994983fb50a3a4a358016c2ae7`. Its `movement/` folder, `motion.py` and tests match the `3b2d144` commit Elnath pins. Nothing here was run, so reproduce each problem before proposing a fix.

Upstream asks for one focused branch per change, a passing `python tests/smoke.py`, and a description covering the problem, approach, reproduction, tests and limits. Discuss format changes in an issue first. Do not attach character files or viewers that embed them.

## Suggested order

| # | Candidate | Size | Why |
|---|---|---|---|
| 1 | Mirrored BVH export | Small | Likely affects every BVH user |
| 2 | `smile` and `blink` events that can never run | Small | Clear contradiction in the code |
| 3 | Clip ends affecting each other in one-shot scenes | Small | The fix already exists elsewhere in the code |
| 4 | VRM rigs without finger bones | Medium | VRM 1.0 makes those bones optional |
| 5 | Settling after a walk stops | Medium | Visible quality, needs review by eye |
| 6 | Evaluating a scene at any single time | Large | Needs agreement before any code |

## 1. Mirrored BVH export

- **Problem:** `movement/rig.py` uses +Y up, +Z forward and +X to the actor's right, which is a left-handed frame. `bvh` in `movement/export.py` writes those offsets and rotations unchanged. BVH importers normally assume a right-handed frame, so a right-hand wave should appear on the other side of the body, with left and right bone names swapped.
- **Fix:** negate X offsets and X translation on export, and negate the Y and Z rotation angles.
- **Test:** export a clip that raises the right hand, rebuild the pose in a right-handed frame, and check that the hand is on the actor's right.
- **Limit:** this changes existing output, so ask first. A flag or a changelog note may be preferred.

## 2. `smile` and `blink` events that can never run

- **Problem:** `compile_motion` in `movement/compose.py` handles `smile` and `blink`, but `PARAMS` lists neither. Both stop at `unsupported event` before reaching that code.
- **Fix:** remove the branches, or add both names to `PARAMS`. The docs keep face controls outside the portable format, which favours removal.
- **Test:** a scene with each event either works or gives the documented error.

## 3. Clip ends affecting each other in one-shot scenes

- **Problem:** `compile_motion` smooths the hip height with `periodic`, which wraps the last frame around to the first. A scene that ends in a different stance, such as after a walk, can therefore change the hip height at its start. `Bridge.blur` in `movement/retarget.py` already uses `mode='nearest'` for one-shot clips.
- **Fix:** use the same one-shot smoothing in `compile_motion`.
- **Test:** changing only the last half second of a scene leaves the first half second unchanged.

## 4. VRM rigs without finger bones

- **Problem:** `Avatar` in `movement/vrm_rig.py` rejects a model that lacks the index, middle or little proximal bones. VRM 1.0 makes all finger bones optional. `hand` in `movement/retarget.py` needs them because it builds the palm frame from those joints, and that frame sets the wrist rotation.
- **Fix:** when they are missing, take the palm frame from the hand bone's rest pose and the forearm direction. Apply the source hand rotation relative to the wrist and skip the fingers.
- **Test:** transfer one clip to a generated rig with and without fingers. The wrist rotation should agree within a small tolerance.
- **Related:** `aim` in the same file raises `ambiguous antiparallel segment` for opposite directions. `align` in `movement/rig.py` picks a stable fallback axis for that case, so `aim` could do the same.

## 5. Settling after a walk stops

- **Problem:** the `move` gate in `compile_motion` fades out between 0.31 s before and 0.24 s after the last step. Chest pitch and arm swing follow that gate directly, so the upper body stops with the feet and has no follow-through.
- **Fix:** add a short damped sway to the chest and arms, driven by the change in `move`, that ends at exactly zero.
- **Test:** the final pose is unchanged, joint speed stays bounded, and planted feet do not move.
- **Limit:** compare the clips by eye before proposing it.

## 6. Evaluating a scene at any single time

- **Problem:** `compile_motion` builds a whole clip at 60 fps with NumPy and SciPy filters. A Rust or WebAssembly runtime needs one pose at any time without the whole clip.
- **Evidence:** Elnath's [`ajian_gestures.rs`](../../crates/elnath_client/src/ajian_gestures.rs) does this for four gestures. It replaces the filtered hip ceiling with a closed-form rounded minimum.
- **Proposal:** open an issue asking whether a small per-time evaluator is wanted. The coordinate frame from candidate 1 must be settled first.

## Smaller test gap

`tests/smoke.py` has no `--scene` case. Candidates 2, 3 and 5 should each add one.
