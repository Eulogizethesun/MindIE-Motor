// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Manifest generators ported from `examples/deployer/lib/generator`.
//!
//! `mf_store`/`kv_conductor` live in [`crate::manifest`] (batch 1 part 2);
//! this module tree carries the remaining templates batch by batch.
//! `k8s_utils` mirrors the cluster-free helpers the generators share.

pub mod controller;
pub mod coordinator;
pub mod engine;
pub mod infer_service;
pub mod k8s_utils;
pub mod kv_cache_store;
pub mod render;
pub mod single_container;
pub mod storage;
