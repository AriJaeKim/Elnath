# Elnath project rules

## Character & Model Fidelity (Paramount)

3D character models are the foundation of how users and AI interact with Elnath. Keep refining models, texturing, shaders, human anatomy, flesh and physics emulation, and motion until they reach 1:1 parity with flagship anime games (ZZZ / HoYoverse). Keep characters highly customizable. Support modular, private, local mature/adult layers while keeping the public MIT repository strictly SFW.

## Required references

Before planning, changing or reviewing gameplay, tools or architecture, read all three project indexes.

1. [Architecture map](docs/ARCHITECTURE_MAP.md) for entry points, call paths, state ownership and test locations.
2. [Feature catalog](docs/FEATURE_CATALOG.md) for player outcomes, current callers, evidence and gaps.
3. [Systems list](docs/SYSTEMS.md) for implementation boundaries, reference projects and integration decisions.

Use the [Elnath backlog and reference tracker](docs/BACKLOG.md) for the current milestone, queued work and bookmarked techniques. Keep implementation status in the indexes consistent with that backlog.

Check the relevant rows in the [OSS reference sheet](OSS_LANDSCAPE.md#first-slice-adoption-shortlist) and [adoption matrix](OSS_LANDSCAPE.md#adoption-matrix) before adding a dependency, asset, or parallel implementation. Search the current source and lockfile first. Follow [SPEC.md](SPEC.md) for the engine and licensing constraints and [CORE_LOOP.md](CORE_LOOP.md) for the playable fixture. [MECHANICS_LOCK.md](MECHANICS_LOCK.md) records proposals and open decisions.

## Change requirements

- Keep one simulation authority. Both front ends submit semantic intents through the journal. Keep rendering, device input and presentation time out of replay.
- Preserve terminal and desktop save compatibility. Verify both directions for changes that affect commands, content, receipts or replay.
- Update the feature and systems lists with affected callers, evidence, limitations and reference decisions in the same change. Mark a feature **Live & Wired** only when a player can use it through the named caller and a check exercises the behavior.
- Regenerate the architecture map with `python -I -B tools/generate_architecture_map.py`. Run `python -I -B tools/generate_architecture_map.py --check` before handoff. Review the flow diagram when changing ownership or call paths.
- Run the [checks](README.md#saves-and-checks) relevant to the change. Report skipped checks and distinguish a hidden GPU run from a human playtest. Keep saves and captures outside version control.
