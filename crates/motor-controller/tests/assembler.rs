// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p8 batch 2: InstanceAssembler decision logic (register / reregister /
//! replacement joins / endpoint building).

use std::collections::BTreeMap;

use motor_controller::assembler::{
    build_endpoints, build_replacement_endpoints, missing_dp_ranks, pick_replacement_rank_slot,
    AssemblerConfig, InstanceAssembler, MemoryAssemblerStore, RegisterOutcome, RegisterStatus,
    StartCommandSink,
};
use motor_controller::instance_manager::{InstanceManager, InstanceManagerConfig};
use motor_controller::SystemClock;
use motor_types::{
    DeviceInfo, Endpoint, FtCapabilitySnapshot, Instance, NodeManagerInfo, ParallelConfig,
    RegisterMsg, ReregisterMsg,
};

fn manager() -> InstanceManager {
    InstanceManager::new(InstanceManagerConfig {
        check_interval_seconds: 1,
        enable_dp_scale_down: false,
    })
}

fn assembler(enable_dp_scale_up: bool) -> InstanceAssembler {
    let mut assembler = InstanceAssembler::new(
        AssemblerConfig {
            enable_dp_scale_up,
            persist_after_replace: false,
        },
        SystemClock,
        MemoryAssemblerStore::default(),
    );
    assembler.set_persistence_enabled(false);
    assembler
}

fn parallel(dp: i64, local_world: i64) -> ParallelConfig {
    ParallelConfig::new(dp, 1, 1, None, 1, None, Some(local_world), 29500, false)
}

fn register_msg(job: &str, pod: &str, dp: i64) -> RegisterMsg {
    RegisterMsg {
        job_name: job.to_string(),
        model_name: "model".to_string(),
        engine_type: Some("vllm".to_string()),
        dispatch_capabilities: Vec::new(),
        ft_capability: FtCapabilitySnapshot::default(),
        role: "union".to_string(),
        pod_ip: pod.to_string(),
        business_port: vec!["8000".to_string()],
        bootstrap_port: Some(8998),
        nm_port: "1025".to_string(),
        parallel_config: parallel(dp, 1),
        enable_multi_endpoints: false,
        device_num: dp,
        ranktable: None,
        nnodes: 1,
        is_master: false,
    }
}

fn reregister_msg(job: &str, pod: &str, instance_id: i64, dp: i64) -> ReregisterMsg {
    let endpoints = vec![Endpoint {
        id: 0,
        ip: pod.to_string(),
        business_port: "8000".to_string(),
        bootstrap_port: Some(8998),
        kv_events_port: None,
        kv_replay_port: None,
        status: motor_types::EndpointStatus::Initial,
        device_infos: vec![DeviceInfo {
            device_ip: None,
            device_id: "0".to_string(),
            rank_id: "0".to_string(),
            super_device_id: None,
        }],
        hb_timestamp: 0.0,
        workload: motor_types::Workload::default(),
        headless: false,
        engine_rank: None,
    }];
    ReregisterMsg {
        job_name: job.to_string(),
        model_name: "model".to_string(),
        engine_type: Some("vllm".to_string()),
        dispatch_capabilities: Vec::new(),
        ft_capability: FtCapabilitySnapshot::default(),
        instance_id,
        role: "union".to_string(),
        pod_ip: pod.to_string(),
        nm_port: "1025".to_string(),
        parallel_config: parallel(dp, 1),
        enable_multi_endpoints: false,
        device_num: dp,
        endpoints,
        nnodes: 1,
        node_rank: 0,
    }
}

#[derive(Debug, Default)]
struct RecordingSink {
    calls: Vec<(String, i64)>,
    accept: bool,
}

impl StartCommandSink for RecordingSink {
    fn send_start_command(
        &mut self,
        _instance: &Instance,
        pod_ip: &str,
        endpoints: &BTreeMap<i64, Endpoint>,
        _master_dp_ip: &str,
    ) -> bool {
        for id in endpoints.keys() {
            self.calls.push((pod_ip.to_string(), *id));
        }
        self.accept
    }
}

