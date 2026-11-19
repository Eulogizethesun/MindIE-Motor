// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! NodeManager auxiliary surface (PLAN.md p7, `--features aux`).
//!
//! Batch 1: engine FT manager, vLLM virtual inference, snapshot restore glue
//! and the DP scale-down proxy policy. Batch 2 adds the KV launcher and
//! yuanrong lifecycle. The `aux` feature is opt-in so p6 remains independently
//! verifiable (roadmap Phase 7 risk note).

pub mod dp_proxy;
pub mod engine_ft;
pub mod kv_launcher;
pub mod kv_shim;
pub mod snapshot;
pub mod virtual_inference;
pub mod yuanrong;

pub use dp_proxy::{DpProxy, DpProxySettings};
pub use engine_ft::{
    ApplyPorts, EngineFtConfig, EngineFtEntry, EngineFtManager, EngineFtProbe, EngineStatus,
    FaultSink, FtFinalize, FtGuard, FtProbeError, PollOutcome, StatusOutcome, UpdateAction,
    FT_APPLY_PATH, FT_STATUS_PATH, MAX_GUARD_LEASE_SEC,
};
pub use kv_launcher::{
    build_spec as build_kv_shim_spec, kind_for as kv_shim_kind_for, KvLauncherError, KvShimKind,
    KvShimSpec, KINDS as KV_SHIM_KINDS,
};
pub use kv_shim::{
    KvShimSupervisor, ShimHealth, ShimStartOutcome, ShimStopOutcome, KILL_WAIT_TIMEOUT_SEC,
};
pub use snapshot::{
    is_restored_from_host_side_snapshot, SnapshotGlue, RESTORED_FLAG_PATH, SNAPSHOT_METADATA_PATH,
    SNAPSHOT_WEIGHT_DIR, SNAPSHOT_WORKSPACE_DIR,
};
pub use virtual_inference::{
    build_completion_request, generate_request_id, is_error_ascend_global_log_level,
    parse_capacity_waiting_requests, parse_usage_from_line, should_enable_vllm_virtual_inference,
    AiCubeSample, CycleDecision, SkipReason, SpecError, StartOutcome, TargetIdentity,
    VirtualInferenceSpec, VirtualInferenceState, WarmupOutcome,
};
pub use yuanrong::{
    command_matches_worker, expand_args as expand_yuanrong_args, restart_backoff_seconds,
    validate_etcd_address, StdWorkerProbe, WorkerProbe, YuanrongHealth, YuanrongParams,
    YuanrongPrepare, YuanrongService, WORKER_KILL_TIMEOUT_S, WORKER_READY_TIMEOUT_S,
    WORKER_STOP_TIMEOUT_S,
};
