# Verification evidence

One file per pull request or slice. Parallel slices add separate files, so their evidence cannot conflict.

Name the file `YYYY-MM-DD-<slug>.md`, with the JST date and a short lowercase slug such as `2026-12-24-zone-prefetch.md`. Do not edit another slice's file. A rollup adds its own file for the combined run and links the slice files.

Runs before 2026-12-24 JST, and some from that day, are in the [feature catalog](../FEATURE_CATALOG.md#evidence-run). They stay there.

## Format

```markdown
# <What changed>

- Date: YYYY-MM-DD JST
- Tested commit: <full SHA>
- Base: <branch> at <full SHA>
- Host: <OS, CPU or GPU, debug or release>

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `<exact command>` | <count> | <count> | <count and reason> |

## Callers checked

<Callers of the changed code and how each was exercised. Write "None" with the reason if there are none.>

## Limitations

<What was not run or not proven. Say whether a GPU run was hidden and whether a person played it.>
```

A commit cannot contain its own SHA. Commit the change, test that commit, then add the evidence file in a second commit. If anything other than evidence changes afterwards, run the checks again and update the SHA.

For a command without test counts, write `pass` or `fail` and its exit code. Write `unknown` for a number that was not recorded, never 0. Keep saves, captures and logs out of the repository.
