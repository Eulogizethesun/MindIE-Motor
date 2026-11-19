# p4 batch B — transport, fixtures and plan-command notes

Anchor: `#p4-batch-b`. This file records implementation-level decisions for
p4 batch B (motor-rt io surface + motor-api-client). It is **not** an
acceptance artifact; gate evidence is the named `cargo test` / checker logs.

## 1. ETCD transport choice

The Python reference talks to etcd over gRPC (`motor/common/etcd/proto/rpc.proto`).
Batch B implements the same client state machine (`EtcdClient`) over an
`EtcdTransport` trait and ships `HttpEtcdTransport`, which speaks the etcd v3
**JSON gateway** (`/v3/kv/{put,range,deleterange,txn}` and
`/v3/lease/{grant,keepalive,revoke}`), including the streaming
`LeaseKeepAlive` reply (first newline-delimited JSON object).

Why not tonic: the roadmap names `tonic` + vendored proto as a preference, not
a frozen contract (PLAN A1–A40 carry no such anchor), and the JSON gateway
keeps the dependency surface to the in-repo HTTP client. The observable etcd
state — namespaced keys, `lock_prefix="/locks/"`, `Compare.CREATE`,
`sha256(str(list(data.items()))+version+timestamp)` — is byte-identical and is
pinned by `fixtures/p4/etcd_checksum_cases.json` (208 cases, both directions
through the Python contract leg).

**The live single-node etcd interop required by §p4 细节 is not available**:
the linux-gate probe (artifact `out/p4-gate-probe.attempt1.log`) shows no
`etcd`/`etcdctl`/`docker`/`podman`. Per §p4 细节 / A-14 this is recorded as an
open `closeable_by=local` item in `out/not-proven-p4.json`; p4 stays `blocked`
and is not marked done.

## 2. Certificate corpus

`scripts/gen_p4_fixtures.py` (generator, checked in) builds
`fixtures/p4/certs/*` from the fixed test keys under
`fixtures/p4/certs/keys/` and computes every outcome with the frozen Python
`CertValidationUtil` (`validate_ca_certs`, `validate_cert_and_key`,
`validate_revoke_list`, `validate_ca_crl`). The Rust side parses X.509 with
`x509-parser` and verifies RSA signatures with `rsa`, so validation does not
need OpenSSL headers at build time. Encrypted PKCS#8 keys are supported via
`pkcs8`/`scrypt`; traditional encrypted PEM (`Proc-Type`) is not.

The frozen corpus intentionally includes a 2048-bit leaf, an expired leaf, a
not-yet-valid leaf and an ECDSA leaf. Their expected outcomes come from the
Python reference (`fixtures/p4/cert_validation_cases.json`).

## 3. Plan-command notes (21st revision)

* §p4 细节 asks for `check_pytest_baseline.py --junit out/p4-contract.xml
  --platform linux`. The checker rejects any JUnit whose testcase count is
  below the platform baseline total (487 for `tests/config tests/common`);
  the contract leg is 15 tests, so this invocation fails with
  `(subset junit)` regardless of the contract results. The same revision also
  forbids skipping the contract leg. This is a plan/harness conflict, recorded
  in `out/gate-p4-contract-baseline.log`; the contract leg itself produces
  JUnit + meta and passes.
* §p4 细节 asks the purity white-list to be exactly
  `{motor-types,motor-protocol,motor-config,motor-rt}`. `cargo tree --edges
  normal` includes transitive crates, so the log also lists `motor-log` and
  `motor-sys` (legitimate A2 dependencies of `motor-rt`). The direct-edge set
  is captured with `--depth 1` and is exactly the four crates.

Both notes need a plan-audit decision; the session does not rewrite PLAN.md.

## 4. Purity

`motor-api-client` has exactly the four A2 direct edges. The negative
enumeration (`motor-deployer|coordinator|controller|node-manager|scheduler|router|metrics`)
returns no match (`out/p4-api-client-purity.direct.log`).
