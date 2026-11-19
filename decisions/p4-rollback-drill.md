# p4 batch-level rollback drill — segments, commands and evidence (iteration 29)

Anchor: `#p4-rollback-drill`. This file records the p4 rollback drill that both
PLAN.md §p4 ("统一回滚验证谓词") and `record_phase_gate.sh` require before p4 can ever
be marked `done`. plan-audit 1794802020 (`reviews/designer-verification-risk.md` F3)
flagged that the drill had **never** been executed and was not registered anywhere.

No product code, no test expectation, no fixture and no plan text was changed by this
iteration. The drill ran in a throw-away worktree outside the repository
(`C:/myprogram/code/motor/validation/p4-rollback`, removed afterwards).

## 1. Commit set and segments (A9)

Reverse-order revert of every p4 commit. Later phases (p5/p11) rewrote
`Cargo.lock` / `fixtures/MANIFEST.json` and `capabilities/deps-allowlist.toml`, so the
drill is segmented; each segment base is the previous segment's result commit and no
base equals a reverted sha (A9).

| Segment | Commits (reverted in reverse order) | Base | Result | Gate |
|---|---|---|---|---|
| seg1 | `3d717231` (p4-b1 etcd interop example/scripts) | `0388154f` (HEAD at drill time) | `1440a3c0` | `check --workspace --locked` rc=0 |
| seg2 | `39a4760b 879c2013 dab3d71d 8d2817b8 71302dde` (harness fix-up + batch B) | `1440a3c0` | `acd10a6c` → doc-keep `97dd6e90` | `check --workspace --locked` rc=0 |
| seg3 | `41cf87cf` (batch A: motor-rt / motor-sys) | `97dd6e90` | `7115d79e` | `check --workspace --locked` rc=0; up-line `cargo test` rc=0; covered pytest rc=0 |

`16fc2145`/`0ae06f66`/`59be635b`/`1dbdd842` are documentation-only evidence commits and are
outside the drill's code set (PROGRESS p4 `commit_sha` lists code commits only).

**Docs are not rolled back.** Reverting `71302dde` would revert `PLAN.md` and
`openspec/changes/mindie-motor-master/roadmap.md`; the session is forbidden to roll the
plan back. The restored docs were committed as `97dd6e90` before seg3 and that commit is
the seg3 base. The first seg3 attempt aborted (`git revert 41cf87cf` rc=128) because the
restored docs were left staged; the failure and the remediation are preserved verbatim
in the seg3 log.

## 2. Supported predicate on the fully rolled-back tree

* `cargo metadata --no-deps --locked` (host, rc=0): members are exactly
  `kv-conductor mindie-workload-shm motor-config motor-conformance
  motor-coordinator-domain motor-log motor-protocol motor-types`; `motor-rt`,
  `motor-sys`, `motor-api-client` are **absent**.
* `Cargo.lock`: `motor-rt`, `motor-sys`, `motor-api-client` entries **absent**.
* linux-gate `cargo check --workspace --locked` rc=0 (all three segments).
* linux-gate `cargo build -p mindie-workload-shm --locked` rc=0 and
  `cargo test -p motor-types -p motor-protocol -p motor-log -p motor-config
  -p kv-conductor -p motor-conformance --locked` rc=0 (venv injected for
  `shm_cross_read`).
* linux-gate `bash tests/run_tests.sh tests/config tests/common
  --junitxml out/p4-rollback.xml --meta out/p4-rollback.meta.json` = **487 passed**,
  `check_pytest_baseline.py --platform linux --meta` rc=0,
  `tools/parity/check_skips.py` rc=0 (PLAN §p4 rollback predicate (d)).

## 3. Artifacts

