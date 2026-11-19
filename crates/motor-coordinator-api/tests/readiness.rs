// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p17: readiness / liveness decisions and the role-SHM reader.
//!
//! Covers the p17 success criteria:
//! * P-only readiness, D-only readiness behind the hybrid-fallback policy,
//! * master/standby (including the isolated byte), heartbeat staleness and the
//!   orphaned Mgmt process,
//! * role-SHM decoding through a real file (no daemon required).

mod support;

use std::collections::BTreeMap;

use motor_config::role_shm::encode_role_shm;
use motor_config::{ROLE_SHM_ISOLATED, ROLE_SHM_MASTER, ROLE_SHM_STANDBY};
use motor_coordinator_api::role_shm::RoleShmReader;
use motor_coordinator_api::services::{
    AlarmClearSink, ApiKeyGate, ManagementService, ManagementState, RefreshError, RefreshSink,
    RefreshSummary,
};
use motor_coordinator_domain::probe::{DaemonLivenessProvider, RoleHeartbeatResult};
use motor_coordinator_domain::scheduling::InstanceReadiness;
use motor_types::{Endpoint, FtCapabilitySnapshot, InsStatus, Instance, NodeManagerInfo, Workload};
use serde_json::Value;

struct FixedDaemon(RoleHeartbeatResult);
impl DaemonLivenessProvider for FixedDaemon {
    fn read_role_and_heartbeat(&self) -> RoleHeartbeatResult {
        self.0
    }
}

#[derive(Clone)]
struct TestState {
    readiness: InstanceReadiness,
    decode: Vec<Instance>,
}

impl ManagementState for TestState {
    fn readiness(&self) -> InstanceReadiness {
        self.readiness
    }

    fn available_decode(&self) -> Vec<Instance> {
        self.decode.clone()
    }

    fn instances_json(&self) -> Value {
        serde_json::json!({"count": self.decode.len(), "instances": []})
    }
}

struct NoRefresh;
impl RefreshSink for NoRefresh {
    fn apply_refresh(&self, _body: &Value) -> Result<RefreshSummary, RefreshError> {
        Err(RefreshError::Unavailable("offline".to_string()))
    }
}

struct NoAlarm;
impl AlarmClearSink for NoAlarm {
    fn clear_precision_alarm(
        &self,
        _p_instance_id: Option<i64>,
        _d_instance_id: i64,
    ) -> Result<bool, String> {
        Err("offline".to_string())
    }
}

fn instance(id: i64, role: &str, engine_type: Option<&str>) -> Instance {
    Instance {
        job_name: format!("job-{id}"),
        model_name: "m".to_string(),
        engine_type: engine_type.map(str::to_string),
        // `decode_colocation` is what the domain helper requires on top of
        // the vLLM engine type.
        dispatch_capabilities: vec!["decode_colocation".to_string()],
        ft_capability: FtCapabilitySnapshot::default(),
        id,
        role: role.to_string(),
        status: InsStatus::Active,
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: Vec::<NodeManagerInfo>::new(),
        endpoints: BTreeMap::<String, BTreeMap<i64, Endpoint>>::new(),
        gathered_workload: Workload::default(),
    }
}

fn service(
    daemon: RoleHeartbeatResult,
    readiness: InstanceReadiness,
    decode: Vec<Instance>,
) -> ManagementService<TestState, NoRefresh, NoAlarm> {
    ManagementService::new(
        Box::new(FixedDaemon(daemon)),
        TestState { readiness, decode },
        NoRefresh,
        NoAlarm,
        ApiKeyGate::disabled(),
    )
}

fn body(response: &motor_coordinator_api::http::Response) -> Value {
    support::body_json(response)
}

#[test]
fn p_only_topology_is_ready_in_standalone_mode() {
    let readiness = service(
        RoleHeartbeatResult::default(),
        InstanceReadiness::RequiredMet,
        Vec::new(),
    )
    .readiness();
    assert_eq!(readiness.status, 200);
    let json = body(&readiness);
    assert_eq!(json["ready"], true);
    assert_eq!(json["message"], "Coordinator is ok");
}

#[test]
fn no_instances_is_not_ready() {
    let readiness = service(
        RoleHeartbeatResult::default(),
        InstanceReadiness::None,
        Vec::new(),
    )
    .readiness();
    assert_eq!(readiness.status, 200);
    assert_eq!(body(&readiness)["ready"], false);
}

