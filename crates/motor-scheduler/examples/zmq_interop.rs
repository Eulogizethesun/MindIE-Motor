// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Python <-> Rust scheduler frame interop driver (p12).
//!
//! Server mode binds a ROUTER, records every received payload frame, decodes the
//! request, and echoes the request payload back as
//! `{"response_type": "success", "request_id": <id>, "data": <data>, "error": null}`.
//! Client mode replays the frozen request frames from
//! `fixtures/p12/frames.json` and records both directions. Both modes write a
//! JSON record so `scripts/zmq_interop.sh` can compare the bytes each side saw.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use motor_protocol::{MsgValue, SchedulerResponse};
use motor_scheduler::runtime::bindings::{
    DealerClient, DealerConfig, FrontendRouter, RequestOutcome,
};
use motor_scheduler::runtime::zmq_protocol::{SchedulerResponseType, SchedulerSerializer};
use serde_json::json;

fn parse_arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1).map(std::string::ToString::to_string))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn frames_hex(frames: &[Vec<u8>]) -> Vec<String> {
    frames.iter().map(|frame| hex(frame)).collect()
}

fn echo_response(request_id: &str, data: MsgValue) -> SchedulerResponse {
    SchedulerResponse {
        response_type: SchedulerResponseType::Success.as_str().to_string(),
        request_id: request_id.to_string(),
        data: Some(data),
        error: None,
    }
}

fn write_json(path: &str, value: &serde_json::Value) -> Result<(), String> {
    std::fs::write(path, format!("{value}\n")).map_err(|error| error.to_string())
}

fn run_server(args: &[String]) -> Result<(), String> {
    let address = parse_arg(args, "--address").unwrap_or_else(|| "tcp://127.0.0.1:*".to_string());
    let cases: usize = parse_arg(args, "--cases")
        .map(|value| value.parse().map_err(|_| "bad --cases".to_string()))
        .transpose()?
        .unwrap_or(8);
    let ready = PathBuf::from(parse_arg(args, "--ready").ok_or("missing --ready")?);
    let out = parse_arg(args, "--out").ok_or("missing --out")?;

    let router = FrontendRouter::bind(&address).map_err(|error| error.to_string())?;
    std::fs::write(&ready, router.endpoint()).map_err(|error| error.to_string())?;

    let serializer = SchedulerSerializer::default();
    let mut records = Vec::with_capacity(cases);
    for _ in 0..cases {
        let inbound = router
            .recv_timeout(Duration::from_secs(30))
            .ok_or("timed out waiting for a request")?;
        let request = serializer
            .deserialize_request(&inbound.frames)
            .map_err(|error| format!("decode request: {error}"))?;
        let response = echo_response(&request.request_id, request.data);
        let response_frames = serializer.serialize_response(&response);
        router
            .send(&inbound.client_id, response_frames.clone())
            .map_err(|error| error.to_string())?;
        records.push(json!({
            "name": request.request_type,
            "request_id": request.request_id,
            "received_frames_hex": frames_hex(&inbound.frames),
            "sent_frames_hex": frames_hex(&response_frames),
        }));
    }
    let payload = json!({
        "role": "server",
        "rust": true,
        "cases": records,
    });
    write_json(&out, &payload)?;
    router.shutdown();
    Ok(())
}

fn run_client(args: &[String]) -> Result<(), String> {
    let address = parse_arg(args, "--address").ok_or("missing --address")?;
    let fixture = PathBuf::from(parse_arg(args, "--fixture").ok_or("missing --fixture")?);
    let out = parse_arg(args, "--out").ok_or("missing --out")?;
    let timeout_ms: u64 = parse_arg(args, "--timeout-ms")
        .map(|value| value.parse().map_err(|_| "bad --timeout-ms".to_string()))
        .transpose()?
        .unwrap_or(10_000);

    let text = std::fs::read_to_string(&fixture).map_err(|error| error.to_string())?;
    let fixture: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| error.to_string())?;
    let requests = fixture["requests"]
        .as_array()
        .ok_or("fixture has no requests array")?;

    let dealer = DealerClient::connect(
        &address,
        DealerConfig::new(Duration::from_millis(timeout_ms)),
    )?;
    let mut records = Vec::with_capacity(requests.len());
    for case in requests {
        let request_id = case["request_id"]
            .as_str()
            .ok_or("request_id missing")?
            .to_string();
        let frames: Vec<Vec<u8>> = case["frames_hex"]
            .as_array()
            .ok_or("frames_hex missing")?
            .iter()
            .map(|frame| {
                let text = frame.as_str().ok_or("frame must be a string")?;
                (0..text.len())
                    .step_by(2)
                    .map(|index| {
                        u8::from_str_radix(&text[index..index + 2], 16)
                            .map_err(|_| "invalid hex".to_string())
                    })
                    .collect::<Result<Vec<u8>, String>>()
            })
            .collect::<Result<Vec<Vec<u8>>, String>>()?;
        let sent = frames.clone();
        match dealer.request(&request_id, frames) {
            RequestOutcome::Response { frames, .. } => records.push(json!({
                "name": case["request_type"],
                "request_id": request_id,
                "sent_frames_hex": frames_hex(&sent),
                "received_frames_hex": frames_hex(&frames),
            })),
            other => return Err(format!("request {request_id} failed: {other:?}")),
        }
    }
    let payload = json!({
        "role": "client",
        "rust": true,
        "cases": records,
    });
    write_json(&out, &payload)?;
    dealer.shutdown();
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let mode = parse_arg(&args, "--mode").unwrap_or_default();
    let result = match mode.as_str() {
        "server" => run_server(&args),
        "client" => run_client(&args),
        other => Err(format!("unknown --mode {other:?}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("zmq_interop: {message}");
            ExitCode::FAILURE
        }
    }
}
