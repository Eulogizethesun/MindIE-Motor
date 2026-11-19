# p14 `obfuscation-sdk`: the feature does not lift the fail-closed gate

Date: 2026-11-17 (iteration 55, p14 batch 2)
Owner: p14

## Decision

PLAN A5 (55th revision) freezes the semantics of `motor-router`'s
`obfuscation-sdk` feature: until a real FFI loader (dlopen + behavioural parity
with the frozen Python reference) is delivered **in the same commit** as the A5
revision, enabling the feature must not admit obfuscated inference.
`ensure_obfuscation_supported(true)` therefore returns
`Err(OBFUSCATION_UNAVAILABLE_MESSAGE)` with and without the feature.

- The feature still exists and compiles the placeholder module
  (`obfuscation_sdk::sdk_path_compiled_in`), so the default build and the
  intended integration point stay distinguishable.
- `tests/obfuscation_fail_closed.rs` asserts `Err` under both feature sets; the
  previous "allowed with the opt-in SDK feature" test was the deviation A5 calls
  out and is removed.
- `obfuscation-reject` remains a negative-test-only switch (`gates_code=false`):
  the p14 gate requires exit code **86** and the frozen stderr message. Cargo
  failing with 101 (feature not declared) is rejected.

## Registry

- `capabilities/capability-matrix.md` — native capability section with the
  `ai_asset_obfuscate` row (fail-closed, no argv exemption because it is a `.so`,
  not a process).
- `capabilities/deps-allowlist.toml` — both features were already registered by
  p14 batch 1; `p14-features` / `p14-feature-gating` re-check them.
