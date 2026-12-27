# Polymath 2.3 — Byte-budgeted completion of async mesh LODs

CPU verification on 2026-12-27 JST for code commit `b6cd450970229f3db28542b8582ecf8a8cd65c4c`, based on `3fc4fe9caf860a3084e08d0863effd6324f9ab01`.

## Results

| Check | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client mesh_lod` | 20 passed, 0 failed, 2 ignored, 0 measured, 939 filtered out |
| `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` | 0 warnings, 0 errors |
| `cargo fmt --all -- --check` | 0 diffs |
| `git diff --check` | 0 errors |
| Privacy scan of both changed files | 0 matches for hostnames, local user paths or personal identifiers |

## What the tests exercised

- The FIFO published 4,194,304 bytes, 4 bytes, an indivisible 4,194,308-byte tier pair and 4 bytes over four successive frames. The first frame included the skinned mesh's live vertex and morph buffers plus its replacement indices. The asset retained the worker's index buffer pointer.
- Seven staged results left room to start one more job. Blocking capture completed nine jobs in one update, including one oversized upload. Removal cleared pending requests, tasks and completions. A missing source also prevented publication before its removal event arrived.
- At both 20 m and 40 m, late hulls matched the displayed tier immediately. A new garment and trim held the entire group at Near across two upload frames. All parts switched together on the following frame.
- The thread-local allocation counter recorded zero allocations in warmed `switch` and `work` calls at 5 m, 20 m, 40 m and 5 m, and during queue fill and 32 rotations at capacity.

These CPU tests count mesh buffer bytes at publication. GPU transfer time and visual quality remain unverified. The two ignored Vulkan crowd tests for Aster and Yura await the RTX 2080 Ti pass. Rollup #149 will refresh the architecture map, feature catalog, systems list and backlog.
