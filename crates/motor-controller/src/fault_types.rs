// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Fault-evidence type model (p9).
//!
//! Mirrors `motor/controller/fault_tolerance/fault_types.py`: the fault level /
//! category enumerations, the unified `FaultInfo`, the storage/identity keys and
//! the Atlas 800I A2 linkdown attribution rules. Every helper here is pure; the
//! watch and manager layers only move these values around.

use std::collections::BTreeSet;

use motor_types::Instance;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Fault category: hardware evidence or software (engine status) evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FaultCategory {
    #[default]
    Hardware,
    Software,
}

/// Node readiness as seen through the Node watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeStatus {
    Ready,
    NotReady,
}

impl NodeStatus {
    /// The wire spelling used by the Python reference.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "READY",
            Self::NotReady => "NOT_READY",
        }
    }
}

/// Hardware fault type as reported in the device ConfigMap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HardwareFaultType {
    #[serde(rename = "CardUnhealthy")]
    CardUnhealthy,
    #[serde(rename = "CardNetworkUnhealthy")]
    CardNetworkUnhealthy,
    #[serde(rename = "NodeUnhealthy")]
    NodeUnhealthy,
}

/// Static fault level string carried by the ConfigMap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OriginFaultLevel {
    #[serde(rename = "NotHandleFault")]
    NotHandleFault,
    #[serde(rename = "SubHealthFault")]
    SubHealthFault,
    #[serde(rename = "RestartRequest")]
    RestartRequest,
    #[serde(rename = "RestartBusiness")]
    RestartBusiness,
    #[serde(rename = "FreeRestartNPU")]
    FreeRestartNpu,
    #[serde(rename = "RestartNPU")]
    RestartNpu,
    #[serde(rename = "SeparateNPU")]
    SeparateNpu,
    #[serde(rename = "PreSeparateNPU")]
    PreSeparateNpu,
    #[serde(rename = "ManuallySeparateNPU")]
    ManuallySeparateNpu,
}

impl OriginFaultLevel {
    /// Parse the normalized spelling; unknown values map to `NotHandleFault`
    /// (Python falls back before constructing the enum).
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "SubHealthFault" => Self::SubHealthFault,
            "RestartRequest" => Self::RestartRequest,
            "RestartBusiness" => Self::RestartBusiness,
            "FreeRestartNPU" => Self::FreeRestartNpu,
            "RestartNPU" => Self::RestartNpu,
            "SeparateNPU" => Self::SeparateNpu,
            "PreSeparateNPU" => Self::PreSeparateNpu,
            "ManuallySeparateNPU" => Self::ManuallySeparateNpu,
            _ => Self::NotHandleFault,
        }
    }

    /// The configured spelling (`FaultLevel` values use the short forms).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotHandleFault => "NotHandleFault",
            Self::SubHealthFault => "SubHealthFault",
            Self::RestartRequest => "RestartRequest",
            Self::RestartBusiness => "RestartBusiness",
            Self::FreeRestartNpu => "FreeRestartNPU",
            Self::RestartNpu => "RestartNPU",
            Self::SeparateNpu => "SeparateNPU",
            Self::PreSeparateNpu => "PreSeparateNPU",
            Self::ManuallySeparateNpu => "ManuallySeparateNPU",
        }
    }
}

/// Severity level L0..L6 (higher = more aggressive recovery).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum FaultLevel {
    #[default]
    Healthy,
    L1,
    L2,
    L3,
    L4,
    L5,
    L6,
}

impl FaultLevel {
    /// Numeric value used by the Python enum.
    #[must_use]
    pub const fn value(self) -> i64 {
        match self {
            Self::Healthy => 0,
            Self::L1 => 1,
            Self::L2 => 2,
            Self::L3 => 3,
            Self::L4 => 4,
            Self::L5 => 5,
            Self::L6 => 6,
        }
    }

    /// Inverse of [`Self::value`]; unknown values yield `None`.
    #[must_use]
    pub const fn from_value(value: i64) -> Option<Self> {
        match value {
            0 => Some(Self::Healthy),
            1 => Some(Self::L1),
            2 => Some(Self::L2),
            3 => Some(Self::L3),
            4 => Some(Self::L4),
            5 => Some(Self::L5),
            6 => Some(Self::L6),
            _ => None,
        }
    }
}

