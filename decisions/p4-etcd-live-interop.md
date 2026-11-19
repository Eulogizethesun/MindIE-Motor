# p4 live etcd interop — source, commands and evidence (p4-b1)

Anchor: `#p4-etcd-interop`. This file records the etcd **source** decision that
PLAN.md §p4 细节 / A-14 require ("single-node etcd on linux-gate: binary or
container, recorded in a decision") and the commands that produce the
bidirectional live evidence for `p4-b1`.

## 1. etcd source

* Binary: `/usr/local/bin/etcd` **3.5.17** on the linux-gate runner
  (`root@139.9.119.219:41842`), pre-provisioned by the operator on 2026-11-16;
  `etcdctl` 3.5.17 is next to it. No container runtime is available
  (`docker`/`podman` are missing), so the "binary" branch is the one used.
* The server is started by `scripts/p4_etcd_interop.sh` itself, lazily and
  idempotently: if `GET /version` already answers, the running instance is
  reused; otherwise a single-node etcd is started with

  ```bash
  etcd --name p4-interop --data-dir /tmp/p4-etcd-interop \
    --listen-client-urls http://127.0.0.1:2379 \
    --advertise-client-urls http://127.0.0.1:2379 \
    --listen-peer-urls http://127.0.0.1:2380 \
    --initial-advertise-peer-urls http://127.0.0.1:2380 \
    --initial-cluster p4-interop=http://127.0.0.1:2380 \
    --initial-cluster-state new --initial-cluster-token p4-interop
  ```

  The data dir is throw-away, the endpoint is loopback only. Each run uses a
  fresh namespace (`p4-interop-<utc>-<pid>-<direction>`), so runs do not share
  keys.
* The transport under test is the shipped `motor_rt::etcd::HttpEtcdTransport`
  (etcd v3 **JSON gateway**: `/v3/kv/*`, `/v3/lease/*`), i.e. exactly what the
  production client uses — see `decisions/p4-batch-b.md#1`.

## 2. Commands

```bash
bash workflow/linux-gate.sh --exec scripts/p4_etcd_interop.sh --direction rust-to-python
bash workflow/linux-gate.sh --exec scripts/p4_etcd_interop.sh --direction python-to-rust
bash workflow/linux-gate.sh --exec scripts/p4_etcd_interop.sh --direction lease-lock
```

Each direction is asymmetric on purpose:

* `rust-to-python`: `crates/motor-rt/examples/etcd_interop.rs` computes the
  checksum for the 208 frozen cases and writes them through the live JSON
  gateway; `scripts/p4_etcd_interop_peer.py` reads them back and recomputes
  with the frozen reference `PersistentState.calculate_checksum`.
* `python-to-rust`: the peer writes the same corpus with reference checksums;
  the Rust example reads them back and recomputes.
* `lease-lock`: live `LeaseGrant`/`LeaseKeepAlive`/`LeaseRevoke`, the
  compare-create lock (held / renew / release / re-acquire across two clients)
  and prefix persistence (`persist_data` → `restore_data`) against the server.

The script asserts `count >= 200` and an empty mismatch list for both
interop directions (`lease-lock` asserts an empty failure list). The Rust half
is an **example**, not a `--test` target: without `MOTOR_ETCD_ENDPOINT` it is
never silently counted as green by `cargo test --workspace`.

## 3. Evidence (iteration 26)

| Direction | Artifact | Result |
|---|---|---|
| rust-to-python | `out/p4-etcd-interop.rust-to-python.json` | count=208 equal=208 mismatches=[] |
| python-to-rust | `out/p4-etcd-interop.python-to-rust.json` | count=208 equal=208 mismatches=[] |
| lease-lock | `out/p4-etcd-interop.lease-lock.json` | failures=[] restored_entries=3 |

Probe of the runner before the run: `out/p4-etcd-probe.attempt1.log`
(etcd/etcdctl present, no listener yet, `/v3/kv/range` reachable after start).

`p4-b1` is closed with these artifacts. `p4-b2` (the two §p4 commands that
conflict with their own contract) is unchanged and still needs the plan-audit
revision, so p4 stays `blocked`.