#[test]
fn register_creates_the_instance_and_builds_endpoints() {
    let manager = manager();
    let mut assembler = assembler(false);
    let mut sink = RecordingSink::default();
    let msg = register_msg("job-a", "10.0.0.1", 2);
    assert_eq!(
        assembler.register(&msg, &manager, &mut sink),
        RegisterOutcome::Accepted
    );
    let metadata = assembler.instances.get("job-a").expect("metadata");
    assert_eq!(metadata.instance.id, 1);
    assert_eq!(metadata.instance.model_name, "model");
    assert_eq!(metadata.instance.endpoints_num(), 1);
    assert!(metadata.register_timestamp > 0.0);
    assert_eq!(assembler.ins_id_cnt, 2);

    // A second pod of the same job continues the endpoint id sequence.
    let second = register_msg("job-a", "10.0.0.2", 2);
    assert_eq!(
        assembler.register(&second, &manager, &mut sink),
        RegisterOutcome::Accepted
    );
    let metadata = assembler.instances.get("job-a").expect("metadata");
    assert_eq!(metadata.instance.endpoints_num(), 2);
    assert_eq!(
        metadata.instance.endpoints["10.0.0.2"][&1].id, 1,
        "id_offset is the existing endpoint count"
    );
}

#[test]
fn duplicate_pod_registration_is_accepted_without_changes() {
    let manager = manager();
    let mut assembler = assembler(false);
    let mut sink = RecordingSink::default();
    let msg = register_msg("job-a", "10.0.0.1", 1);
    assert_eq!(
        assembler.register(&msg, &manager, &mut sink),
        RegisterOutcome::Accepted
    );
    assert_eq!(
        assembler.register(&msg, &manager, &mut sink),
        RegisterOutcome::DuplicateAccepted
    );
    assert_eq!(
        assembler.instances["job-a"].instance.endpoints_num(),
        1,
        "duplicate registration must not add endpoints"
    );
}

#[test]
fn inconsistent_ft_capability_is_rejected() {
    let manager = manager();
    let mut assembler = assembler(false);
    let mut sink = RecordingSink::default();
    let msg = register_msg("job-a", "10.0.0.1", 1);
    assert_eq!(
        assembler.register(&msg, &manager, &mut sink),
        RegisterOutcome::Accepted
    );
    let mut conflicting = register_msg("job-a", "10.0.0.2", 1);
    conflicting.ft_capability.scale_down_supported = true;
    assert_eq!(
        assembler.register(&conflicting, &manager, &mut sink),
        RegisterOutcome::Rejected
    );
    assert_eq!(
        assembler.instances["job-a"].instance.endpoints_num(),
        1,
        "the rejected pod must not add endpoints"
    );
}

#[test]
fn snapshot_master_conflict_keeps_the_live_master() {
    let manager = manager();
    let mut assembler = assembler(false);
    let mut sink = RecordingSink::default();
    let mut first = register_msg("job-a", "10.0.0.1", 1);
    first.is_master = true;
    assert_eq!(
        assembler.register(&first, &manager, &mut sink),
        RegisterOutcome::Accepted
    );
    let mut second = register_msg("job-a", "10.0.0.2", 1);
    second.is_master = true;
    assert_eq!(
        assembler.register(&second, &manager, &mut sink),
        RegisterOutcome::Accepted
    );
    assert_eq!(
        assembler.instances["job-a"]
            .snapshot_dp_master_ip
            .as_deref(),
        Some("10.0.0.1"),
        "a conflicting is_master must not replace a live master"
    );
}

#[test]
fn existing_reregister_state_rejects_plain_register() {
    let manager = manager();
    let mut assembler = assembler(false);
    let mut sink = RecordingSink::default();
    let msg = reregister_msg("job-a", "10.0.0.1", 5, 2);
    assert_eq!(
        assembler.reregister(&msg, &manager, &mut sink),
        RegisterOutcome::Accepted
    );
    assert_eq!(
        assembler.ins_id_cnt, 6,
        "re-registration recovers the id counter"
    );
    assert_eq!(
        assembler.register(&register_msg("job-a", "10.0.0.3", 2), &manager, &mut sink),
        RegisterOutcome::Rejected
    );
}

