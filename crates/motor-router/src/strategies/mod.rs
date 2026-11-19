// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Router strategies (PLAN §p15).
//!
//! The reference `strategies/` package has three modules. This crate ports the
//! transport-independent decisions:
//!
//! * [`base`] — lifecycle states, prefill-body rewrite, request-id lookup and
//!   cancellation classification;
//! * [`pd_hybrid`] — candidate-role resolution and the decode-co-location gate;
//! * [`unified_pd`] — trigger-cluster detection and coordination-mode selection.

pub mod base;
pub mod pd_hybrid;
pub mod unified_pd;
