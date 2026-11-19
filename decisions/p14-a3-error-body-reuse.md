# p14 A3 fix-up: error bodies only from `motor-protocol::http_error`

Date: 2026-11-17 (iteration 55, p14 batch 2)
Owner: p14

## Decision

`motor-router` no longer builds `{"error": {message, type, code}}` or
`{"detail": ...}` envelopes itself. Both shapes come from
`motor_protocol::http_error`:

- `error_body(message, error_type, code)` — key order frozen as
  `message`, `type`, `code`; used by `render_precommit_error` (transport,
  timeout, upstream fallback) and `render_committed_error_chunk`.
- `detail_body(detail: &str)` — FastAPI/Starlette string detail; existing p2 API.
- `detail_body_value(detail: &serde_json::Value)` — **additive** p2 extension for
  structured (422) details, delivered in the same commit as this decision
  (PLAN A3, 55th revision).

The negative enumeration in `scripts/p14_gate.sh` rejects any
`"error".to_string()` / `"detail".to_string()` (or `.into()`) object construction
under `crates/motor-router/src/**` and requires at least one
`motor_protocol::http_error` call. `p14-a3-error-body-reuse` therefore fails if a
second generator reappears.

## Compatibility

The frozen `fixtures/p14/error_mapping.json` matrix is byte-identical after the
refactor (`cargo test -p motor-router --test error_mapping`); string details keep
the exact `{"detail":"..."}` bytes and the error envelope keeps its key order.
Structured details are serialized from `serde_json::Value`; key order for a
multi-key object follows `serde_json`'s map order, which is acceptable because
the router's structured details are produced by pydantic 422 bodies that will be
validated in p15/p17 rather than asserted byte-for-byte here.
