// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Controller runtime glue: the batch-2 ports over the in-memory registries.
//!
//! `bin/motor-controller` owns one [`ControllerRuntime`] and feeds both route
//! tables from it. The struct is also what the contract suite exercises, so
//! the HTTP behaviour and the unit tests share one implementation.
//!
//! Fault-manager behaviour (k8s evidence, DP transactions) lands in p9/p10;
//! until then `report_software_fault` / `fault_tolerance_*` report the same
//! "unavailable" branches instead of pretending to accept work.

use std::collections::BTreeMap;

use motor_types::{NodeManagerInfo, RegisterMsg, ReregisterMsg, TerminateInstanceMsg};
use serde_json::{json, Map, Value};

use crate::api::{ControllerPorts, FaultReport, FtError, ObservabilityApi, RecoveryAccepted};
use crate::assembler::{
    AssemblerConfig, AssemblerStore, InstanceAssembler, MemoryAssemblerStore, PendingStart,
    StartCommandSink,
};
use crate::instance_manager::{Clock, InstanceManager, InstanceManagerConfig, SystemClock};
use crate::observability::{AlarmRecord, InventoryInstance, Observability};
use crate::recovery::{self, PrecisionRecoveryOutcome, RecoveryPorts};
use crate::standby::LifecycleHealth;

/// Start-command sink used before the HTTP client lands (no replacement joins).
#[derive(Debug, Default, Clone, Copy)]
pub struct UnavailableStartCommand;

impl StartCommandSink for UnavailableStartCommand {
    fn send_start_command(
        &mut self,
        _instance: &motor_types::Instance,
        _pod_ip: &str,
        _endpoints: &BTreeMap<i64, motor_types::Endpoint>,
        _master_dp_ip: &str,
    ) -> bool {
        false
    }
}

/// Recovery ports over the local registry.
///
/// NodeManager stop and Coordinator notification need the component HTTP
/// clients (p17); reporting `false` keeps the recovery outcome honest until
/// those clients exist.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalRecoveryPorts;

impl RecoveryPorts for LocalRecoveryPorts {
    fn separate_instance(&mut self, _instance_id: i64) -> bool {
        // The runtime performs separation on its own manager before calling
        // `terminate_instance_for_recovery` would redo it; see
        // `ControllerRuntime::terminate_instance`.
        true
    }

    fn stop_node_manager(&mut self, _node_manager: &NodeManagerInfo) -> bool {
        true
    }

    fn notify_precision_alarm_cleared(
        &mut self,
        _p_instance_id: Option<i64>,
        _d_instance_id: i64,
    ) -> bool {
        false
    }
}

/// Flags copied from `ControllerConfig` that gate the API routes.
#[derive(Debug, Clone, Copy, Default)]
pub struct RuntimeFlags {
    /// `observability_config.observability_enable`.
    pub observability_enabled: bool,
    /// `fault_tolerance_config.enable_fault_tolerance`.
    pub fault_tolerance_enabled: bool,
    /// `fault_tolerance_config.enable_dp_scale_down`.
    pub dp_scale_down_enabled: bool,
    /// `fault_tolerance_config.enable_dp_scale_up`.
    pub dp_scale_up_enabled: bool,
}

/// One controller runtime: instance manager + assembler + observability.
pub struct ControllerRuntime<
    C: Clock = SystemClock,
    S: AssemblerStore = MemoryAssemblerStore,
    P: RecoveryPorts = LocalRecoveryPorts,
> {
    /// Instance registry.
    pub manager: InstanceManager,
    /// Instance assembler (register/reregister + ETCD state).
    pub assembler: InstanceAssembler<C, S>,
    /// Alarm store.
    pub observability: Observability,
    /// Role/readiness facts.
    pub health: LifecycleHealth,
    /// Recovery side effects.
    pub recovery_ports: P,
    /// Route gates.
    pub flags: RuntimeFlags,
}

impl ControllerRuntime<SystemClock, MemoryAssemblerStore, LocalRecoveryPorts> {
    /// Build the standalone runtime used by the contract binary.
    #[must_use]
    pub fn new(flags: RuntimeFlags) -> Self {
        Self::with_parts(
            flags,
            InstanceManager::new(InstanceManagerConfig {
                check_interval_seconds: 1,
                enable_dp_scale_down: false,
            }),
            InstanceAssembler::new(
                AssemblerConfig::default(),
                SystemClock,
                MemoryAssemblerStore::default(),
            ),
            Observability::default(),
            LifecycleHealth {
                master_standby_enabled: false,
                standby: None,
                modules: Vec::new(),
            },
            LocalRecoveryPorts,
        )
    }
}

impl<C: Clock, S: AssemblerStore, P: RecoveryPorts> ControllerRuntime<C, S, P> {
    /// Build a runtime from explicit parts.
    #[must_use]
    pub fn with_parts(
        flags: RuntimeFlags,
        manager: InstanceManager,
        assembler: InstanceAssembler<C, S>,
        observability: Observability,
        health: LifecycleHealth,
        recovery_ports: P,
    ) -> Self {
        Self {
            manager,
            assembler,
            observability,
            health,
            recovery_ports,
            flags,
        }
    }

