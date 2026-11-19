// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p9 batch 2: fault evidence chain against the Python `FaultManager` flow.

#![cfg(feature = "k8s")]

use std::collections::{BTreeMap, BTreeSet};

use motor_controller::fault::manager::{
    DeadlineScheduler, FaultManager, FaultPorts, HardwareWindowOutcome, IsolationAction,
    SoftwareFaultReport, SoftwareFaultReportRequest,
};
use motor_controller::fault::types::{
    hardware_fault_identity, FaultCategory, FaultInfo, FaultLevel, HardwareFaultType,
    OriginFaultLevel,
};
use motor_types::ids::InsStatus;
use motor_types::resources::{DeviceInfo, Endpoint, Instance, NodeManagerInfo};

#[derive(Default)]
struct MockPorts {
    instances: BTreeMap<i64, Instance>,
    separated: BTreeSet<i64>,
    separated_calls: Vec<i64>,
    recovered_calls: Vec<i64>,
}

impl FaultPorts for MockPorts {
    fn instance(&self, instance_id: i64) -> Option<&Instance> {
        self.instances.get(&instance_id)
    }

    fn is_separated(&self, instance_id: i64) -> bool {
        self.separated.contains(&instance_id)
    }

    fn separate(&mut self, instance_id: i64) {
        self.separated.insert(instance_id);
        self.separated_calls.push(instance_id);
    }

    fn recover(&mut self, instance_id: i64) {
        self.separated.remove(&instance_id);
        self.recovered_calls.push(instance_id);
    }
}

#[derive(Default)]
struct MockScheduler {
    deadlines: Vec<f64>,
}

impl DeadlineScheduler for MockScheduler {
    fn schedule_deadline(&mut self, seconds: f64) {
        self.deadlines.push(seconds);
    }
}

fn endpoint(id: i64, pod_ip: &str, port: &str, chip_id: &str) -> Endpoint {
    Endpoint {
        id,
        ip: pod_ip.to_string(),
        business_port: port.to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status: Default::default(),
        device_infos: vec![DeviceInfo {
            device_ip: None,
            device_id: chip_id.to_string(),
            rank_id: id.to_string(),
            super_device_id: None,
        }],
        hb_timestamp: 0.0,
        workload: Default::default(),
        headless: false,
        engine_rank: None,
    }
}

fn instance(id: i64, role: &str, status: InsStatus, pod_ip: &str, port: &str) -> Instance {
    let mut endpoints = BTreeMap::new();
    let mut pod = BTreeMap::new();
    pod.insert(id, endpoint(id, pod_ip, port, "0"));
    endpoints.insert(pod_ip.to_string(), pod);
    Instance {
        job_name: format!("job-{id}"),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id,
        role: role.to_string(),
        status,
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: vec![NodeManagerInfo {
            pod_ip: pod_ip.to_string(),
            port: port.to_string(),
            device_num: 1,
        }],
        endpoints,
        gathered_workload: Default::default(),
    }
}

fn hardware_fault(
    fault_type: HardwareFaultType,
    npu_name: &str,
    code: i64,
    origin: OriginFaultLevel,
) -> FaultInfo {
    FaultInfo::hardware(fault_type, npu_name, code, origin)
}

fn node_with_instance(manager: &mut FaultManager, node_name: &str, instance_id: i64, pod_ip: &str) {
    let node = manager
        .nodes
        .entry(node_name.to_string())
        .or_insert_with(|| motor_controller::fault::types::NodeMetadata::new(node_name));
    node.instance_ids.insert(instance_id);
    node.instance_pod_ips
        .insert(instance_id, pod_ip.to_string());
    node.instance_job_names
        .insert(instance_id, format!("job-{instance_id}"));
}

