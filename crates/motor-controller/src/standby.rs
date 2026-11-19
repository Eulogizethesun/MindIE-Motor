// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Controller application lifecycle and master/standby role
//! (`motor/controller/controller.py`).
//!
//! Standalone starts every module. Master/standby starts only the API server
//! and waits; on promotion the remaining modules start, on demotion they stop
//! in reverse registration order while the API server keeps serving
//! `/readiness` and `/liveness`.
//!
//! The readiness probes consume [`ControllerStatus`]: a standby node reports
//! `overall_healthy = true` (modules are down by design) but is never "ready".

use crate::api::{DeployMode, ModuleHealthProvider, StandbyRole};

/// One module's liveness fact for `_get_controller_status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleHealth {
    /// Registry name (`InstanceAssembler`, `EventPusher`, ...).
    pub name: String,
    /// `hasattr(module, "is_alive")`: modules without the method are skipped.
    pub has_is_alive: bool,
    /// `module.is_alive()` when `has_is_alive`.
    pub alive: bool,
}

impl ModuleHealth {
    /// Build a module with `is_alive`.
    #[must_use]
    pub fn alive(name: &str, alive: bool) -> Self {
        Self {
            name: name.to_string(),
            has_is_alive: true,
            alive,
        }
    }

    /// Module without `is_alive` (skipped by the health scan).
    #[must_use]
    pub fn without_probe(name: &str) -> Self {
        Self {
            name: name.to_string(),
            has_is_alive: false,
            alive: true,
        }
    }
}

/// Standby manager state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StandbyState {
    /// `StandbyManager.is_initialized()`.
    pub initialized: bool,
    /// `StandbyManager().is_master()`.
    pub master: bool,
}

impl StandbyState {
    /// Before the manager initializes, `_get_controller_status` reports standby.
    #[must_use]
    pub const fn uninitialized() -> Self {
        Self {
            initialized: false,
            master: false,
        }
    }

    /// Initialized master.
    #[must_use]
    pub const fn master() -> Self {
        Self {
            initialized: true,
            master: true,
        }
    }

    /// Initialized standby.
    #[must_use]
    pub const fn standby() -> Self {
        Self {
            initialized: true,
            master: false,
        }
    }
}

/// `_get_controller_status` result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControllerStatus {
    /// Deployment shape.
    pub deploy_mode: DeployMode,
    /// Role when master/standby is enabled.
    pub role: Option<StandbyRole>,
    /// `overall_healthy`.
    pub overall_healthy: bool,
}

impl ControllerStatus {
    /// Status for the standalone deployment.
    #[must_use]
    pub fn standalone(modules: &[ModuleHealth]) -> Self {
        Self {
            deploy_mode: DeployMode::Standalone,
            role: None,
            overall_healthy: all_healthy(modules),
        }
    }

    /// Status for a master/standby deployment.
    #[must_use]
    pub fn master_standby(standby: StandbyState, modules: &[ModuleHealth]) -> Self {
        let role = if standby.initialized && standby.master {
            StandbyRole::Master
        } else {
            StandbyRole::Standby
        };
        // A standby node does not run the modules; that is expected.
        let overall_healthy = if standby.initialized && !standby.master {
            true
        } else {
            all_healthy(modules)
        };
        Self {
            deploy_mode: DeployMode::MasterStandby,
            role: Some(role),
            overall_healthy,
        }
    }

    /// Names of modules whose `is_alive()` returned false.
    #[must_use]
    pub fn unhealthy_modules(&self, modules: &[ModuleHealth]) -> Vec<String> {
        modules
            .iter()
            .filter(|module| module.has_is_alive && !module.alive)
            .map(|module| module.name.clone())
            .collect()
    }
}

fn all_healthy(modules: &[ModuleHealth]) -> bool {
    modules
        .iter()
        .filter(|module| module.has_is_alive)
        .all(|module| module.alive)
}

/// Health provider backed by the live module registry.
pub struct LifecycleHealth {
    /// `standby_config.enable_master_standby`.
    pub master_standby_enabled: bool,
    /// Current standby state; `None` in standalone.
    pub standby: Option<StandbyState>,
    /// Module health facts, in registration order.
    pub modules: Vec<ModuleHealth>,
}

impl ModuleHealthProvider for LifecycleHealth {
    fn deploy_mode(&self) -> DeployMode {
        if self.master_standby_enabled {
            DeployMode::MasterStandby
        } else {
            DeployMode::Standalone
        }
    }

    fn role(&self) -> Option<StandbyRole> {
        self.master_standby_enabled
            .then(|| {
                ControllerStatus::master_standby(
                    self.standby.unwrap_or(StandbyState::uninitialized()),
                    &self.modules,
                )
                .role
            })
            .flatten()
    }

    fn overall_healthy(&self) -> bool {
        if self.master_standby_enabled {
            ControllerStatus::master_standby(
                self.standby.unwrap_or(StandbyState::uninitialized()),
                &self.modules,
            )
            .overall_healthy
        } else {
            ControllerStatus::standalone(&self.modules).overall_healthy
        }
    }
}

/// Modules that must be started in standby mode.
pub const STANDBY_API_MODULE: &str = "ControllerAPI";

/// Startup decision for one module name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleAction {
    /// Start the module now.
    Start,
    /// Leave it for a master/standby transition.
    Defer,
}

/// `_start_standby_mode`: only the API server starts eagerly.
#[must_use]
pub fn standby_startup_action(name: &str) -> ModuleAction {
    if name == STANDBY_API_MODULE {
        ModuleAction::Start
    } else {
        ModuleAction::Defer
    }
}

/// `_on_become_master`: every module starts except the API server (already up).
#[must_use]
pub fn master_transition_action(name: &str) -> ModuleAction {
    if name == STANDBY_API_MODULE {
        ModuleAction::Defer
    } else {
        ModuleAction::Start
    }
}

/// `_on_become_standby`: every module stops except the API server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemotionAction {
    /// Stop the module.
    Stop,
    /// Keep serving (`ControllerAPI` stays up on the standby node).
    KeepRunning,
}

/// Demotion decision for one module name.
#[must_use]
pub fn standby_transition_action(name: &str) -> DemotionAction {
    if name == STANDBY_API_MODULE {
        DemotionAction::KeepRunning
    } else {
        DemotionAction::Stop
    }
}

/// Observer module names attached to the instance manager.
pub const OBSERVER_MODULES: [&str; 2] = ["EventPusher", "FaultManager"];

/// True when `name` is attached as an instance observer.
#[must_use]
pub fn is_observer_module(name: &str) -> bool {
    OBSERVER_MODULES.contains(&name)
}
