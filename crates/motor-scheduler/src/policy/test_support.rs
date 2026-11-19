// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Test-only instance builders shared by the policy modules.

use std::collections::BTreeMap;

use motor_types::{Endpoint, Instance, Workload};

/// Build one instance with a single pod at `10.0.0.1`.
///
/// `tokens` sets each endpoint's active-token load (endpoint id = index) and
/// `gathered` sets the instance-level workload.
#[must_use]
pub fn sample_instance(id: i64, tokens: &[f64], gathered: f64) -> Instance {
    let endpoints = tokens
        .iter()
        .enumerate()
        .map(|(index, tokens)| {
            (
                index as i64,
                Endpoint {
                    id: index as i64,
                    ip: "10.0.0.1".to_string(),
                    business_port: "8000".to_string(),
                    bootstrap_port: None,
                    kv_events_port: None,
                    kv_replay_port: None,
                    status: Default::default(),
                    device_infos: Vec::new(),
                    hb_timestamp: 0.0,
                    workload: Workload {
                        active_tokens: *tokens,
                    },
                    headless: false,
                    engine_rank: None,
                },
            )
        })
        .collect();
    Instance {
        job_name: format!("job-{id}"),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id,
        role: "prefill".to_string(),
        status: Default::default(),
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints: BTreeMap::from([("10.0.0.1".to_string(), endpoints)]),
        gathered_workload: Workload {
            active_tokens: gathered,
        },
    }
}