#[test]
fn pcp_slave_reregistration_is_headless() {
    let manager = manager();
    let mut assembler = assembler(false);
    let mut sink = RecordingSink::default();
    let mut msg = reregister_msg("job-a", "10.0.0.2", 3, 2);
    msg.nnodes = 2;
    msg.node_rank = 1;
    assert_eq!(
        assembler.reregister(&msg, &manager, &mut sink),
        RegisterOutcome::Accepted
    );
    let endpoints = &assembler.instances["job-a"].instance.endpoints["10.0.0.2"];
    assert!(endpoints.values().all(|endpoint| endpoint.headless));
}

#[test]
fn replacement_pod_fills_the_missing_dp_rank() {
    let manager = manager();
    let mut instance = Instance {
        job_name: "job-a".to_string(),
        model_name: "model".to_string(),
        engine_type: Some("vllm".to_string()),
        dispatch_capabilities: Vec::new(),
        ft_capability: FtCapabilitySnapshot::default(),
        id: 1,
        role: "union".to_string(),
        status: motor_types::InsStatus::Active,
        parallel_config: Some(parallel(2, 1)),
        enable_multi_endpoints: true,
        node_managers: vec![NodeManagerInfo {
            pod_ip: "10.0.0.1".to_string(),
            port: "1025".to_string(),
            device_num: 1,
        }],
        endpoints: BTreeMap::new(),
        gathered_workload: motor_types::Workload::default(),
    };
    instance.add_endpoints(
        "10.0.0.1",
        BTreeMap::from([(
            0,
            Endpoint {
                id: 0,
                ip: "10.0.0.1".to_string(),
                business_port: "8000".to_string(),
                bootstrap_port: None,
                kv_events_port: None,
                kv_replay_port: None,
                status: motor_types::EndpointStatus::Normal,
                device_infos: Vec::new(),
                hb_timestamp: 0.0,
                workload: motor_types::Workload::default(),
                headless: false,
                engine_rank: None,
            },
        )]),
    );
    assert!(manager.add_instance(instance));

    let mut assembler = assembler(true);
    let mut sink = RecordingSink {
        accept: true,
        calls: Vec::new(),
    };
    let mut msg = register_msg("job-a", "10.0.0.2", 1);
    msg.business_port = vec!["8000".to_string()];
    assert_eq!(
        assembler.register(&msg, &manager, &mut sink),
        RegisterOutcome::Accepted
    );
    let updated = manager.get_instance(1).expect("instance");
    assert_eq!(updated.endpoints_num(), 2);
    assert!(updated.endpoints["10.0.0.2"].contains_key(&1));
    assert_eq!(sink.calls, vec![("10.0.0.2".to_string(), 1)]);
}

#[test]
fn replacement_join_is_rejected_when_scale_up_is_disabled() {
    let manager = manager();
    let mut instance = Instance {
        job_name: "job-a".to_string(),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: FtCapabilitySnapshot::default(),
        id: 1,
        role: "union".to_string(),
        status: motor_types::InsStatus::Active,
        parallel_config: Some(parallel(2, 1)),
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints: BTreeMap::new(),
        gathered_workload: motor_types::Workload::default(),
    };
    instance.add_node_mgr("10.0.0.1", "1025", 1);
    assert!(manager.add_instance(instance));
    let mut assembler = assembler(false);
    let mut sink = RecordingSink::default();
    assert_eq!(
        assembler.register(&register_msg("job-a", "10.0.0.2", 1), &manager, &mut sink),
        RegisterOutcome::Rejected
    );
}

#[test]
fn replacement_rank_slot_respects_devices_and_ports() {
    let missing = vec![1, 3, 5];
    assert_eq!(
        pick_replacement_rank_slot(&missing, 3, 1, &["8000".to_string()]),
        vec![1]
    );
    // device_num=2 with 2 devices per rank can host exactly one rank.
    assert_eq!(
        pick_replacement_rank_slot(&missing, 2, 2, &["8000".to_string(), "8001".to_string()]),
        vec![1]
    );
    // Two devices per rank and four devices host two ranks.
    assert_eq!(
        pick_replacement_rank_slot(&missing, 4, 2, &["8000".to_string(), "8001".to_string()]),
        vec![1, 3]
    );
    assert_eq!(
        pick_replacement_rank_slot(&missing, 0, 1, &[]),
        Vec::<i64>::new()
    );
    assert_eq!(
        pick_replacement_rank_slot(&Vec::new(), 8, 1, &[]),
        Vec::<i64>::new()
    );
}

