// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Conductor `/query` msgpack encoder (`conductor_api_client.encode_query_msgpack`).
//!
//! The dict is built in insertion order `model, block_size, token_ids`, with
//! `tenant_id` appended last only when the tenant is not the default.

use crate::msg::{encode_msgvalue, MsgValue};

/// `/query` request payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConductorQuery {
    pub model: String,
    pub block_size: u64,
    pub token_ids: Vec<i64>,
    /// Included only when the configured tenant is not `"default"`.
    pub tenant_id: Option<String>,
}

impl ConductorQuery {
    /// Build the payload with the default tenant omitted.
    #[must_use]
    pub fn new(model: impl Into<String>, block_size: u64, token_ids: Vec<i64>) -> Self {
        Self {
            model: model.into(),
            block_size,
            token_ids,
            tenant_id: None,
        }
    }

    /// Build the payload with an explicit non-default tenant.
    #[must_use]
    pub fn with_tenant(mut self, tenant_id: impl Into<String>) -> Self {
        self.tenant_id = Some(tenant_id.into());
        self
    }

    fn to_msgvalue(&self) -> MsgValue {
        let mut entries = vec![
            ("model".to_string(), MsgValue::Str(self.model.clone())),
            ("block_size".to_string(), MsgValue::UInt(self.block_size)),
            (
                "token_ids".to_string(),
                MsgValue::Array(self.token_ids.iter().copied().map(MsgValue::Int).collect()),
            ),
        ];
        if let Some(tenant) = &self.tenant_id {
            entries.push(("tenant_id".to_string(), MsgValue::Str(tenant.clone())));
        }
        MsgValue::Map(entries)
    }
}

/// Encode the query exactly as `msgspec.msgpack.encode(query_data)` does.
#[must_use]
pub fn encode_query(query: &ConductorQuery) -> Vec<u8> {
    encode_msgvalue(&query.to_msgvalue())
}
