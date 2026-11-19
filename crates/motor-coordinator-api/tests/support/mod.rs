// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Shared fixture plumbing for the p17 golden tests.

#![allow(dead_code)]

use std::collections::BTreeMap;

use serde_json::Value;

/// Arguments accepted by the management/observability middleware handlers.
pub fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| (name.to_ascii_lowercase(), (*value).to_string()))
        .collect()
}

/// Parse a response body as JSON.
pub fn body_json(response: &motor_coordinator_api::http::Response) -> Value {
    serde_json::from_slice(&response.body)
        .unwrap_or_else(|error| panic!("response body is not JSON: {error}"))
}
