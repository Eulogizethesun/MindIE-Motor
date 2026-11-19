// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Controller fault-evidence layer (p9, `k8s` feature).
//!
//! The layer turns cluster evidence into fault records: the ConfigMap parser
//! (two device-key generations, switch keys, manual separation), the fault type
//! model with the Atlas 800I A2 attribution rules, and the Node / ConfigMap
//! watch replay state machine. Transport wiring (a real Kubernetes watch) is
//! deliberately a thin adapter over these pure units, so recorded events can be
//! replayed without a cluster.

pub mod configmap;
pub mod manager;
pub mod runtime;
pub mod watch;

// The pure type model lives outside the `k8s` gate (`crate::fault_types`) so
// phase p10's strategy layer (default features) can consume `FaultLevel` and
// the A2 attribution rules without enabling the watch transport.
pub use crate::fault_types as types;

pub use manager::{
    DeadlineScheduler, FaultManager, FaultPorts, HardwareFaultView, HardwareWindowOutcome,
    InstanceFaultSnapshot, IsolationAction, RefreshOutcome, SoftwareFaultReport,
    SoftwareFaultReportRequest, DEFAULT_FAULT_COLLECTION_TIMEOUT_SEC,
    DEFAULT_HARDWARE_FT_CORRELATION_WINDOW_SEC,
};

pub use configmap::{
    is_configmap_valid, normalize_device_list_value, normalize_fault_level_string,
    parse_device_fault_code, parse_json_string, parse_switch_fault_key, process_configmap_data,
    process_device_info, process_manually_separate_npu, process_switch_info,
    resolve_device_list_key,
};
pub use runtime::{FaultDecision, FaultDecisionSink, FaultRuntime};
pub use types::{
    a2_linkdown_targets_instance, collect_instance_chip_ids, engine_status_to_fault_code,
    fault_affects_instance, hardware_fault_identity, hardware_fault_storage_key,
    instance_requires_a2_linkdown_l6, instance_software_fault_key, is_800i_a2,
    is_a2_linkdown_pre_separate, is_non_a2_linkdown_noise, map_engine_status_to_fault_level,
    map_fault_level, map_fault_type, parse_npu_chip_ids, pre_separate_fault_affects_instance,
    software_fault_storage_key, FaultCategory, FaultInfo, FaultLevel, HardwareFaultType,
    InstanceMetadata, NodeMetadata, NodeStatus, NodeStatusValue, OriginFaultLevel,
};
pub use watch::{
    compute_backoff, fault_info_changed, ConfigMapWatchSession, NodeWatchSession, WatchEventType,
    BACKOFF_410, BACKOFF_INITIAL, BACKOFF_MAX, BACKOFF_MULTIPLIER,
};
