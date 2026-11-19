// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p18: role topology — process counts, port ownership, metaserver ports, SHM
//! name derivation and the frozen role spawn argv.

use std::path::Path;

use motor_config::coordinator::CoordinatorConfig;
use motor_config::ROLE_SHM_NAME;
use motor_coordinator_api::process::topology::{
    scheduler_shm_names, spawn_argv, Topology, TopologyError, KV_USAGE_SHM_PREFIX,
    SCHED_METRICS_SHM_PREFIX, WORKLOAD_SHM_PREFIX,
};
use motor_coordinator_api::process::Role;

fn config() -> CoordinatorConfig {
    let mut config = CoordinatorConfig::new_default();
    config.api_config.coordinator_api_host = "127.0.0.1".to_string();
    config.api_config.coordinator_api_infer_port = 12025;
    config.api_config.coordinator_api_mgmt_port = 12026;
    config.api_config.coordinator_obs_port = 12027;
    config.inference_workers_config.num_workers = 4;
    config.inference_workers_config.worker_metaserver_base_port = 13000;
    config
}

#[test]
fn role_counts_and_ports_match_the_python_daemon() {
    let topology = Topology::from_config(&config()).expect("topology");
    assert_eq!(topology.role_count(Role::Mgmt), 1);
    assert_eq!(topology.role_count(Role::Obs), 1);
    assert_eq!(topology.role_count(Role::Infer), 4);
    assert_eq!(topology.process_count(), 6);
    assert_eq!(topology.role_port(Role::Mgmt), 12026);
    assert_eq!(topology.role_port(Role::Obs), 12027);
    assert_eq!(topology.role_port(Role::Infer), 12025);
    assert_eq!(topology.port_owner(12026), Some(Role::Mgmt));
    assert_eq!(topology.port_owner(12027), Some(Role::Obs));
    assert_eq!(topology.port_owner(12025), Some(Role::Infer));
    assert_eq!(topology.port_owner(12028), None);
}

#[test]
fn start_and_stop_orders_are_exact_reverses() {
    assert_eq!(Role::ALL, [Role::Mgmt, Role::Obs, Role::Infer]);
    assert_eq!(Role::STOP_ORDER, [Role::Infer, Role::Obs, Role::Mgmt]);
    assert_eq!(Role::Mgmt.process_key(), "MgmtProcess");
    assert_eq!(Role::Obs.process_key(), "ObsProcess");
    assert_eq!(Role::Infer.process_key(), "InferenceWorkers");
    assert_eq!(Role::Mgmt.as_arg(), "mgmt");
    assert_eq!(Role::Obs.as_arg(), "obs");
    assert_eq!(Role::Infer.as_arg(), "infer");
}

#[test]
fn metaserver_ports_are_base_plus_worker_index() {
    let topology = Topology::from_config(&config()).expect("topology");
    assert_eq!(topology.metaserver_port(0), Some(13000));
    assert_eq!(topology.metaserver_port(3), Some(13003));
    assert_eq!(topology.metaserver_port(4), None);

    let mut disabled = config();
    disabled
        .inference_workers_config
        .worker_metaserver_base_port = 0;
    let topology = Topology::from_config(&disabled).expect("topology");
    assert_eq!(topology.metaserver_port(0), None);
    assert_eq!(topology.workers.len(), 4);
}

#[test]
fn scheduler_shm_names_embed_the_scheduler_pid() {
    let names = scheduler_shm_names(987654);
    assert_eq!(names.workload, format!("{WORKLOAD_SHM_PREFIX}987654"));
    assert_eq!(names.kv_usage, format!("{KV_USAGE_SHM_PREFIX}987654"));
    assert_eq!(
        names.sched_metrics,
        format!("{SCHED_METRICS_SHM_PREFIX}987654")
    );
    assert_ne!(names.workload, names.kv_usage);
    assert_ne!(names.kv_usage, names.sched_metrics);
    // The daemon-owned role region keeps its fixed name (no PID suffix).
    assert_eq!(ROLE_SHM_NAME, "coordinator_standby_role");
}

#[test]
fn role_argv_is_the_frozen_argv_with_the_config_snapshot() {
    let binary = Path::new("/srv/venv/bin/motor-coordinator");
    let snapshot = Path::new("/dev/shm/coordinator-config-42.json");
    for role in Role::ALL {
        let argv = spawn_argv(binary, role, 42, snapshot);
        assert_eq!(argv.len(), 7);
        assert_eq!(argv[1], "--role");
        assert_eq!(argv[2], role.as_arg());
        assert_eq!(argv[3], "--daemon-pid");
        assert_eq!(argv[4], "42");
        assert_eq!(argv[5], "--config");
        assert_eq!(argv[6], snapshot.display().to_string());
    }
}

#[test]
fn invalid_configs_are_rejected() {
    let mut no_workers = config();
    no_workers.inference_workers_config.num_workers = 0;
    assert_eq!(
        Topology::from_config(&no_workers),
        Err(TopologyError::NoWorkers)
    );

    let mut bad_port = config();
    bad_port.api_config.coordinator_api_infer_port = 0;
    assert_eq!(
        Topology::from_config(&bad_port),
        Err(TopologyError::PortOutOfRange {
            field: "coordinator_api_infer_port",
            value: 0,
        })
    );

    let mut bad_range = config();
    bad_range
        .inference_workers_config
        .worker_metaserver_base_port = 65_534;
    assert_eq!(
        Topology::from_config(&bad_range),
        Err(TopologyError::MetaserverRange {
            base: 65_534,
            workers: 4,
            last: 65_537,
        })
    );
}
