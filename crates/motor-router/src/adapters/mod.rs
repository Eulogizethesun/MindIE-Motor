// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Request/response adapters.
//!
//! * [`pd_protocol`] — stateless native-engine protocol mapping for PD requests;
//! * [`stream`] — SSE frame parsing, token-id cache and client-facing stripping;
//! * [`completion_to_chat`] — OpenAI Completion ↔ Chat shape adaptation.

pub mod completion_to_chat;
pub mod pd_protocol;
pub mod stream;