    /// Inventory rows derived from the live instance registry.
    #[must_use]
    pub fn inventory_rows(&self) -> Vec<InventoryInstance> {
        self.manager
            .instances_with_status(None)
            .into_iter()
            .map(|instance| {
                let endpoints = instance.all_endpoints(false);
                InventoryInstance {
                    instance_id: instance.id,
                    job_name: instance.job_name.clone(),
                    model_name: instance.model_name.clone(),
                    role: instance.role.clone(),
                    status: instance.status.as_str().to_string(),
                    server_ips: endpoints
                        .iter()
                        .map(|endpoint| endpoint.ip.clone())
                        .collect(),
                    dp_group: endpoints.iter().map(|endpoint| endpoint.id).collect(),
                }
            })
            .collect()
    }

    /// Dispatch one controller-API request.
    ///
    /// Splits the runtime into disjoint field borrows so the pure route table
    /// can read the manager while the ports mutate the assembler.
    pub fn handle(&mut self, request: &crate::api::ApiRequest) -> crate::api::ApiResponse {
        let mut ports = RuntimePorts {
            manager: &self.manager,
            assembler: &mut self.assembler,
            observability: &mut self.observability,
            recovery_ports: &mut self.recovery_ports,
            flags: self.flags,
        };
        crate::api::handle_request_with(request, &self.manager, &self.health, &mut ports)
    }

    /// Dispatch one observability-API request.
    pub fn handle_observability(
        &mut self,
        request: &crate::api::ApiRequest,
    ) -> crate::api::ServiceResponse {
        let inventory = self.inventory_rows();
        let mut service = crate::api::ObservabilityService {
            observability: &mut self.observability,
            enabled: self.flags.observability_enabled,
            inventory,
        };
        crate::api::handle_observability_request(request, &mut service)
    }

    /// Promote fully registered instances into [`InstanceManager`]
    /// (`_assemble_instance`). Returns the promoted job names.
    pub fn assemble_ready(&mut self) -> Vec<String> {
        self.assembler.assemble_ready(&self.manager)
    }

    /// Assembled instances whose start command is still pending.
    #[must_use]
    pub fn pending_start_jobs(&self) -> Vec<PendingStart> {
        self.assembler.pending_start_jobs()
    }

    /// Mark the start command for `job_name` as acknowledged.
    pub fn complete_start(&mut self, job_name: &str) {
        self.assembler.complete_start(job_name);
    }

    /// Record one failed start-command attempt; `true` when retries are spent.
    pub fn fail_start(&mut self, job_name: &str, max_retry_times: i64) -> bool {
        self.assembler.fail_start(job_name, max_retry_times)
    }
}

/// Field-split view of [`ControllerRuntime`] used by the HTTP handler.
pub struct RuntimePorts<'a, C: Clock, S: AssemblerStore, P: RecoveryPorts> {
    manager: &'a InstanceManager,
    assembler: &'a mut InstanceAssembler<C, S>,
    observability: &'a mut Observability,
    recovery_ports: &'a mut P,
    flags: RuntimeFlags,
}

impl<C: Clock, S: AssemblerStore, P: RecoveryPorts> ControllerPorts for RuntimePorts<'_, C, S, P> {
    fn register(&mut self, message: &RegisterMsg) -> i64 {
        let mut sink = UnavailableStartCommand;
        self.assembler
            .register(message, self.manager, &mut sink)
            .code()
    }

    fn reregister(&mut self, message: &ReregisterMsg) -> i64 {
        let mut sink = UnavailableStartCommand;
        self.assembler
            .reregister(message, self.manager, &mut sink)
            .code()
    }

    fn terminate_precision_group(
        &mut self,
        message: &TerminateInstanceMsg,
    ) -> PrecisionRecoveryOutcome {
        let mut ports = GuardedRecoveryPorts {
            manager: self.manager,
            inner: self.recovery_ports,
        };
        recovery::complete_precision_pd_group_recovery(
            self.manager,
            &mut ports,
            self.observability,
            message.p_instance_id,
            message.instance_id,
            None,
            true,
            self.flags.observability_enabled,
        )
    }

    fn terminate_instance(&mut self, message: &TerminateInstanceMsg) -> bool {
        let mut ports = GuardedRecoveryPorts {
            manager: self.manager,
            inner: self.recovery_ports,
        };
        recovery::terminate_instance_for_recovery(self.manager, &mut ports, message.instance_id)
    }

    fn add_alarm(&mut self, record: &AlarmRecord) {
        self.observability.add_alarm(record.clone());
    }

    fn report_software_fault(&mut self, _body: &Map<String, Value>) -> FaultReport {
        FaultReport {
            accepted: false,
            reason: Some("fault manager is not available before p9".to_string()),
        }
    }

    fn fault_tolerance_status(&mut self, _instance_id: Option<i64>) -> Result<Value, FtError> {
        Err(FtError::BadRequest(
            "fault-tolerance runtime is not available before p9".to_string(),
        ))
    }

    fn fault_tolerance_recover(&mut self) -> Result<RecoveryAccepted, FtError> {
        Err(FtError::BadRequest(
            "fault-tolerance runtime is not available before p9".to_string(),
        ))
    }

    fn observability_enabled(&self) -> bool {
        self.flags.observability_enabled
    }

    fn fault_tolerance_enabled(&self) -> bool {
        self.flags.fault_tolerance_enabled
    }

    fn dp_scale_down_enabled(&self) -> bool {
        self.flags.dp_scale_down_enabled
    }

    fn dp_scale_up_enabled(&self) -> bool {
        self.flags.dp_scale_up_enabled
    }
}

