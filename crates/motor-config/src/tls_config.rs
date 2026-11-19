// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `TLSConfig` (`motor/config/tls_config.py`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// TLS certificate configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TlsConfig {
    pub enable_tls: bool,
    pub ca_file: String,
    pub cert_file: String,
    pub key_file: String,
    pub passwd_file: String,
    pub crl_file: String,
}

impl Default for TlsConfig {
    fn default() -> Self {
        Self {
            enable_tls: false,
            ca_file: "security/mgmt/cert/ca.crt".to_string(),
            cert_file: "security/mgmt/cert/server.crt".to_string(),
            key_file: "security/mgmt/keys/server.key".to_string(),
            passwd_file: "security/mgmt/keys/key_pwd.txt".to_string(),
            crl_file: String::new(),
        }
    }
}

impl TlsConfig {
    /// Python `TLSConfig.from_dict`: only known fields are accepted.
    ///
    /// # Errors
    /// Returns a parse error when the value is not an object or a field has
    /// the wrong type.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())
    }
}
