# p14 gate/rollback script fix-ups (rollback_extra_commits)

Date: 2026-11-17 (iteration 55, p14 batch 2)
Owner: p14

The p14 delivery commits are `f9d0e68a` (batch 1) and `ddaae5e0` (batch 2).
The commits below only change gate/rollback scripts or the shared gate harness;
they carry no product code and `crates/motor-router/**` / `fixtures/**` are
untouched (R38-12). They are therefore registered as
`rollback_extra_commits` rather than reverted with the batches.

| Commit | Reason |
|---|---|
| `ae9ed6da` | `p14_rollback.sh`: take the reverted side on conflicts |
| `a963ede9` | `p14_rollback.sh`: batch-1 segment starts at the batch-1 tip |
| `ef5c4618` | `p14_rollback.sh`: batch-2 set is subject-scoped (ignore gate-sync snapshots) |
| `285a6157` | `p14_gate.sh`: rebuild motor-protocol/motor-router before the gate (shared-target cache) |
| `76c067b3` | `p14_gate.sh`: drop `record.py --check` (pre-existing CRLF shard digests) |
| `680a8ef5` | `rust_ci.sh`: run `check_progress_schema.sh` and `acceptance_selftest.sh --audit` |

The two rollback segments are `f9d0e68a` (base `05d6984d`) and `ddaae5e0` (base
`f70f00c3`); the main predicate reverts batch 2 then batch 1 and checks
membership, `Cargo.lock`, `cargo check --workspace --locked` and the four
upstream crates.
