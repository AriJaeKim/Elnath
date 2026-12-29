# W9-1 terminal bridge crossing calls

- Date: 2026-12-29 JST
- Tested commit: a1150a0a10fb47c180ae73a3bf0cdb24452cd0ee
- Base: origin/main at 190cb3639929b3c0aedb5ea19fe2ec6526383adf
- Host: Windows 11 x86_64 CPU workstation, debug profile without debug info

## Commands

PowerShell environment for verification

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1";
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim --bins -- --test-threads=1` | 4 terminal, 0 journal binary | 0 | 0 |
| `cargo test --locked -p elnath_sim --test expedition -- --test-threads=1` | 20 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 60 assets | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1), stale terminal call path and inventory | 0 |
| Executable smoke below | pass (exit 0) | 0 | 0 |

## Callers checked

The terminal loop reads the active place before `Journal::play`. Only a saved Cross with Progress and the expected place change emits the pair. Inline tests exercised both directions for A and B, a closed bridge, other Progress, redraw, switch, replay and a full journal after evaluation. The ridge round trip retained the existing integration fixture digest. The expedition suite exercised terminal and Journal handoff in both directions.

The first smoke launch failed to resolve a relative executable path. This corrected command exercised stdout and compared save bytes before and after replay.

```powershell
@'
import subprocess,tempfile,pathlib
with tempfile.TemporaryDirectory() as d:
    path=pathlib.Path(d)/"test.save"
    def run(cmd):
        return subprocess.check_output([pathlib.Path("target/debug/elnath.exe").resolve(),path],input=cmd.encode()).replace(b"\r\n",b"\n")
    output=run("cross\njoin\nridge\npickup\nhome\ndeliver\ncross\nboard\ncross\nswitch\ncross\ncross\nquit\n")
    for a in "AB":
        for x,y in [("Town","FarSign"),("FarSign","Town")]:
            msg=f"{a} left {x}.\n{a} reached {y}.\n".encode()
            assert output.count(msg)==1
            print(len(msg))
    assert output.count(b" left ")==output.count(b" reached ")==4
    saved=path.read_bytes()
    replay=run("board\nswitch\nquit\n")
    assert b" left " not in replay and b" reached " not in replay and saved==path.read_bytes()
    print(len(saved))
'@ | python -I -B -
```

## Performance and coding practices

The previous Progress arm emitted zero bytes. Each successful crossing now emits 32 UTF-8 bytes with LF endings, 128 bytes over four crossings. Replay emitted zero crossing bytes and preserved all 1,336 save bytes. The extra work is a place copy per command and direct formatted output on a completed crossing. No per-frame or simulation tick work changed. The terminal reuses Journal and adds no dependency.

## Limitations

The rollup owner must regenerate the shared architecture map and update the other shared indexes. Independent blind review remains pending. No GPU run or human playtest was performed. The failed-save case exercises the journal size limit, not a physical disk failure.