impl Serialize for FaultLevel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.value())
    }
}

impl<'de> Deserialize<'de> for FaultLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = i64::deserialize(deserializer)?;
        Self::from_value(raw)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown fault level {raw}")))
    }
}

/// Special fault codes shared with NodeManager reports.
pub mod special_fault_code {
    /// Node reboot.
    pub const NODE_REBOOT: i64 = 0x000_0001;
    /// Engine process dead.
    pub const ENGINE_DEAD: i64 = 0x100_0001;
    /// Engine process unhealthy.
    pub const ENGINE_UNHEALTHY: i64 = 0x100_0002;
    /// Device-plugin CardNetworkUnhealthy / linkdown.
    pub const CARD_NETWORK_LINKDOWN: i64 = 0x8107_8603;
}

/// A2 PD-disaggregation isolation codes (keep PreSeparateNPU at L6).
pub const A2_PD_ISOLATION_FAULT_CODES: &[i64] = &[special_fault_code::CARD_NETWORK_LINKDOWN];
/// Linkdown codes treated as noise on non-A2 hardware.
pub const LINKDOWN_FAULT_CODES: &[i64] = &[special_fault_code::CARD_NETWORK_LINKDOWN];

/// Unified fault information for hardware and software evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaultInfo {
    #[serde(default)]
    pub fault_category: FaultCategory,
    #[serde(default = "default_fault_level")]
    pub fault_level: FaultLevel,
    #[serde(default)]
    pub fault_code: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault_type: Option<HardwareFaultType>,
    #[serde(default)]
    pub npu_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_fault_level: Option<OriginFaultLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_status: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_info: Option<serde_json::Map<String, serde_json::Value>>,
}

const fn default_fault_level() -> FaultLevel {
    FaultLevel::L1
}

impl FaultInfo {
    /// Hardware evidence built by the ConfigMap parser.
    #[must_use]
    pub fn hardware(
        fault_type: HardwareFaultType,
        npu_name: &str,
        fault_code: i64,
        origin_fault_level: OriginFaultLevel,
    ) -> Self {
        Self {
            fault_type: Some(fault_type),
            npu_name: npu_name.to_string(),
            fault_code,
            fault_level: map_fault_level(origin_fault_level),
            origin_fault_level: Some(origin_fault_level),
            ..Self::default()
        }
    }