#[test]
fn decode_only_requires_the_hybrid_fallback_policy() {
    let decode = vec![instance(1, "decode", Some("vllm"))];
    let strict = service(
        RoleHeartbeatResult::default(),
        InstanceReadiness::OnlyDecode,
        decode.clone(),
    );
    assert_eq!(body(&strict.readiness())["ready"], false);

    let fallback = service(
        RoleHeartbeatResult::default(),
        InstanceReadiness::OnlyDecode,
        decode,
    )
    .with_allow_decode_only(true);
    assert_eq!(body(&fallback.readiness())["ready"], true);
}

#[test]
fn master_standby_gates_readiness_and_liveness() {
    let master = service(
        RoleHeartbeatResult {
            is_master: true,
            ..RoleHeartbeatResult::default()
        },
        InstanceReadiness::RequiredMet,
        Vec::new(),
    )
    .with_master_standby(true);
    let readiness = master.readiness();
    assert_eq!(readiness.status, 200);
    assert_eq!(body(&readiness)["message"], "Coordinator is master");
    assert_eq!(body(&readiness)["ready"], true);

    let standby = service(
        RoleHeartbeatResult::default(),
        InstanceReadiness::RequiredMet,
        Vec::new(),
    )
    .with_master_standby(true);
    let readiness = standby.readiness();
    assert_eq!(readiness.status, 503);
    assert_eq!(body(&readiness)["detail"], "Coordinator is not master");

    let isolated = service(
        RoleHeartbeatResult {
            isolated: true,
            ..RoleHeartbeatResult::default()
        },
        InstanceReadiness::RequiredMet,
        Vec::new(),
    )
    .with_master_standby(true);
    assert_eq!(isolated.readiness().status, 503);
}

#[test]
fn heartbeat_and_orphan_fail_both_probes() {
    let stale = RoleHeartbeatResult {
        heartbeat_stale: true,
        ..RoleHeartbeatResult::default()
    };
    let stale_service = service(stale, InstanceReadiness::RequiredMet, Vec::new());
    let readiness = stale_service.readiness();
    assert_eq!(readiness.status, 503);
    assert_eq!(
        body(&readiness)["detail"],
        "Coordinator daemon heartbeat stale; not ready"
    );
    let liveness = stale_service.liveness();
    assert_eq!(liveness.status, 503);
    assert_eq!(
        body(&liveness)["detail"],
        "Coordinator daemon heartbeat stale; liveness failed for pod restart"
    );

    let orphaned_result = RoleHeartbeatResult {
        orphaned: true,
        ..RoleHeartbeatResult::default()
    };
    let orphan_service = service(orphaned_result, InstanceReadiness::RequiredMet, Vec::new());
    let readiness = orphan_service.readiness();
    assert_eq!(readiness.status, 503);
    assert_eq!(
        body(&readiness)["detail"],
        "Coordinator daemon has exited; not ready"
    );
    assert_eq!(orphan_service.liveness().status, 503);
}

#[test]
fn role_shm_reader_drives_readiness() {
    let dir = std::env::temp_dir().join(format!("motor-p17-readiness-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let region = dir.join("coordinator_standby_role");
    let now = 10_000_000_000_u64;
    std::fs::write(&region, encode_role_shm(ROLE_SHM_MASTER, now)).expect("write region");
    let reader = RoleShmReader::new(None)
        .with_root(&dir)
        .with_clock(Box::new(move || now));
    let result = reader.read_role_and_heartbeat();
    assert!(result.is_master && !result.heartbeat_stale && !result.isolated);

    let service = ManagementService::new(
        Box::new(
            RoleShmReader::new(None)
                .with_root(&dir)
                .with_clock(Box::new(move || now)),
        ),
        TestState {
            readiness: InstanceReadiness::RequiredMet,
            decode: Vec::new(),
        },
        NoRefresh,
        NoAlarm,
        ApiKeyGate::disabled(),
    )
    .with_master_standby(true);
    assert_eq!(service.readiness().status, 200);

    std::fs::write(
        &region,
        encode_role_shm(ROLE_SHM_STANDBY, now - 6_000_000_000),
    )
    .expect("write stale region");
    let service = ManagementService::new(
        Box::new(
            RoleShmReader::new(None)
                .with_root(&dir)
                .with_clock(Box::new(move || now)),
        ),
        TestState {
            readiness: InstanceReadiness::RequiredMet,
            decode: Vec::new(),
        },
        NoRefresh,
        NoAlarm,
        ApiKeyGate::disabled(),
    )
    .with_master_standby(true);
    assert_eq!(service.readiness().status, 503);

    std::fs::write(&region, encode_role_shm(ROLE_SHM_ISOLATED, now)).expect("write isolated");
    let result = RoleShmReader::new(None)
        .with_root(&dir)
        .with_clock(Box::new(move || now))
        .read_role_and_heartbeat();
    assert!(result.isolated);

    let _ = std::fs::remove_dir_all(dir);
}