#[test]
fn recovery_ready_baseline_ignores_l4_hardware_and_clears_stale_software() {
    let mut manager = FaultManager {
        enable_dp_scale_down: true,
        ..FaultManager::default()
    };
    let mut ports = MockPorts::default();
    ports.instances.insert(
        1,
        instance(1, "decode", InsStatus::Active, "10.0.0.1", "8080"),
    );
    manager.ensure_instance(1);
    node_with_instance(&mut manager, "n1", 1, "10.0.0.1");

    let mut fault = hardware_fault(
        HardwareFaultType::CardUnhealthy,
        "npu-0",
        0x1001,
        OriginFaultLevel::SeparateNpu,
    );
    fault.fault_level = FaultLevel::L4;
    assert_eq!(fault.fault_level, FaultLevel::L4);
    manager
        .nodes
        .get_mut("n1")
        .expect("node")
        .hardware_fault_infos
        .insert("1001:npu-0".to_string(), fault.clone());
    manager
        .nodes
        .get_mut("n1")
        .expect("node")
        .software_fault_infos
        .insert("legacy".to_string(), software_fault(None, 1));
    manager
        .ensure_instance(1)
        .software_fault_infos
        .insert("inst".to_string(), software_fault(Some(1), 2));

    let baseline = manager.mark_instance_recovery_ready(1);
    assert_eq!(baseline, 1);
    let metadata = manager.instances.get(&1).expect("metadata");
    assert!(metadata.recovery_ready);
    assert!(metadata
        .ignored_pre_ready_hardware_faults
        .contains(&hardware_fault_identity("n1", &fault)));
    assert!(metadata.software_fault_infos.is_empty());
    assert!(manager
        .nodes
        .get("n1")
        .expect("node")
        .software_fault_infos
        .is_empty());

    let outcome = manager.refresh_instance_fault_level(1, &mut ports);
    assert_eq!(outcome.level, FaultLevel::Healthy);
    assert_eq!(outcome.action, IsolationAction::None);
    assert!(ports.separated_calls.is_empty());
}

fn software_fault(instance_id: Option<i64>, engine_status: i64) -> FaultInfo {
    let mut fault = FaultInfo {
        fault_category: FaultCategory::Software,
        fault_level: FaultLevel::L4,
        fault_code: 0x100_0001,
        engine_id: Some(1),
        engine_status: Some(engine_status),
        instance_id,
        ..FaultInfo::default()
    };
    fault.fault_level = FaultLevel::L4;
    fault
}

#[test]
fn pre_ready_hardware_faults_join_the_baseline_instead_of_opening_a_window() {
    let mut manager = FaultManager::default();
    manager.ensure_instance(1).recovery_ready = false;
    let mut scheduler = MockScheduler::default();
    let keys: BTreeSet<String> = ["n1:1001:npu-0".to_string()].into_iter().collect();
    let outcome = manager.record_hardware_fault_event(1, &keys, 100.0, &mut scheduler);
    assert_eq!(outcome, HardwareWindowOutcome::RecordedBaseline);
    assert!(scheduler.deadlines.is_empty());
    assert!(manager
        .instances
        .get(&1)
        .expect("metadata")
        .ignored_pre_ready_hardware_faults
        .contains("n1:1001:npu-0"));
}

#[test]
fn hardware_window_opens_once_and_repeated_events_do_not_extend_it() {
    let mut manager = FaultManager::default();
    manager.ensure_instance(1);
    let mut scheduler = MockScheduler::default();
    let first: BTreeSet<String> = ["k1".to_string()].into_iter().collect();
    assert_eq!(
        manager.record_hardware_fault_event(1, &first, 10.0, &mut scheduler),
        HardwareWindowOutcome::Opened
    );
    assert_eq!(scheduler.deadlines, vec![5.0]);
    assert_eq!(
        manager
            .instances
            .get(&1)
            .expect("metadata")
            .hardware_fault_observed_at,
        Some(10.0)
    );
    let second: BTreeSet<String> = ["k1".to_string(), "k2".to_string()].into_iter().collect();
    assert_eq!(
        manager.record_hardware_fault_event(1, &second, 12.0, &mut scheduler),
        HardwareWindowOutcome::AlreadyOpen
    );
    assert_eq!(scheduler.deadlines, vec![5.0]);
    assert_eq!(
        manager
            .instances
            .get(&1)
            .expect("metadata")
            .hardware_fault_observed_at,
        Some(10.0)
    );
}

