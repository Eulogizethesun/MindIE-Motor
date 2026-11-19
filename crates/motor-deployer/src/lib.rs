// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Deployer (PLAN.md p19).
//!
//! Batch 1 part 1: `config_tool` — the faithful Rust port of
//! `examples/deployer/config_tool/vllm_to_motor.py`, with an insertion-ordered
//! JSON model so `user_config.json`/`env.json` stay byte-identical to the
//! Python reference (`tests/config_tool_golden.rs`).
//!
//! Later p19 batches add the manifest generators (9 YAML templates) and the
//! node-port conflict checks; p20 adds the optional tool surface.

pub mod a5_host_nic;
pub mod config_tool;
pub mod container_ipc;
pub mod container_snapshot;
pub mod deploy_utils;
pub mod generator;
pub mod json;
pub mod manifest;
pub mod nodeport_allocator;
pub mod port_conflict;
pub mod yaml;

#[cfg(feature = "tools")]
pub mod tools;

#[cfg(feature = "kafka")]
pub mod kafka;
