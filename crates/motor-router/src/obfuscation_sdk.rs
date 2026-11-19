// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Opt-in entry point for the external `ai_asset_obfuscate` integration.
//!
//! The Rust FFI spike is tracked separately (capability matrix `p14-b1`); the
//! feature exists so the default build stays closed and the service crate can
//! wire its own loader behind the same switch.

/// Whether the opt-in SDK path is compiled in.
#[must_use]
pub const fn sdk_path_compiled_in() -> bool {
    true
}