#[test]
fn replacement_endpoints_can_reuse_carried_endpoints() {
    let carried = vec![Endpoint {
        id: 9,
        ip: "old".to_string(),
        business_port: "9000".to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status: motor_types::EndpointStatus::Initial,
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: motor_types::Workload::default(),
        headless: false,
        engine_rank: None,
    }];
    let endpoints =
        build_replacement_endpoints("10.0.0.9", &[1], 1, &[], Some(&carried)).expect("endpoints");
    assert_eq!(endpoints[&1].ip, "10.0.0.9");
    assert_eq!(endpoints[&1].id, 1);
    assert!(build_replacement_endpoints("10.0.0.9", &[1, 2], 1, &[], Some(&carried)).is_none());
}

#[test]
fn missing_dp_ranks_excludes_endpoints_of_registered_pods() {
    let mut instance = Instance {
        job_name: "job".to_string(),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: FtCapabilitySnapshot::default(),
        id: 1,
        role: "union".to_string(),
        status: motor_types::InsStatus::Active,
        parallel_config: Some(parallel(3, 1)),
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints: BTreeMap::new(),
        gathered_workload: motor_types::Workload::default(),
    };
    instance.add_node_mgr("10.0.0.1", "1025", 1);
    instance.add_endpoints(
        "10.0.0.1",
        BTreeMap::from([(
            0,
            Endpoint {
                id: 0,
                ip: "10.0.0.1".to_string(),
                business_port: "8000".to_string(),
                bootstrap_port: None,
                kv_events_port: None,
                kv_replay_port: None,
                status: motor_types::EndpointStatus::Normal,
                device_infos: Vec::new(),
                hb_timestamp: 0.0,
                workload: motor_types::Workload::default(),
                headless: false,
                engine_rank: None,
            },
        )]),
    );
    // Endpoints of unregistered pods do not count as present.
    instance.add_endpoints(
        "10.0.0.2",
        BTreeMap::from([(
            1,
            Endpoint {
                id: 1,
                ip: "10.0.0.2".to_string(),
                business_port: "8000".to_string(),
                bootstrap_port: None,
                kv_events_port: None,
                kv_replay_port: None,
                status: motor_types::EndpointStatus::Normal,
                device_infos: Vec::new(),
                hb_timestamp: 0.0,
                workload: motor_types::Workload::default(),
                headless: false,
                engine_rank: None,
            },
        )]),
    );
    assert_eq!(missing_dp_ranks(&instance), vec![1, 2]);
}

#[test]
fn multi_endpoint_building_splits_devices_per_endpoint() {
    let mut assembler = InstanceAssembler::new(
        AssemblerConfig::default(),
        SystemClock,
        MemoryAssemblerStore::default(),
    );
    assembler.set_persistence_enabled(false);
    let mut msg = register_msg("job-a", "10.0.0.1", 4);
    msg.enable_multi_endpoints = true;
    msg.business_port = vec!["8000".to_string(), "8001".to_string()];
    msg.parallel_config = parallel(2, 2);
    msg.device_num = 4;
    let mut metadata = motor_controller::assembler::AssembleMetadata {
        instance: Instance {
            job_name: "job-a".to_string(),
            model_name: "model".to_string(),
            engine_type: None,
            dispatch_capabilities: Vec::new(),
            ft_capability: FtCapabilitySnapshot::default(),
            id: 1,
            role: "union".to_string(),
            status: motor_types::InsStatus::Initial,
            parallel_config: Some(parallel(2, 2)),
            enable_multi_endpoints: true,
            node_managers: Vec::new(),
            endpoints: BTreeMap::new(),
            gathered_workload: motor_types::Workload::default(),
        },
        register_status: RegisterStatus::NotRegistered,
        start_command_send_times: 0,
        register_timestamp: 0.0,
        is_reregister: false,
        ranktable: None,
        nnodes: 1,
        snapshot_dp_master_ip: None,
    };
    let endpoints = build_endpoints(0, &msg, &mut metadata);
    assert_eq!(endpoints.len(), 2);
    assert_eq!(endpoints[&0].device_infos.len(), 2);
    assert_eq!(endpoints[&1].device_infos.len(), 2);
    assert_eq!(endpoints[&1].device_infos[0].rank_id, "2");
}