#[test]
fn pre_separate_level_downgrades_to_l2_with_active_instance_and_separates_when_vacated() {
    let mut manager = FaultManager::default();
    let mut ports = MockPorts::default();
    ports.instances.insert(
        1,
        instance(1, "decode", InsStatus::Active, "10.0.0.1", "8080"),
    );
    manager.ensure_instance(1);
    node_with_instance(&mut manager, "n1", 1, "10.0.0.1");
    let mut fault = hardware_fault(
        HardwareFaultType::CardUnhealthy,
        "npu-0",
        0x1001,
        OriginFaultLevel::PreSeparateNpu,
    );
    fault.fault_level = FaultLevel::L6;
    manager
        .nodes
        .get_mut("n1")
        .expect("node")
        .hardware_fault_infos
        .insert("1001:npu-0".to_string(), fault);

    let outcome = manager.refresh_instance_fault_level(1, &mut ports);
    assert_eq!(outcome.level, FaultLevel::L2);
    assert_eq!(outcome.action, IsolationAction::None);
    assert_eq!(
        manager.nodes["n1"].hardware_fault_infos["1001:npu-0"].fault_level,
        FaultLevel::L2
    );

    // No active instance remains on the node: the same evidence escalates to L6.
    ports.instances.get_mut(&1).expect("instance").status = InsStatus::Inactive;
    let outcome = manager.refresh_instance_fault_level(1, &mut ports);
    assert_eq!(outcome.level, FaultLevel::L6);
    assert_eq!(outcome.action, IsolationAction::Separated);
    assert_eq!(ports.separated_calls, vec![1]);
    assert_eq!(
        manager.nodes["n1"].hardware_fault_infos["1001:npu-0"].fault_level,
        FaultLevel::L6
    );
}

#[test]
fn a2_linkdown_stays_l6_for_a_pd_instance_that_owns_the_named_npu() {
    let mut manager = FaultManager {
        hardware_type: "800I-A2".to_string(),
        ..FaultManager::default()
    };
    let mut ports = MockPorts::default();
    ports.instances.insert(
        1,
        instance(1, "prefill", InsStatus::Active, "10.0.0.1", "8080"),
    );
    manager.ensure_instance(1);
    node_with_instance(&mut manager, "n1", 1, "10.0.0.1");
    let mut fault = hardware_fault(
        HardwareFaultType::CardNetworkUnhealthy,
        "npu-0",
        0x8107_8603,
        OriginFaultLevel::PreSeparateNpu,
    );
    fault.fault_level = FaultLevel::L6;
    manager
        .nodes
        .get_mut("n1")
        .expect("node")
        .hardware_fault_infos
        .insert("1001:npu-0".to_string(), fault);

    let outcome = manager.refresh_instance_fault_level(1, &mut ports);
    assert_eq!(outcome.level, FaultLevel::L6);
    assert_eq!(outcome.action, IsolationAction::Separated);
    assert_eq!(
        manager.nodes["n1"].hardware_fault_infos["1001:npu-0"].fault_level,
        FaultLevel::L6
    );
}

