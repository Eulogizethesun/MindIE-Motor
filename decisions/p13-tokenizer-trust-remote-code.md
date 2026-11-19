# p13 — `trust_remote_code` is unsupported by the Rust tokenizer path

Date: 2026-11-17 (iteration 53)
Phase: p13
Frozen reference: tag `python-reference` = `bed3374ca0bd41b06dba99381a52d90cb5b7c62e`

## Context

The Python coordinator's `TokenizerManager` loads the model tokenizer with
`transformers.AutoTokenizer.from_pretrained(model_path, trust_remote_code=True)`
(`motor/coordinator/scheduler/policy/kv_cache_affinity.py:921,933`). With that
flag, `transformers` downloads and executes Python code from the model
repository. There is no equivalent in a Rust `tokenizers`-based implementation:
executing arbitrary remote Python from the scheduler hot path is neither
available nor desirable.

PLAN §p13 (`## Phases`) states the expected behaviour: "`transformers.AutoTokenizer
(trust_remote_code=True)` 无 Rust 等价物：默认用 `tokenizers` crate，不支持项
fail-closed 并记 not-proven."

## Decision

* The Rust path accepts only tokenizers that load without remote code.
* A request to use remote code fails closed with the documented constant
  `motor_scheduler::policy::tokenizer::TRUST_REMOTE_CODE_UNSUPPORTED`; it never
  silently degrades to a different tokenizer, because that would produce wrong
  prefix hashes and fake KV-cache affinity hits.
* The documented error text is frozen in `fixtures/p13/tokenizer_equivalence.json`
  (`trust_remote_code` section) and asserted by
  `cargo test -p motor-scheduler --test tokenizer_equivalence`.
* This is recorded as `out/not-proven-p13.json` item `p13-b1` with
  `closeable_by = never`: it is a contract difference, not a missing probe.

## Consequence for p22 cutover

Models that require `trust_remote_code=True` cannot use the Rust runtime until a
native tokenizer is published in the model directory (or a Rust-equivalent
rendering path is provided and frozen against the Python reference). The cutover
gate must keep this item visible; it is not waived.
