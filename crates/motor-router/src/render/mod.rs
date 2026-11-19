// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Render/Derender layer (p14 batch 2).
//!
//! Ports `motor/coordinator/render/`:
//!
//! * [`api_spec`] — the static Render contract table;
//! * [`models`] — `TokenizedRequest` / `DerenderedStreamChunk` validation;
//! * [`client`] — the vLLM sidecar client, status matrix and circuit breaker,
//!   plus the [`client::RenderPort`] trait other layers depend on;
//! * [`tokenization`] — Render-first tokenization, budget clamping and the
//!   local-tokenizer fallback;
//! * [`streaming`] — per-choice streaming Derender state, attempt
//!   snapshot/rollback and the multi-prompt SSE merge;
//! * [`response`] — non-streaming Derender assembly and error mapping;
//! * [`ports`] — tokenizer and obfuscation ports implemented outside the crate.

pub mod api_spec;
pub mod client;
pub mod models;
pub mod ports;
pub mod response;
pub mod streaming;
pub mod tokenization;
