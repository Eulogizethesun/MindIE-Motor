# Capability matrix (A17 / A34)

Two kinds of entries live here:

- **runtime exemption** — a third-party Python payload that may execute in the final image.
  The authoritative machine-readable form is `capabilities/python-exempt.txt`; this table
  records the capability name, trigger switch, owner, removal condition and issue.
- **`scope-residual`** — source that stays in the repository but is **not** on the runtime or
  startup path (e.g. `examples/features/**`). Residual source does not ship in the image and
  does not block cutover.

## Runtime exemptions

| Capability | Trigger (config key = value) | Exact argv (registry id) | Fail-closed proof | Owner | Removal condition | Issue |
|---|---|---|---|---|---|---|
| `memcache_meta_service` (third-party `memcache_hybrid.MetaService` payload; the `.py` is an env shim) | `kv_store_backend=memcache` | `["python3", "$MEMCACHE_HOME/kv_store_backends.memcache.memcache_meta_service.py"]`, `["python3", "$CONFIGMAP_PATH/kv_store_backends.memcache.memcache_meta_service.py"]` | `MOTOR_A17_EXEMPT_DISABLE=1` → both launchers exit 1 with `A17_EXEMPT_DISABLED ...` before importing the payload; the default shape still starts it only under the memcache switch | p20 | memcache backend leaves the supported KV-store set (p22 decision `r98-p20-memcache-a17-exempt`) | `decisions/r98-p20-memcache-a17-exempt.md` |

## Native capabilities (fail-closed)

A17's third class: a native dependency that is neither a process (argv
exemption) nor shippable Rust. It must fail closed until a real loader is
delivered, and the failure is a phase acceptance obligation rather than a
waiver.

| Capability | Form | Trigger (config key = value) | Fail-closed proof | Owner | Removal condition |
|---|---|---|---|---|---|
| `ai_asset_obfuscate` (token/image permutation) | native `.so` (Python extension), **not** a process | `token_obfuscation_config.enable=true` / `image_obfuscation_config.enable=true` | `motor-router::obfuscation::ensure_obfuscation_supported(true)` returns `Err(OBFUSCATION_UNAVAILABLE_MESSAGE)` with **and** without `obfuscation-sdk`; `p14-obfuscation-negative` requires rc=86 + frozen stderr text; config hit fails startup | p14 (FFI spike may move ownership) | FFI loader delivered in the same commit as the A5 semantic change, with behavioural parity against the frozen Python reference |

## `scope-residual`

| Path set | Lines | Owner | Removal change id | Proof it is not on the runtime/startup path |
|---|---|---|---|---|
| `examples/features/**` (except `observability/ccae_reporter`) | ≈5.1k | MindIE Team | `post-cutover-python-zero` | Sample features only; no Dockerfile, role script, boot script or YAML template references them. Re-verified by the p22 grep gate. |
| `examples/features/fault_tolerance/ras_monitor` | ≈1.2k | MindIE Team | `post-cutover-python-zero` | Every Dockerfile `rm -rf`s this directory and no startup script references it (roadmap "明确不在范围"). |
| `examples/features/observability/ccae_reporter` | ≈2.4k | MindIE Team | `post-cutover-python-zero` | **`scope-residual`** (roadmap §Phase 20 澄清决策): p20 did not Rustify the optional reporter. Every role starts it only under `ENABLE_CCAE_REPORTER=1` (p20 batch A guard, default off); no Dockerfile, ConfigMap asset or YAML template installs it. `p20-features` records `P20_CCA_EXEMPT=scope-residual:examples/features/observability/ccae_reporter` and the gate runs the `--features tools` branch instead of `--test ccae_reporter`. |

## Not-proven contract

Phase-level unproven items are machine-readable in `out/not-proven-p<N>.json` (A34) and
aggregated into `out/not-proven.json` by p21. An `open` item with `closeable_by == "hardware"`
makes p21 `BLOCKED`; no time-based waiver is allowed.