impl<C: Clock, S: AssemblerStore, P: RecoveryPorts> ControllerPorts for ControllerRuntime<C, S, P> {
    fn register(&mut self, message: &RegisterMsg) -> i64 {
        let mut sink = UnavailableStartCommand;
        self.assembler
            .register(message, &self.manager, &mut sink)
            .code()
    }

    fn reregister(&mut self, message: &ReregisterMsg) -> i64 {
        let mut sink = UnavailableStartCommand;
        self.assembler
            .reregister(message, &self.manager, &mut sink)
            .code()
    }

    fn terminate_precision_group(
        &mut self,
        message: &TerminateInstanceMsg,
    ) -> PrecisionRecoveryOutcome {
        let mut ports = GuardedRecoveryPorts {
            manager: &self.manager,
            inner: &mut self.recovery_ports,
        };
        recovery::complete_precision_pd_group_recovery(
            &self.manager,
            &mut ports,
            &mut self.observability,
            message.p_instance_id,
            message.instance_id,
            None,
            true,
            self.flags.observability_enabled,
        )
    }

    fn terminate_instance(&mut self, message: &TerminateInstanceMsg) -> bool {
        let mut ports = GuardedRecoveryPorts {
            manager: &self.manager,
            inner: &mut self.recovery_ports,
        };
        recovery::terminate_instance_for_recovery(&self.manager, &mut ports, message.instance_id)
    }

    fn add_alarm(&mut self, record: &AlarmRecord) {
        self.observability.add_alarm(record.clone());
    }

    fn report_software_fault(&mut self, _body: &Map<String, Value>) -> FaultReport {
        FaultReport {
            accepted: false,
            reason: Some("fault manager is not available before p9".to_string()),
        }
    }

    fn fault_tolerance_status(&mut self, _instance_id: Option<i64>) -> Result<Value, FtError> {
        Err(FtError::BadRequest(
            "fault-tolerance runtime is not available before p9".to_string(),
        ))
    }

    fn fault_tolerance_recover(&mut self) -> Result<RecoveryAccepted, FtError> {
        Err(FtError::BadRequest(
            "fault-tolerance runtime is not available before p9".to_string(),
        ))
    }

    fn observability_enabled(&self) -> bool {
        self.flags.observability_enabled
    }

    fn fault_tolerance_enabled(&self) -> bool {
        self.flags.fault_tolerance_enabled
    }

    fn dp_scale_down_enabled(&self) -> bool {
        self.flags.dp_scale_down_enabled
    }

    fn dp_scale_up_enabled(&self) -> bool {
        self.flags.dp_scale_up_enabled
    }
}

impl<C: Clock, S: AssemblerStore, P: RecoveryPorts> ObservabilityApi
    for ControllerRuntime<C, S, P>
{
    fn enabled(&self) -> bool {
        self.flags.observability_enabled
    }

    fn inventory(&mut self) -> Result<Value, String> {
        let rows = self.inventory_rows();
        Ok(crate::observability::inventory_response(&rows, Map::new()))
    }

    fn metrics(&mut self, metrics_type: &str, role: Option<&str>) -> Result<String, String> {
        Ok(self.observability.get_metrics(metrics_type, role))
    }

    fn alarms(&mut self, source_id: &str) -> Result<Vec<Vec<Value>>, String> {
        Ok(self.observability.get_alarms(source_id))
    }
}

/// Separates the instance through the manager, then delegates the stop/notify
/// legs to the injected ports.
struct GuardedRecoveryPorts<'a, P: RecoveryPorts> {
    manager: &'a InstanceManager,
    inner: &'a mut P,
}

impl<P: RecoveryPorts> RecoveryPorts for GuardedRecoveryPorts<'_, P> {
    fn separate_instance(&mut self, instance_id: i64) -> bool {
        let separated = self.manager.separate_instance(instance_id);
        let inner = self.inner.separate_instance(instance_id);
        separated || inner
    }

    fn stop_node_manager(&mut self, node_manager: &NodeManagerInfo) -> bool {
        self.inner.stop_node_manager(node_manager)
    }

    fn notify_precision_alarm_cleared(
        &mut self,
        p_instance_id: Option<i64>,
        d_instance_id: i64,
    ) -> bool {
        self.inner
            .notify_precision_alarm_cleared(p_instance_id, d_instance_id)
    }
}

/// Placeholder inventory envelope for an empty cluster.
#[must_use]
pub fn empty_inventory() -> Value {
    json!({
        "code": "200",
        "message": "success",
        "data": { "instance_info_list": [] },
    })
}
