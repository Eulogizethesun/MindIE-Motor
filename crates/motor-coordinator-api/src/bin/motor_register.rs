// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-register`: standalone instance registry CLI.
//!
//! Mirrors `python3 -m motor.coordinator.register`:
//!
//! ```text
//! motor-register [set|add|del|list] --prefill IP:PORT[,IP:PORT...] ...
//! ```
//!
//! The pure logic (parser, instance ids, request bodies) lives in
//! [`motor_coordinator_api::register_cli`]; this binary owns the HTTP I/O and
//! the exit codes. Only plain `http://` coordinator/engine URLs are supported.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use motor_coordinator_api::register_cli::{
    self, Action, ParseError, RegisterArgs, HEALTH_TIMEOUT_SEC,
};
use serde_json::Value;

const DEFAULT_HTTP_TIMEOUT_SEC: u64 = 10;

fn main() -> ExitCode {
    // p21 `P21_VENV_BINS`: every installed motor-* ELF answers --version rc0.
    if std::env::args().skip(1).any(|arg| arg == "--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let args = match register_cli::parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(ParseError::Help) => {
            print!("{}", register_cli::help_text());
            return ExitCode::SUCCESS;
        }
        Err(ParseError::Invalid(message)) => {
            eprintln!("motor-register: error: {message}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ERROR: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &RegisterArgs) -> Result<(), String> {
    let mgmt_url = args.mgmt_url();
    let api_key = load_api_key(&args.mgmt_api_key_file)?;
    let headers = register_cli::mgmt_headers(api_key.as_deref());

    if args.action == Action::List {
        wait_liveness(&mgmt_url, args.timeout)?;
        let (status, body) = http_json(
            "GET",
            &args.instances_url(),
            None,
            DEFAULT_HTTP_TIMEOUT_SEC,
            &headers,
        )?;
        if status >= 400 {
            return Err(format!(
                "GET {} -> HTTP {status}{}",
                args.instances_url(),
                detail_suffix(&body)
            ));
        }
        print_json_or_text(&body);
        return Ok(());
    }

    let model_name = if args.action == Action::Del {
        None
    } else {
        Some(resolve_model_name(args)?)
    };

    if !args.no_health_check && args.action != Action::Del {
        if let Some(model_name) = model_name.as_deref() {
            probe_groups(args, model_name)?;
        }
    }

    let mut instances = register_cli::build_instances(args, model_name.as_deref())?;

    if args.dry_run {
        let payload = serde_json::json!({
            "event": args.action.as_str(),
            "instances": instances,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
        );
        return Ok(());
    }

    wait_liveness(&mgmt_url, args.timeout)?;
    let registered = fetch_registered_instances(&mgmt_url, &headers)?;
    register_cli::prepare_instances_for_refresh(args.action, &mut instances, &registered)?;
    let payload = serde_json::json!({
        "event": args.action.as_str(),
        "instances": instances,
    });
    let (status, body) = http_json(
        "POST",
        &args.refresh_url(),
        Some(&payload),
        DEFAULT_HTTP_TIMEOUT_SEC,
        &headers,
    )?;
    if status >= 400 {
        return Err(format!(
            "POST {} -> HTTP {status}{}",
            args.refresh_url(),
            detail_suffix(&body)
        ));
    }
    let names: Vec<String> = instances
        .iter()
        .map(|instance| {
            format!(
                "{}({}/{})",
                instance
                    .get("job_name")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                instance.get("role").and_then(Value::as_str).unwrap_or(""),
                instance
                    .get("id")
                    .map(|id| id.to_string())
                    .unwrap_or_default()
            )
        })
        .collect();
    println!(
        "{} {} instance(s): {}",
        args.action,
        instances.len(),
        names.join(", ")
    );
    let readiness_url = format!("{mgmt_url}/readiness");
    let (status, readiness) = http_json(
        "GET",
        &readiness_url,
        None,
        DEFAULT_HTTP_TIMEOUT_SEC,
        &BTreeMap::new(),
    )?;
    if status >= 400 {
        return Err(format!(
            "GET {readiness_url} -> HTTP {status}{}",
            detail_suffix(&readiness)
        ));
    }
    println!("readiness: {readiness}");
    Ok(())
}

fn load_api_key(path: &str) -> Result<Option<String>, String> {
    if path.is_empty() {
        return Ok(None);
    }
    let contents = std::fs::read_to_string(path)
        .map_err(|error| format!("failed to read management API key file '{path}': {error}"))?;
    register_cli::parse_mgmt_api_key(&contents).map(Some)
}

fn detail_suffix(body: &str) -> String {
    if body.trim().is_empty() {
        String::new()
    } else {
        format!(": {}", body.trim())
    }
}

fn print_json_or_text(body: &str) {
    match serde_json::from_str::<Value>(body) {
        Ok(value) => println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_else(|_| body.to_string())
        ),
        Err(_) => println!("{body}"),
    }
}

fn resolve_model_name(args: &RegisterArgs) -> Result<String, String> {
    if let Some(name) = &args.model_name {
        return Ok(name.clone());
    }
    let mut last_error: Option<String> = None;
    for (ip, port) in register_cli::iter_engine_endpoints(args)? {
        match fetch_engine_model_ids(&ip, &port) {
            Ok((url, model_ids)) => {
                if model_ids.len() == 1 {
                    return Ok(model_ids[0].clone());
                }
                if model_ids.is_empty() {
                    return Err(format!(
                        "{url} returned no models; pass --model-name explicitly"
                    ));
                }
                return Err(format!(
                    "{url} serves multiple models {}; pass --model-name to choose one",
                    python_str_list(&model_ids)
                ));
            }
            Err(error) => last_error = Some(format!("{ip}:{port} ({error})")),
        }
    }
    let hint = last_error
        .map(|error| format!("; last error: {error}"))
        .unwrap_or_default();
    Err(format!(
        "no reachable engine /v1/models{hint}; pass --model-name explicitly"
    ))
}

fn probe_groups(args: &RegisterArgs, model_name: &str) -> Result<(), String> {
    for groups in [&args.prefill, &args.decode] {
        for group in groups {
            for (ip, port) in register_cli::parse_endpoint_group(group)? {
                if !probe_endpoint(&ip, &port, model_name) {
                    return Err(format!(
                        "probe failed for {ip}:{port} in group '{group}'; refusing incomplete instance. \
                         Pass --no-health-check to skip probes."
                    ));
                }
            }
        }
    }
    Ok(())
}

fn probe_endpoint(ip: &str, port: &str, model_name: &str) -> bool {
    let url = format!("http://{ip}:{port}/v1/models");
    match fetch_engine_model_ids(ip, port) {
        Ok((url, model_ids)) => {
            if model_ids.is_empty() {
                eprintln!("WARN: {url} returned no models");
                return false;
            }
            if !model_ids.iter().any(|id| id == model_name) {
                let mut sorted = model_ids;
                sorted.sort();
                eprintln!(
                    "WARN: {url} serves {}, expected '{model_name}'",
                    python_str_list(&sorted)
                );
                return false;
            }
            true
        }
        Err(error) => {
            eprintln!("WARN: {url} unreachable ({error})");
            false
        }
    }
}

fn fetch_engine_model_ids(ip: &str, port: &str) -> Result<(String, Vec<String>), String> {
    let url = format!("http://{ip}:{port}/v1/models");
    let (status, body) = http_json(
        "GET",
        &url,
        None,
        HEALTH_TIMEOUT_SEC as u64,
        &BTreeMap::new(),
    )?;
    if status >= 400 {
        return Err(format!("HTTP {status}{}", detail_suffix(&body)));
    }
    let payload: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
    let model_ids = payload
        .get("data")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model.get("id"))
                .filter_map(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Ok((url, model_ids))
}

fn python_str_list(values: &[String]) -> String {
    let items: Vec<String> = values.iter().map(|value| format!("'{value}'")).collect();
    format!("[{}]", items.join(", "))
}

fn wait_liveness(mgmt_url: &str, timeout: i64) -> Result<(), String> {
    let url = format!("{mgmt_url}/liveness");
    let deadline = Instant::now() + Duration::from_secs(timeout.max(0) as u64);
    loop {
        if let Ok((status, _)) = http_json("GET", &url, None, 5, &BTreeMap::new()) {
            if status < 400 {
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("Coordinator {mgmt_url} not live after {timeout}s"));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn fetch_registered_instances(
    mgmt_url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<Vec<Value>, String> {
    let url = format!("{mgmt_url}/instances");
    let (status, body) = http_json("GET", &url, None, DEFAULT_HTTP_TIMEOUT_SEC, headers)?;
    if status >= 400 {
        return Err(format!(
            "GET {url} -> HTTP {status}{}",
            detail_suffix(&body)
        ));
    }
    let payload: Value = serde_json::from_str(&body)
        .map_err(|error| format!("invalid GET /instances response: {error}"))?;
    let Some(instances) = payload.get("instances").and_then(Value::as_array) else {
        return Err("invalid GET /instances response: 'instances' must be a list".to_string());
    };
    if !instances.iter().all(Value::is_object) {
        return Err("invalid GET /instances response: 'instances' must be a list".to_string());
    }
    Ok(instances.clone())
}

fn http_json(
    method: &str,
    url: &str,
    body: Option<&Value>,
    timeout_sec: u64,
    headers: &BTreeMap<String, String>,
) -> Result<(u16, String), String> {
    let (host, port, path) = parse_http_url(url)?;
    let timeout = Duration::from_secs(timeout_sec.max(1));
    let address = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|error| format!("resolve {host}:{port}: {error}"))?
        .next()
        .ok_or_else(|| format!("resolve {host}:{port}: no address"))?;
    let mut stream = TcpStream::connect_timeout(&address, timeout)
        .map_err(|error| format!("connect {host}:{port}: {error}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let body_bytes = match body {
        Some(value) => serde_json::to_vec(value).map_err(|error| error.to_string())?,
        None => Vec::new(),
    };
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if body.is_some() {
        request.push_str("Content-Type: application/json\r\n");
    }
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    ));
    stream
        .write_all(request.as_bytes())
        .and_then(|()| stream.write_all(&body_bytes))
        .and_then(|()| stream.flush())
        .map_err(|error| format!("write {url}: {error}"))?;

    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|error| format!("read {url}: {error}"))?;
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| format!("malformed HTTP response from {url}"))?;
    let head = String::from_utf8_lossy(&response[..split]);
    let body = String::from_utf8_lossy(&response[split + 4..]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| format!("malformed HTTP status line from {url}"))?;
    Ok((status, body))
}

fn parse_http_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("unsupported URL (http only): {url}"))?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port))
            if !host.is_empty()
                && !port.is_empty()
                && port.chars().all(|ch| ch.is_ascii_digit()) =>
        {
            (
                host.to_string(),
                port.parse::<u16>()
                    .map_err(|error| format!("invalid port in {url}: {error}"))?,
            )
        }
        _ => (authority.to_string(), 80),
    };
    if host.is_empty() {
        return Err(format!("missing host in {url}"));
    }
    Ok((host, port, path.to_string()))
}
