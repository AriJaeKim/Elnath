# Architecture map visibility and fixture reuse

2026-12-27 JST. Base `a3c699892059f8d1a618b045c48b0a0029797896`.
Tested implementation `07ce226e6477379601b6fa0ff139cecd0047f46e`.

## Three-run timings

Windows, CPython 3.14.7, shared host. Each sample used a fresh process.
Wall time uses `time.perf_counter()` from launch through output collection.
Each row lists three runs in seconds, then their median. All checks exited 0.
Each module run passed all nine tests.

| Command | Revision | Run 1 | Run 2 | Run 3 | Median |
| --- | --- | ---: | ---: | ---: | ---: |
| `python -I -B tools/generate_architecture_map.py --check` | Base | 27.1013 | 26.8525 | 26.3527 | 26.8525 |
| Same | Indexed | 10.8588 | 10.5991 | 10.7460 | 10.7460 |
| `python -I -B -m unittest tools.test_architecture_map` | Base | 233.2269 | 231.5525 | 233.6697 | 233.2269 |
| Same | Indexed and shared fixture | 31.6826 | 32.4564 | 31.9511 | 31.9511 |

The check ran 2.50 times faster and the module ran 7.30 times faster.
Windows `GetProcessMemoryInfo` reported peak working sets for the three
check processes of 81,063,936, 81,039,360 and 81,014,784 bytes before,
then 81,096,704, 81,129,472 and 81,248,256 bytes after.
The median increased by 90,112 bytes.

The initial dotted invocation on stock Python failed before loading tests
because `-I` excludes the checkout from the import path. Both timed module
series used disposable `venv.EnvBuilder(with_pip=False)` environments with
the checkout root as the only line in `Lib/site-packages/repo.pth`.
The runner verified isolation and the imported module's workspace root
before timing. No packages were installed. A standalone invocation without
that setup is `python -I -B -m unittest discover -s tools -p test_architecture_map.py`.

## Resolution and render counts

- Of 280 files, 279 contain bodies. For each of those files a probe compared
  the new name buckets with the base resolver's visible functions grouped
  by name in workspace order. All 279 matched. Visibility scans fell from
  8,237 bodies to 279 files. At 8,259 functions per scan, that reduces
  candidate visits from 68,029,383 to 2,304,261 per render.
- An instrumented run loaded the original tests from `git show a3c69989:tools/test_architecture_map.py`
  against the indexed generator. All nine passed in 95.994 seconds with
  eight in-process workspace renders and one real subprocess check.
  The updated tests passed in 31.933 seconds with two independent in-process
  workspace renders and the same subprocess check. These are single unittest
  timings, separate from the medians. Wrappers counted calls to `generate`,
  `subprocess.run` and `run_main` while executing the real functions.
  Small fixture renders increased from three to eight.
- The missing, write, current, CRLF and stale cases exercised real files and
  returned `1, 0, 0, 0, 1` in order. Each of the nine tests also passed alone
  via `python -I -B tools/test_architecture_map.py ClassName.test_name`.

## Byte comparison and checks

The generated UTF-8 bytes, the checkout map and the base Git blob matched
exactly. Each was 1,960,991 bytes, SHA-256
`af3a5a835afdbca562d2c09a31dbdcc0921afd15a081cf859f2448430acfed76`.
The check below reproduces the comparison without writing the map.

```sh
python -I -B -c "import hashlib, pathlib, runpy, subprocess; g=runpy.run_path('tools/generate_architecture_map.py'); b=g['generate']().encode(); assert b==pathlib.Path(g['DEFAULT_OUTPUT']).read_bytes()==subprocess.check_output(['git','show','a3c699892059f8d1a618b045c48b0a0029797896:docs/ARCHITECTURE_MAP.md']); print(len(b),hashlib.sha256(b).hexdigest())"
```

- `python -I -B -m unittest discover -s tools -p "test_*.py"` passed 435 tests
  with zero failures, errors or skips on CPython 3.12.14 with Pillow 13.0.0.
- `python -I -B tools/audit_privacy.py` reported zero findings.
- `git diff --check` and `git diff --check a3c699892059f8d1a618b045c48b0a0029797896 HEAD` passed.
- No Rust edits, Cargo builds, generated map changes or CI edits.
