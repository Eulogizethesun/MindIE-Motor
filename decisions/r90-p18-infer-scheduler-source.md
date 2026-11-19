# r90 — p18 infer role: scheduler ZMQ instance source

## Context

p18 batch A delivered the process model (`process/**`) and the inference ingress
(`infer/**`), but `motor-coordinator --role infer` still exited with
`2` because the ingress had no instance source. The scheduler instance source
is what turns router-class selection from a test-only port (`StaticScheduler`)
into a live view, so it is the last batch-A item that has to land before batch B
(Rust daemon takeover, four-role provenance, standalone smoke).

## Decision

1. **The coordinator binary owns a scheduler DEALER pull loop.**
   `crates/motor-coordinator-api/src/infer/scheduler_port.rs` adds
   `SchedulerSnapshot` (a `SchedulingPort` over `RwLock<SchedulerView>`) and
   `SchedulerWorker` (a named thread that sends `get_available_instances` once
   per refresh interval and reconnects on failure). The decode mirrors the
   reference's response shape (`{"instances": [...]}`); the SHM workload patch
   stays with p12's `SchedulerInstanceCache` and is not re-implemented here.

2. **`motor-scheduler/runtime` is enabled by this crate.**
   The p12 opt-in feature (default off at the crate level) owns the blocking
   DEALER/ROUTER transports. `motor-coordinator-api` is the first production
   consumer: the role cannot serve inference without the control-plane socket,
   so the `cfg(unix)` dependency enables it. The feature stays opt-in for
   `motor-scheduler` itself and for every other crate; no default feature is
   turned on. The `runtime` feature's `[[feature_gate]]` (owner p12) is
   untouched, and `check_deps_dag.sh --stage features` still sees it as opt-in.

3. **`--role infer` binds through the p18 REUSEPORT path.**
   The role uses `process::bind_worker_listener(..., inherited=None)` so every
   worker binds its own `SO_REUSEPORT` socket (worker index from
   `worker_index`), and fails closed when the bind fails, matching
   `inference_manager.run_inference_worker_proc`. `scheduler_address` mirrors
   the reference `SchedulerProcessConfig.frontend_address`
   (`ipc://<tempdir>/scheduler_frontend`).
   The accept loop is the concurrent `http::serve_parallel` (one thread per
   connection, 1024 in-flight cap): one engine call can hold a request for
   `infer_timeout`, so a serial accept loop would let one slow request stall a
   whole worker. Beyond the cap the connection gets `503` instead of queueing.

4. **`metaserver_address` stays `None` this round.**
   The per-worker metaserver sidecar (`worker_metaserver_port`, Trigger P/D
   callbacks) is batch B. Advertising a derived `host:port` whose listener does
   not exist would make every Trigger decode fail inside the engine with an
   unrelated error; `None` makes the ingress reject Trigger P/D with an
   explicit `503` until the sidecar is served.

## Deliberately not in this increment

* The SUB half of the scheduler client (`instance_change` deltas,
  circuit-breaker events, agent-status events). `SchedulerSnapshot::
  apply_circuit_breaker` is already the state hook the listener will drive;
  until the subscription lands a breaker change is visible on the next pull.
* Streaming, the per-worker metaserver sidecar, unified-PD handoff and the
  Rust daemon (`--role daemon`) remain 501 / exit-2, and stay batch B.
* Connection concurrency is thread-per-connection with a fixed cap, not an
  event loop; a keep-alive / streaming rewrite belongs with the streaming work.