    /// Software evidence from an engine status observation.
    #[must_use]
    pub fn from_engine_status(
        engine_id: i64,
        engine_status: i64,
        instance_id: Option<i64>,
        exception_type: &str,
        exception_message: &str,
        timestamp: Option<String>,
        additional_info: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> Self {
        Self {
            fault_category: FaultCategory::Software,
            fault_level: map_engine_status_to_fault_level(engine_status),
            fault_code: engine_status_to_fault_code(engine_status),
            exception_type: Some(exception_type.to_string()),
            exception_message: Some(exception_message.to_string()),
            engine_id: Some(engine_id),
            engine_status: Some(engine_status),
            instance_id,
            timestamp,
            additional_info: additional_info.or_else(|| Some(serde_json::Map::new())),
            ..Self::default()
        }
    }
}

impl Default for FaultInfo {
    fn default() -> Self {
        Self {
            fault_category: FaultCategory::Hardware,
            fault_level: FaultLevel::L1,
            fault_code: 0,
            fault_type: None,
            npu_name: String::new(),
            origin_fault_level: None,
            exception_type: None,
            exception_message: None,
            engine_id: None,
            engine_status: None,
            instance_id: None,
            timestamp: None,
            additional_info: None,
        }
    }
}

/// Engine status 1/2 (DEAD/UNHEALTHY) map to L2; everything else is L1.
#[must_use]
pub fn map_engine_status_to_fault_level(engine_status: i64) -> FaultLevel {
    if engine_status == 1 || engine_status == 2 {
        FaultLevel::L2
    } else {
        FaultLevel::L1
    }
}

/// Engine status to the NodeManager special fault code.
#[must_use]
pub fn engine_status_to_fault_code(engine_status: i64) -> i64 {
    match engine_status {
        1 => special_fault_code::ENGINE_DEAD,
        2 => special_fault_code::ENGINE_UNHEALTHY,
        _ => 0,
    }
}

/// Device-scoped key so equal fault codes on different NPUs do not collide.
#[must_use]
pub fn hardware_fault_storage_key(fault: &FaultInfo) -> String {
    format!(
        "{:x}:{}",
        fault.fault_code,
        if fault.npu_name.is_empty() {
            "node"
        } else {
            &fault.npu_name
        }
    )
}

/// Cluster-unique identity of one hardware fault observation.
#[must_use]
pub fn hardware_fault_identity(node_name: &str, fault: &FaultInfo) -> String {
    format!("{node_name}:{}", hardware_fault_storage_key(fault))
}

/// Per-instance DP key so a newer status replaces the prior one.
#[must_use]
pub fn software_fault_storage_key(fault: &FaultInfo) -> String {
    let engine_id = fault
        .engine_id
        .map_or_else(|| "unknown".to_string(), |id| id.to_string());
    fault.instance_id.map_or_else(
        || engine_id.clone(),
        |instance| format!("{instance}:{engine_id}"),
    )
}

/// Reporter-scoped key so endpoints of different NodeManagers do not collide.
#[must_use]
pub fn instance_software_fault_key(
    pod_ip: &str,
    node_manager_port: &str,
    engine_id: i64,
) -> String {
    format!("{pod_ip}:{node_manager_port}:{engine_id}")
}

/// Map the ConfigMap fault-type string (unknown values are node faults).
#[must_use]
pub fn map_fault_type(fault_type: &str) -> HardwareFaultType {
    match fault_type {
        "CardUnhealthy" => HardwareFaultType::CardUnhealthy,
        "CardNetworkUnhealthy" => HardwareFaultType::CardNetworkUnhealthy,
        _ => HardwareFaultType::NodeUnhealthy,
    }
}

/// Map the static origin level to the severity level (unknown → HEALTHY).
#[must_use]
pub fn map_fault_level(origin: OriginFaultLevel) -> FaultLevel {
    match origin {
        OriginFaultLevel::NotHandleFault | OriginFaultLevel::SubHealthFault => FaultLevel::L1,
        OriginFaultLevel::RestartRequest => FaultLevel::L2,
        OriginFaultLevel::RestartBusiness => FaultLevel::L3,
        OriginFaultLevel::FreeRestartNpu => FaultLevel::L4,
        OriginFaultLevel::RestartNpu => FaultLevel::L5,
        OriginFaultLevel::SeparateNpu
        | OriginFaultLevel::PreSeparateNpu
        | OriginFaultLevel::ManuallySeparateNpu => FaultLevel::L6,
    }
}

/// True for Atlas 800I A2, accepting both `800I_A2` and `800I-A2` spellings.
#[must_use]
pub fn is_800i_a2(hardware_type: &str) -> bool {
    hardware_type
        .trim()
        .replace('_', "-")
        .eq_ignore_ascii_case("800I-A2")
}

/// A2 CardNetworkUnhealthy that maps to PreSeparateNPU (must stay L6 for PD).
#[must_use]
pub fn is_a2_linkdown_pre_separate(fault: &FaultInfo, hardware_type: &str) -> bool {
    is_800i_a2(hardware_type)
        && fault.origin_fault_level == Some(OriginFaultLevel::PreSeparateNpu)
        && A2_PD_ISOLATION_FAULT_CODES.contains(&fault.fault_code)
}

/// Whether a linkdown is noise on this hardware (unknown/empty keeps legacy).
#[must_use]
pub fn is_non_a2_linkdown_noise(fault: &FaultInfo, hardware_type: &str) -> bool {
    let hardware = hardware_type.trim();
    if hardware.is_empty() || is_800i_a2(hardware) {
        return false;
    }
    LINKDOWN_FAULT_CODES.contains(&fault.fault_code)
}

/// Whether this instance keeps an A2 linkdown at L6 (P, D, or multi-pod union).
#[must_use]
pub fn instance_requires_a2_linkdown_l6(instance: &Instance) -> bool {
    match instance.role.as_str() {
        "prefill" | "decode" => true,
        "union" => instance.node_managers.len() > 1,
        _ => false,
    }
}

/// Parse chip ids from ConfigMap `npu_name` values.
///
/// Accepts `Ascend910-6`, `npu-4`, `npu0` and comma/semicolon-joined lists;
/// unparsable tokens are skipped.
#[must_use]
pub fn parse_npu_chip_ids(npu_name: &str) -> BTreeSet<i64> {
    let mut ids = BTreeSet::new();
    if npu_name.is_empty() {
        return ids;
    }
    for token in npu_name.replace(';', ",").split(',') {
        let token = token.trim();
        if token.is_empty() || token.starts_with("...") {
            continue;
        }
        if let Some(id) = parse_chip_token(token) {
            ids.insert(id);
        }
    }
    ids
}

fn parse_chip_token(token: &str) -> Option<i64> {
    let lower = token.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("ascend") {
        let digits = rest
            .chars()
            .take_while(|character| character.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        &rest[digits..]
    } else {
        lower.strip_prefix("npu")?
    };
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    if rest.is_empty() || !rest.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

/// Physical device ids this instance registered on its (non-headless) endpoints.
#[must_use]
pub fn collect_instance_chip_ids(instance: &Instance) -> BTreeSet<i64> {
    let mut ids = BTreeSet::new();
    for endpoints in instance.endpoints.values() {
        for endpoint in endpoints.values() {
            if endpoint.headless {
                continue;
            }
            for device in &endpoint.device_infos {
                if let Ok(id) = device.device_id.trim().parse::<i64>() {
                    ids.insert(id);
                }
            }
        }
    }
    ids
}

/// Whether an A2 linkdown fault should isolate this instance.
///
/// Ownership is the intersection of the ConfigMap chip ids and the instance
/// device ids. Unknown `npu_name` fails open; an instance without device ids
/// fails closed so a colocated INITIAL instance is not treated as the owner.
#[must_use]
pub fn a2_linkdown_targets_instance(
    fault: &FaultInfo,
    instance: &Instance,
    hardware_type: &str,
) -> bool {
    if !is_a2_linkdown_pre_separate(fault, hardware_type) {
        return true;
    }
    let chip_ids = parse_npu_chip_ids(&fault.npu_name);
    if chip_ids.is_empty() {
        return true;
    }
    let owned = collect_instance_chip_ids(instance);
    if owned.is_empty() {
        return false;
    }
    chip_ids.iter().any(|id| owned.contains(id))
}

/// Whether a node-level hardware fault should raise this instance's fault level.
#[must_use]
pub fn pre_separate_fault_affects_instance(
    fault: &FaultInfo,
    node_instance_count: usize,
    instance: &Instance,
    hardware_type: &str,
) -> bool {
    if fault.origin_fault_level != Some(OriginFaultLevel::PreSeparateNpu) {
        return true;
    }
    if fault.fault_level == FaultLevel::L6
        && is_a2_linkdown_pre_separate(fault, hardware_type)
        && !instance_requires_a2_linkdown_l6(instance)
    {
        return false;
    }
    if !a2_linkdown_targets_instance(fault, instance, hardware_type) {
        return false;
    }
    if fault.fault_level != FaultLevel::L6 {
        return true;
    }
    node_instance_count > 0
}

/// Metadata view of one node's fault evidence (p9 evidence snapshot).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeMetadata {
    pub node_name: String,
    pub instance_ids: BTreeSet<i64>,
    pub instance_pod_ips: std::collections::BTreeMap<i64, String>,
    pub instance_job_names: std::collections::BTreeMap<i64, String>,
    pub node_status: NodeStatusValue,
    pub hardware_fault_infos: std::collections::BTreeMap<String, FaultInfo>,
    pub software_fault_infos: std::collections::BTreeMap<String, FaultInfo>,
    pub scale_p2d_fault_generation: String,
    pub scale_p2d_handled_jobs: BTreeSet<String>,
}

/// Node status with the Python spellings (serde-friendly).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum NodeStatusValue {
    #[default]
    #[serde(rename = "READY")]
    Ready,
    #[serde(rename = "NOT_READY")]
    NotReady,
}

impl From<NodeStatus> for NodeStatusValue {
    fn from(status: NodeStatus) -> Self {
        match status {
            NodeStatus::Ready => Self::Ready,
            NodeStatus::NotReady => Self::NotReady,
        }
    }
}

impl NodeMetadata {
    /// New node with the Python defaults.
    #[must_use]
    pub fn new(node_name: &str) -> Self {
        Self {
            node_name: node_name.to_string(),
            instance_ids: BTreeSet::new(),
            instance_pod_ips: std::collections::BTreeMap::new(),
            instance_job_names: std::collections::BTreeMap::new(),
            node_status: NodeStatusValue::Ready,
            hardware_fault_infos: std::collections::BTreeMap::new(),
            software_fault_infos: std::collections::BTreeMap::new(),
            scale_p2d_fault_generation: new_generation_token(),
            scale_p2d_handled_jobs: BTreeSet::new(),
        }
    }

