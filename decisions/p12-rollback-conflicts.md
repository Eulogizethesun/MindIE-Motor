# p12 rollback conflict policy (PLAN §p12 第 52 轮「日志纯度与冲突解决」)

Date: 2026-11-17 (iteration 57, p12 re-record)
Owner: p12 fix-up

## Scope

`scripts/p12_rollback.sh` is the only allowed conflict-resolution entry for the
p12 revert drills (`--segment 2`, `--main`). The 52nd plan revision invalidated
the earlier logs (`out/p12-rollback-seg2.attempt5.log`,
`out/p12-rollback-main.attempt6.log`) because their `CONFLICT_RESOLVED` lines did
not carry `path=` / `decision=`, and requires rerunning seg2 and main after the
script change.

## Policy

For every path git reports as conflicted while reverting a batch-2 commit:

| path | strategy | rationale |
|---|---|---|
| `Cargo.lock` | `theirs` | the lock must follow the reverted workspace; `cargo check --workspace --locked` on the reverted tree proves the result |
| `scripts/p12_gate.sh` | `ours` | content conflicts come from later script-only fix-ups; the script is not product code and the rollback predicate (`cargo check` + upstream tests) does not depend on it |
| `scripts/p12_rollback.sh` | `ours` | modify/delete conflict: git leaves the HEAD version in the tree; keeping it preserves the re-run entry and it is not product code |
| `out/not-proven-history.json` | `ours` | append-only run ledger; the reverted tree must keep the current ledger so the harness stays readable |

No product path (`crates/motor-scheduler/**`, `fixtures/**`, other `crates/**`)
is ever resolved by this script: a conflict there fails the attempt.

Every resolved path prints

```text
CONFLICT_RESOLVED sha=<short-sha> path=<path> strategy=<theirs|ours|rm> decision=<decision-id>
```

where `<decision-id>` resolves to this file at the commit that introduced it.

## Drill target

The drill runs on the phase tree, not on a later HEAD:
`P12_ROLLBACK_AT=5bb17b28` (the p12 tip). After p13/p14 landed,
`crates/motor-scheduler/src/lib.rs` and `fixtures/MANIFEST.json` carry later
changes, so reverting p12 at a later HEAD produces product-path conflicts
(observed in `out/p12-rollback-main.attempt7.log`, invalid per the purity rule).
Running at the tip keeps the conflict set inside the closed path set and makes
`P12_ROLLBACK_HEAD` equal `commits[-1]`, as PLAN requires.

## Change to the batch-2 commit set

`batch2_commits()` used to revert every non-evidence/docs commit after
`BATCH2_BASE` (with fix-ups filtered by crate/fixtures paths). After p13/p14
landed that set silently included `9e66bf99`, `f9d0e68a` and `ddaae5e0`. The set
is now subject-scoped to the p12 batch-2 commits (`*"p12 批 2"*`), matching the
gate `commits[]` set: `679236b0 653bd20f 5f46261a 9419c2c4 8d6ca22e 5bb17b28`.
The p13 fixture EOL pin (`6f7b9e78`) is not part of the p12 revert set; it
touches `fixtures/` and `.gitattributes`, so it is neither reverted nor
registered as a `rollback_extra_commits` entry (that list only accepts
`scripts/**`, `decisions/**` and top-level `*.md`). It is documented in
`decisions/p13-fixture-eol-pin.md` instead.
