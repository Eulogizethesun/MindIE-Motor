# p8 gate rollback scope decision

- **Date**: 2026-11-16 (iteration 36)
- **Phase**: p8
- **Decision**: the batch-level rollback drill reverts the five code commits of
  p8 (`da61d31d`, `8f90cc20`, `4bd61e4a`, `cc3cd7df`, `87a0cc8a`) on a
  synthetic base commit. `ed271f0c` is a gate-script-only fix-up (it adds the
  `P8_ENV` echo line used by `--env-evidence`) and has no runtime or crate
  content; it is registered as `rollback_extra_commits` and is not reverted in
  the drill.

## Why

`record_phase_gate.sh` binds `rollback_segments[].base` to a commit that does
not equal any reverted sha. The drill therefore creates a synthetic base
(`git commit-tree HEAD^{tree} -p HEAD`, tree identical to the tested HEAD) and
reverts the phase commits in reverse order. Reverting a script-only echo change
would not change the reverted tree's behaviour, so it is excluded from the
segment and recorded here instead.

## Evidence

- `out/r36-p8-rollback-drill.log`: five `REVERT_OK ... revert_rc=0` lines,
  `P8_ROLLBACK_MEMBER_PRESENT=no`, `P8_ROLLBACK_LOCK_PRESENT=no`, and
  `[OK] rust_ci.sh completed` on the reverted tree
  (`P8_ROLLBACK_RUST_CI_RC=0`).
- Startup-level rollback (the PLAN p8 rollback action) is the python-mode
  contract leg inside `scripts/p8_gate.sh` (`contract-python=0`,
  `baseline-python=0`, provenance `actual=python`).