#[test]
fn refresh_picks_the_highest_of_hardware_and_software_evidence() {
    let mut manager = FaultManager::default();
    let mut ports = MockPorts::default();
    ports.instances.insert(
        1,
        instance(1, "decode", InsStatus::Active, "10.0.0.1", "8080"),
    );
    manager.ensure_instance(1);
    node_with_instance(&mut manager, "n1", 1, "10.0.0.1");
    let mut hardware = hardware_fault(
        HardwareFaultType::NodeUnhealthy,
        "",
        0x2001,
        OriginFaultLevel::SeparateNpu,
    );
    hardware.fault_level = FaultLevel::L3;
    manager
        .nodes
        .get_mut("n1")
        .expect("node")
        .hardware_fault_infos
        .insert("2001:node".to_string(), hardware);

    let sw = software_fault(Some(1), 1);
    manager
        .ensure_instance(1)
        .software_fault_infos
        .insert("10.0.0.1:8080:0".to_string(), sw.clone());

    let outcome = manager.refresh_instance_fault_level(1, &mut ports);
    assert_eq!(outcome.level, FaultLevel::L4);
    assert_eq!(outcome.code, sw.fault_code);
    assert_eq!(outcome.action, IsolationAction::Separated);

    // Active L2-only evidence recovers a previously separated instance.
    manager.clear_software_faults(1);
    manager
        .nodes
        .get_mut("n1")
        .expect("node")
        .hardware_fault_infos
        .get_mut("2001:node")
        .expect("fault")
        .fault_level = FaultLevel::L2;
    let outcome = manager.refresh_instance_fault_level(1, &mut ports);
    assert_eq!(outcome.level, FaultLevel::L2);
    assert_eq!(outcome.action, IsolationAction::Recovered);
    assert_eq!(ports.recovered_calls, vec![1]);
}

#[test]
fn not_ready_without_engine_dead_is_disarmed_but_pre_ready_engine_dead_is_handled() {
    let mut manager = FaultManager::default();
    let mut ports = MockPorts::default();
    ports.instances.insert(
        1,
        instance(1, "decode", InsStatus::Active, "10.0.0.1", "8080"),
    );
    manager.ensure_instance(1).recovery_ready = false;
    node_with_instance(&mut manager, "n1", 1, "10.0.0.1");
    manager
        .nodes
        .get_mut("n1")
        .expect("node")
        .hardware_fault_infos
        .insert(
            "2001:node".to_string(),
            hardware_fault(
                HardwareFaultType::NodeUnhealthy,
                "",
                0x2001,
                OriginFaultLevel::SeparateNpu,
            ),
        );

    let outcome = manager.refresh_instance_fault_level(1, &mut ports);
    assert!(outcome.disarmed);
    assert_eq!(outcome.level, FaultLevel::Healthy);

    // A pre-ready ENGINE_DEAD software fault is the one pre-ready exception.
    manager
        .ensure_instance(1)
        .software_fault_infos
        .insert("pending".to_string(), software_fault(Some(1), 1));
    let outcome = manager.refresh_instance_fault_level(1, &mut ports);
    assert!(!outcome.disarmed);
    assert_eq!(outcome.level, FaultLevel::L4);
    assert_eq!(outcome.action, IsolationAction::Separated);
}

