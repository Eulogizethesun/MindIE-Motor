# R84 p0 rollback decision (segment 32)

- `decision_id`: `r84-p0-rollback`
- `segment`: 32
- `commits`: `cbd9091f` (R83 execution-surface / harness landing)
- `base`: `cbd9091f^` = `d4ef65a9a8547b76111c48d273333fafbac4062c`
- `proved`: the revert of `cbd9091f` on top of the re-record tree exits 0 for the
  revert step itself (`REVERT_OK sha=cbd9091f revert_rc=0`), and every conflict is
  confined to documentation paths (closed set from PLAN §p12).
- `not_claimed`: this drill does not claim wall-clock ordering, nor that the
  reverted tree equals any historical tree; it only proves a clean revert of the
  named commit on this tip.
- `no_forged_timestamps`: true

## Conflict policy

`git revert cbd9091f` on the iteration-83 tip conflicts on two documentation
paths, both modified by later `[evidence]` commits:

| path | kind | strategy | reason |
|---|---|---|---|
| `PROGRESS.md` | `UU` | `ours` | keep the current board; the reverted commit only rewrote board prose |
| `decisions/r83-p17-rollback-extras.md` | `UD` | `rm` | the file was added by `cbd9091f`; a later evidence commit edited it, so the revert's delete must win to complete the revert |

No product path (`crates/`, `fixtures/`, `capabilities/`, `parity/`, `tests/`,
`motor/`, `build.sh`, `setup.py`) is conflict-resolved. Any product-path
conflict makes the attempt invalid (record-side check `rollback_conflict_errors`).