    /// Rearm on cleared L3+ hardware evidence; returns whether an ack was removed.
    pub fn reset_scale_p2d_if_faults_cleared(&mut self) -> bool {
        let actionable = self
            .hardware_fault_infos
            .values()
            .any(|fault| fault.fault_level >= FaultLevel::L3);
        if actionable {
            return false;
        }
        let had_handled_jobs = !self.scale_p2d_handled_jobs.is_empty();
        self.scale_p2d_handled_jobs.clear();
        self.scale_p2d_fault_generation = new_generation_token();
        had_handled_jobs
    }
}

/// Process-unique generation token (Python uses `uuid4().hex`).
fn new_generation_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{nanos:032x}{counter:016x}")
}

/// Instance-scoped recovery metadata (p9 evidence chain).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstanceMetadata {
    pub instance_id: i64,
    pub software_fault_infos: std::collections::BTreeMap<String, FaultInfo>,
    pub fault_level: FaultLevel,
    pub fault_code: i64,
    pub strategy_fault_level: FaultLevel,
    pub prev_strategy_failed: bool,
    pub prev_strategy_name: String,
    pub prev_strategy_fallback: String,
    pub handled_hardware_faults: BTreeSet<String>,
    /// First actionable hardware observation that opened the recovery window.
    #[serde(default)]
    pub hardware_fault_observed_at: Option<f64>,
    /// Start of the current incomplete software FT status round.
    #[serde(default)]
    pub fault_collection_started_at: Option<f64>,
    /// First DEAD observation per DP rank (Python excludes these from dumps).
    #[serde(default, skip_serializing)]
    pub software_dead_observed_at: std::collections::BTreeMap<i64, f64>,
    /// First UNHEALTHY observation per DP rank (Python excludes these from dumps).
    #[serde(default, skip_serializing)]
    pub software_unhealthy_observed_at: std::collections::BTreeMap<i64, f64>,
    pub recovery_ready: bool,
    pub ignored_pre_ready_hardware_faults: BTreeSet<String>,
    pub recovery_plan_source: String,
    pub recovery_plan_strategy: String,
    pub recovery_plan_fallback: String,
}