#[test]
fn software_report_validates_reporter_and_tracks_first_observations() {
    let mut manager = FaultManager::default();
    let mut ports = MockPorts::default();
    ports.instances.insert(
        1,
        instance(1, "decode", InsStatus::Active, "10.0.0.1", "8080"),
    );
    manager.ensure_instance(1);
    node_with_instance(&mut manager, "n1", 1, "10.0.0.1");
    let mut scheduler = MockScheduler::default();

    let rejected = manager.report_software_fault(
        &SoftwareFaultReportRequest {
            fault: &software_fault(Some(1), 1),
            pod_ip: "10.0.0.9",
            instance_id: Some(1),
            node_manager_port: "8080",
        },
        &mut ports,
        100.0,
        &mut scheduler,
    );
    assert_eq!(
        rejected,
        SoftwareFaultReport {
            accepted: false,
            reason: "reporter pod_ip/node_manager_port not registered on instance".to_string(),
        }
    );

    let mut non_software = software_fault(Some(1), 1);
    non_software.fault_category = FaultCategory::Hardware;
    let rejected = manager.report_software_fault(
        &SoftwareFaultReportRequest {
            fault: &non_software,
            pod_ip: "10.0.0.1",
            instance_id: Some(1),
            node_manager_port: "8080",
        },
        &mut ports,
        100.0,
        &mut scheduler,
    );
    assert!(!rejected.accepted);
    assert_eq!(rejected.reason, "fault_category is not SOFTWARE");

    let accepted = manager.report_software_fault(
        &SoftwareFaultReportRequest {
            fault: &software_fault(Some(1), 1),
            pod_ip: "10.0.0.1",
            instance_id: Some(1),
            node_manager_port: "8080",
        },
        &mut ports,
        100.0,
        &mut scheduler,
    );
    assert!(accepted.accepted, "{}", accepted.reason);
    let metadata = manager.instances.get(&1).expect("metadata");
    assert_eq!(metadata.fault_collection_started_at, Some(100.0));
    assert_eq!(metadata.software_dead_observed_at.get(&1), Some(&100.0));
    assert!(metadata.software_unhealthy_observed_at.is_empty());
    assert_eq!(scheduler.deadlines, vec![60.0]);
    assert_eq!(metadata.fault_level, FaultLevel::L4);

    // A newer UNHEALTHY observation supersedes DEAD for the same engine.
    manager.report_software_fault(
        &SoftwareFaultReportRequest {
            fault: &software_fault(Some(1), 2),
            pod_ip: "10.0.0.1",
            instance_id: Some(1),
            node_manager_port: "8080",
        },
        &mut ports,
        101.0,
        &mut scheduler,
    );
    let metadata = manager.instances.get(&1).expect("metadata");
    assert!(metadata.software_dead_observed_at.is_empty());
    assert_eq!(
        metadata.software_unhealthy_observed_at.get(&1),
        Some(&101.0)
    );
    assert_eq!(scheduler.deadlines, vec![60.0]);
}

#[test]
fn pending_scale_p2d_nodes_are_acknowledged_without_clearing_evidence() {
    let mut manager = FaultManager::default();
    manager.ensure_instance(1);
    node_with_instance(&mut manager, "n1", 1, "10.0.0.1");
    manager
        .nodes
        .get_mut("n1")
        .expect("node")
        .hardware_fault_infos
        .insert(
            "1001:npu-0".to_string(),
            FaultInfo::hardware(
                HardwareFaultType::CardUnhealthy,
                "npu-0",
                0x1001,
                OriginFaultLevel::SeparateNpu,
            ),
        );
    let generation = manager.nodes["n1"].scale_p2d_fault_generation.clone();
    let pending = manager
        .get_pending_scale_p2d_nodes(1, None)
        .expect("actionable snapshot");
    assert_eq!(pending.get("n1"), Some(&generation));

    manager.mark_scale_p2d_nodes_handled("job-1", &pending);
    let pending = manager
        .get_pending_scale_p2d_nodes(1, Some("job-1"))
        .expect("actionable snapshot");
    assert!(pending.is_empty());
    assert_eq!(manager.nodes["n1"].hardware_fault_infos.len(), 1);
}

#[test]
fn get_node_fault_levels_aggregates_hardware_and_software() {
    let mut manager = FaultManager::default();
    manager.ensure_instance(1);
    node_with_instance(&mut manager, "n1", 1, "10.0.0.1");
    let mut hardware = hardware_fault(
        HardwareFaultType::CardUnhealthy,
        "npu-0",
        0x1001,
        OriginFaultLevel::SeparateNpu,
    );
    hardware.fault_level = FaultLevel::L3;
    manager
        .nodes
        .get_mut("n1")
        .expect("node")
        .hardware_fault_infos
        .insert("hw".to_string(), hardware);
    manager
        .nodes
        .get_mut("n1")
        .expect("node")
        .software_fault_infos
        .insert("sw".to_string(), software_fault(None, 1));

    let levels = manager.get_node_fault_levels(1);
    assert_eq!(levels.get("n1"), Some(&FaultLevel::L4));
    assert!(manager.get_node_fault_levels(99).is_empty());
}
