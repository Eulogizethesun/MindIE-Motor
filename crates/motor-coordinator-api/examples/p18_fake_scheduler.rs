// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p18 standalone-smoke scheduler double.
//!
//! The inference role pulls `get_available_instances` over a DEALER socket from
//! `<tempdir>/scheduler_frontend`. The gate's smoke needs that frontend without
//! a scheduler deployment, so this example binds the same ROUTER address and
//! answers every request with one frozen instance list:
//!
//! ```text
//! cargo run -p motor-coordinator-api --example p18_fake_scheduler -- \
//!     ipc:///tmp/.../scheduler_frontend fixtures/p18/scheduler_instances.json
//! ```
//!
//! It is a test double, not a product binary: it is never installed by
//! `build.sh` and never lands in the wheel.

#[cfg(not(unix))]
fn main() {
    eprintln!("p18_fake_scheduler: the scheduler frontend is Unix-only (DEALER/ROUTER)");
    std::process::exit(2);
}

#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use motor_protocol::{MsgValue, SchedulerResponse};
#[cfg(unix)]
use motor_scheduler::bindings::FrontendRouter;
#[cfg(unix)]
use motor_scheduler::runtime::wire;
#[cfg(unix)]
use motor_scheduler::runtime::zmq_protocol::SchedulerSerializer;

#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let address = args
        .next()
        .ok_or("usage: p18_fake_scheduler <ipc-address> <instances-json>")?;
    let instances_path = args
        .next()
        .ok_or("usage: p18_fake_scheduler <ipc-address> <instances-json>")?;
    let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&instances_path)?)?;
    let instances: Vec<MsgValue> = raw
        .as_array()
        .ok_or("instances file must be a JSON array")?
        .iter()
        .map(wire::json_to_msgvalue)
        .collect();

    let router = FrontendRouter::bind(&address)?;
    eprintln!("p18_fake_scheduler: serving {address}");
    let serializer = SchedulerSerializer::default();
    loop {
        let Some(inbound) = router.recv_timeout(Duration::from_millis(250)) else {
            continue;
        };
        let Ok(request) = serializer.deserialize_request(&inbound.frames) else {
            continue;
        };
        let response = SchedulerResponse {
            response_type: "success".to_string(),
            request_id: request.request_id.clone(),
            data: Some(MsgValue::Map(vec![(
                "instances".to_string(),
                MsgValue::Array(instances.clone()),
            )])),
            error: None,
        };
        let frames = serializer.serialize_response(&response);
        let _ = router.send(&inbound.client_id, frames);
    }
}
