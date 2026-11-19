# p5 — workload SHM safe API / cross-read decision

Date: 2026-11-16 (iteration 23). Phase: p5. Scope: only p5 deliverables; no plan text edited.

## 1. What p5 delivers

`mindie-workload-shm` keeps its existing crate, C ABI (`ABI_VERSION = 3`), layout (`SCHEMA_VERSION = 5`,
64B header / 32B entry, magic `WKLD`) and zero internal dependencies. p5 adds:

- `src/api.rs`: the **safe Rust API** (`SharedLedger`, `EntrySpec`, `SlotKey`, `CasOutcome`, `Header`,
  `ShmError`) that Rust components (p12 coordinator scheduler and later) consume directly instead of
  going through `ctypes`. It is a thin typed layer over the same `Segment` implementation that backs
  the C ABI, so both callers share one layout and one CAS rule set. Create/attach are extracted into
  `create_segment_impl` / `attach_segment_impl`; the C ABI entry points are unchanged in signature.
- Named test targets: `tests/layout.rs`, `tests/cas_aba.rs`, `tests/mixed_version.rs`.
- `crates/motor-conformance/tests/shm_cross_read.rs` + `scripts/p5_shm_cross_read_peer.py`
  (Rust⇄Python cross-read, hexdump compared, schema-4 refusal), and `scripts/p5_gate.sh`.
- Stale "schema 4" documentation in `workload_shm_rs/Cargo.toml` and `workload_shm/native.py`.

## 2. Test-only dev-dependency `motor-conformance → mindie-workload-shm`

PLAN §Phases p5 requires `cargo test -p motor-conformance --test shm_cross_read`, which needs the
crate as a dev-dependency. It is declared **target-scoped**:

```toml
[target.'cfg(target_os = "linux")'.dev-dependencies]
mindie-workload-shm = { path = "../../motor/coordinator/workload_shm_rs" }
```

- `motor-conformance` is `kind = "test-only"`; A2's prohibition is *production → conformance* and
  `mindie-workload-shm → any motor crate`, neither of which this edge violates.
- `check_deps_dag.sh --stage structure|plan-edges` passes unchanged (the `[allowed]` graph is the
  production graph; no plan edit is implied).
- Target-scoping keeps the host gate `cargo test -p kv-conductor -p motor-conformance --locked`
  working on win32 (the crate is a POSIX shm/mmap cdylib, B1). On Linux the test target is real and
  non-empty; `check_test_targets.py` sees it.
- `Cargo.lock` gains exactly one line (`"mindie-workload-shm"` in the conformance dependency list).

## 3. Cross-read execution surface (no skip, no mock)

`shm_cross_read` drives the **shipped** binding: it loads `workload_shm/native.py` (ctypes, `MIN_ABI_VERSION`
guard) via `importlib`, not a re-implementation. That binding imports `motor.common.logger` /
`PDRole`, which need the R3 venv's pydantic, so the interpreter is resolved in this order:

1. `MOTOR_SHM_CROSS_PYTHON` (set by `scripts/p5_gate.sh`, and by `scripts/rust_ci.sh` when the
   operator-provided `/srv/workspace/mindie-motor-gate/venv311` exists);
2. `python3` from `PATH`.

If the cdylib (`WORKLOAD_SHM_LIB`, `target/{debug,release}`, or the packaged lib dir) or the
interpreter is missing, the test **fails**; it never skips. `rust_ci.sh` builds the cdylib
(`cargo build -p mindie-workload-shm --locked`) before `cargo test --workspace` because `cargo test`
builds only the rlib.

`native.py` logs to stdout; the peer emits its payload on a single `P5_JSON ` line so the Rust side
parses it deterministically without suppressing the shipped logger.

## 4. Purity assertion vs. the gate path

The literal `! cargo tree -p mindie-workload-shm | grep -q 'motor-'` is red on the linux-gate because
the checkout path itself is `/srv/workspace/mindie-motor-gate/work/...` (contains `motor-`). The gate
uses the semantically identical crate-name form:

```bash
! cargo tree -p mindie-workload-shm --prefix none --no-dedupe | tail -n +2 | grep -qE '^motor-'
```

(host paths such as `MindIE-Motor` are uppercase and never matched the literal command). No
dependency edge is hidden by this; `cargo-exact` still checks the production graph in both directions.

## 5. Rollback predicate conflict (consumed, not rewritten)

`roadmap.md` §Phase 5 still says the rollback drill asserts the `.so` "no longer produced". PLAN.md
§Phases p5 (21st plan-audit revision, R21-3) explicitly supersedes that: p5 adds no crate, so after
`git revert` the existing crate still builds the `.so`; the drill must assert `bash build.sh` rc0
**and** the artifact present, plus `cargo test -p mindie-workload-shm --locked` and
`cargo test -p kv-conductor -p motor-conformance --locked` rc0 on the revert tree (linux-gate). Per
A40 PLAN wins; roadmap text is left for plan-audit to sync (the runner does not edit the plan).

The drill log is `out/p5-rollback-drill.attempt1.log`, executed in a detached worktree at the p5
commit with `git revert --no-edit` applied, driven through `workflow/linux-gate.sh` so the
Linux-only crate tests run on the authoritative surface.