| Artifact | sha256 | Use |
|---|---|---|
| `out/p4-rollback-seg1.attempt1.log` | `cc725818e7f2263899af59aa6ff68716b9b81249f9596f28c904689a43a8c2ff` | seg1 log artifact |
| `out/p4-rollback-seg2.attempt1.log` | `162471c1dee87a939dcb5e408a9035d412b56767f0d779b33032c6fae69f950d` | seg2 log artifact |
| `out/p4-rollback-seg3.attempt1.log` | `78523472dfcc886d5b5539f6b73262cad02385a63d845beacf081d8d9923f234` | seg3 log artifact |
| `out/p4-rollback-drill.attempt1.log` | `90643d08781f5f43c108e582950d44cd13ff930a8b78d6be2a84bad6c3db9d70` | combined narrative (multiple gate identities; **not** a registerable `.log` artifact) |
| `out/r29-p4-rollback-drill.sh` | `c6605522d1e9a8981f53812934afa139597a7a36e74d72f19d5d4cf6e62b76c9` | drill driver (reproducible script) |

Each segment log carries exactly one `source_head`/`snapshot_tree` identity set, as
`record_phase_gate.sh` requires for `.log` artifacts, and one `REVERT_OK sha=<sha>
revert_rc=0` line per reverted commit.

## 4. Gate registration recipe (for the round that closes p4-b2)

`out/gate-p4.json` is **not** recorded in iteration 29: p4 is still `blocked` on
`p4-b2`, and `record_phase_gate.sh` requires a green phase gate. When p4-b2 is
adjudicated and the §p4 (a)(b) legs are re-run:

```bash
bash scripts/record_phase_gate.sh --phase p4 --gate-rc 0 --rollback-rc 0 \
  --rollback-reverted 3d717231 --rollback-reverted 39a4760b \
  --rollback-reverted 879c2013 --rollback-reverted dab3d71d \
  --rollback-reverted 8d2817b8 --rollback-reverted 71302dde \
  --rollback-reverted 41cf87cf \
  --rollback-segment "3d717231@0388154f4fc4c973e09772ab758490f53cbea52c@out/p4-rollback-seg1.attempt1.log@sha256:cc725818e7f2263899af59aa6ff68716b9b81249f9596f28c904689a43a8c2ff" \
  --rollback-segment "39a4760b,879c2013,dab3d71d,8d2817b8,71302dde@1440a3c00aad19eb533051bc3736da42c9c58467@out/p4-rollback-seg2.attempt1.log@sha256:162471c1dee87a939dcb5e408a9035d412b56767f0d779b33032c6fae69f950d" \
  --rollback-segment "41cf87cf@97dd6e908f0f9348e4ad24f43025ff39d80e73a8@out/p4-rollback-seg3.attempt1.log@sha256:78523472dfcc886d5b5539f6b73262cad02385a63d845beacf081d8d9923f234" \
  --env ... <then-current §p4 acceptance flags> ...
```

* `--rollback-extra-commit` is only needed when a reverted sha is **not** in the gate's
  `commits[]`; its grammar is `sha=reason=decision`. If the then-current p4 `commits[]`
  stays as PROGRESS lists it today (batch B + fix-ups, no `3d717231`), add:
  `--rollback-extra-commit "3d717231=p4-b1 evidence commit outside the commit_sha column=decisions/p4-rollback-drill.md"`.
* `--rollback-segment` grammar is `commits@base@log_artifact`; `commits` is
  comma-separated, `log_artifact` is `path@sha256:<hex>`. Each segment log contains one
  identity set and one `REVERT_OK sha=<sha> revert_rc=0` line per reverted commit, which
  is what `validate_rollback_log` checks.
* The combined `out/p4-rollback-drill.attempt1.log` must **not** be passed as an
  artifact: it carries several gate identity blocks.

## 5. Scope note

* No `#[ignore]`, no skip, no mock: every assertion above is a real command on the
  rolled-back tree.
* This drill does **not** close `p4-b2` and does **not** change p4's status. It removes
  only the "rollback never executed" gap (F3) so that the round that fixes `p4-b2` can
  finish p4 in one pass.
