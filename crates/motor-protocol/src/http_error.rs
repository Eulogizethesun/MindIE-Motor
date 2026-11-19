// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! HTTP error body generators (PLAN.md A15, p2).
//!
//! FastAPI's error bodies use compact JSON with insertion-ordered keys. The
//! generators build the bytes explicitly so `serde_json`'s default map order
//! (alphabetical) cannot reorder `message/type/code`.

use serde_json::{to_string, Value};

fn quoted(text: &str) -> String {
    to_string(text).expect("a Rust string always serializes as JSON")
}

/// `{"detail": <detail>}` — FastAPI/Starlette HTTPException body.
#[must_use]
pub fn detail_body(detail: &str) -> Vec<u8> {
    format!("{{\"detail\":{}}}", quoted(detail)).into_bytes()
}

/// `{"detail": <arbitrary JSON value>}` — FastAPI 422 / structured detail.
///
/// Additive p14 fix-up (PLAN A3, 55th revision): the router may need a non-string
/// `detail`; the generator still lives only here.
#[must_use]
pub fn detail_body_value(detail: &Value) -> Vec<u8> {
    format!(
        "{{\"detail\":{}}}",
        to_string(detail).expect("a serde_json value always serializes")
    )
    .into_bytes()
}

/// `{"error": {"message": ..., "type": ..., "code": ...}}` — Motor router envelope.
///
/// Key order is frozen: `message`, `type`, `code`.
#[must_use]
pub fn error_body(message: &str, error_type: &str, code: i64) -> Vec<u8> {
    format!(
        "{{\"error\":{{\"message\":{},\"type\":{},\"code\":{}}}}}",
        quoted(message),
        quoted(error_type),
        code
    )
    .into_bytes()
}