impl InstanceMetadata {
    /// New instance metadata with the Python defaults.
    #[must_use]
    pub fn new(instance_id: i64) -> Self {
        Self {
            instance_id,
            software_fault_infos: std::collections::BTreeMap::new(),
            fault_level: FaultLevel::Healthy,
            fault_code: 0,
            strategy_fault_level: FaultLevel::Healthy,
            prev_strategy_failed: false,
            prev_strategy_name: String::new(),
            prev_strategy_fallback: String::new(),
            handled_hardware_faults: BTreeSet::new(),
            hardware_fault_observed_at: None,
            fault_collection_started_at: None,
            software_dead_observed_at: std::collections::BTreeMap::new(),
            software_unhealthy_observed_at: std::collections::BTreeMap::new(),
            recovery_ready: true,
            ignored_pre_ready_hardware_faults: BTreeSet::new(),
            recovery_plan_source: String::new(),
            recovery_plan_strategy: String::new(),
            recovery_plan_fallback: String::new(),
        }
    }
}

/// Whether one hardware fault is actionable for the instance's current level.
///
/// Mirrors `_InstanceFaultSnapshot` filtering: PreSeparateNPU attribution only
/// applies to instances the evidence reaches; other levels always count.
#[must_use]
pub fn fault_affects_instance(
    fault: &FaultInfo,
    node_instance_count: usize,
    instance: &Instance,
    hardware_type: &str,
) -> bool {
    pre_separate_fault_affects_instance(fault, node_instance_count, instance, hardware_type)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_level_round_trips_through_serde() {
        for level in [
            FaultLevel::Healthy,
            FaultLevel::L1,
            FaultLevel::L2,
            FaultLevel::L3,
            FaultLevel::L4,
            FaultLevel::L5,
            FaultLevel::L6,
        ] {
            let text = serde_json::to_string(&level).expect("serialize level");
            assert_eq!(text, level.value().to_string());
            let parsed: FaultLevel = serde_json::from_str(&text).expect("deserialize level");
            assert_eq!(parsed, level);
        }
        assert!(serde_json::from_str::<FaultLevel>("7").is_err());
    }

    #[test]
    fn storage_keys_follow_the_python_forms() {
        let fault = FaultInfo::hardware(
            HardwareFaultType::CardUnhealthy,
            "npu-0",
            0x1001,
            OriginFaultLevel::SeparateNpu,
        );
        assert_eq!(hardware_fault_storage_key(&fault), "1001:npu-0");
        assert_eq!(
            hardware_fault_identity("node-a", &fault),
            "node-a:1001:npu-0"
        );
        let node_fault = FaultInfo::hardware(
            HardwareFaultType::NodeUnhealthy,
            "",
            0x2001,
            OriginFaultLevel::SeparateNpu,
        );
        assert_eq!(hardware_fault_storage_key(&node_fault), "2001:node");
        assert_eq!(
            instance_software_fault_key("10.0.0.1", "8080", 3),
            "10.0.0.1:8080:3"
        );
    }

    #[test]
    fn npu_chip_ids_accept_both_generations() {
        let ids = parse_npu_chip_ids("Ascend910-0, npu-3,Ascend910-7");
        assert_eq!(ids.into_iter().collect::<Vec<_>>(), vec![0, 3, 7]);
        assert!(parse_npu_chip_ids("Ascend910-abc,npu0").contains(&0));
        assert!(parse_npu_chip_ids("InvalidName").is_empty());
    }

    #[test]
    fn non_a2_linkdown_is_noise_but_unknown_hardware_keeps_it() {
        let fault = FaultInfo::hardware(
            HardwareFaultType::CardNetworkUnhealthy,
            "npu-0",
            special_fault_code::CARD_NETWORK_LINKDOWN,
            OriginFaultLevel::PreSeparateNpu,
        );
        assert!(is_non_a2_linkdown_noise(&fault, "800I_A3"));
        assert!(!is_non_a2_linkdown_noise(&fault, "800I-A2"));
        assert!(!is_non_a2_linkdown_noise(&fault, ""));
        assert!(is_a2_linkdown_pre_separate(&fault, "800I_A2"));
    }

    #[test]
    fn node_metadata_rearms_only_when_l3_plus_clears() {
        let mut node = NodeMetadata::new("node-a");
        node.hardware_fault_infos.insert(
            "1001:npu-0".to_string(),
            FaultInfo::hardware(
                HardwareFaultType::CardUnhealthy,
                "npu-0",
                0x1001,
                OriginFaultLevel::RestartBusiness,
            ),
        );
        node.scale_p2d_handled_jobs.insert("job-a".to_string());
        assert!(!node.reset_scale_p2d_if_faults_cleared());
        node.hardware_fault_infos.clear();
        assert!(node.reset_scale_p2d_if_faults_cleared());
        assert!(node.scale_p2d_handled_jobs.is_empty());
    }

    #[test]
    fn engine_status_mapping_matches_python() {
        assert_eq!(map_engine_status_to_fault_level(1), FaultLevel::L2);
        assert_eq!(map_engine_status_to_fault_level(2), FaultLevel::L2);
        assert_eq!(map_engine_status_to_fault_level(0), FaultLevel::L1);
        assert_eq!(
            engine_status_to_fault_code(1),
            special_fault_code::ENGINE_DEAD
        );
    }

    #[test]
    fn default_fault_info_uses_l1() {
        assert_eq!(FaultInfo::default().fault_level, FaultLevel::L1);
    }
}
