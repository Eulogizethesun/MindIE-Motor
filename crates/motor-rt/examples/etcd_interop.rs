// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Live etcd interop helper for `scripts/p4_etcd_interop.sh` (PLAN.md p4-b1).
//!
//! Every subcommand talks to a **real single-node etcd** through the v3 JSON
//! gateway — the same `motor_rt::etcd::HttpEtcdTransport` the shipped client
//! uses. The peer half of each direction is
//! `scripts/p4_etcd_interop_peer.py`, which runs the frozen Python reference
//! (`motor.common.etcd.persistent_state.PersistentState`).
//!
//! * `rust-write` — Rust computes the checksum for the 208 frozen cases and
//!   writes them into etcd; Python re-reads and recomputes (`rust-to-python`).
//! * `rust-verify` — Python writes the same corpus with reference checksums;
//!   Rust re-reads and recomputes (`python-to-rust`).
//! * `lease-lock` — lease grant/keepalive/revoke, compare-create lock and
//!   prefix persistence against the live server.
//!
//! Run through the script, never directly in a gate: this file is a diagnostic
//! harness, not a `--test` target (a missing endpoint must not turn the
//! workspace test run green or red by omission).

use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use motor_rt::etcd::{calculate_checksum, EtcdClient, HttpEtcdTransport, Json};

const LOCK_KEY: &str = "/controller/leader";
const CASES_PREFIX: &str = "/cases";
const LOCK_TTL: i64 = 30;

fn option(args: &[String], name: &str) -> Result<String, String> {
    let mut iter = args.iter();
    while let Some(argument) = iter.next() {
        if argument == name {
            return iter
                .next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"));
        }
    }
    Err(format!("missing required option {name}"))
}

fn endpoint(args: &[String]) -> Result<(String, i64), String> {
    let value = option(args, "--endpoint")?;
    let (host, port) = value
        .rsplit_once(':')
        .ok_or_else(|| format!("endpoint must be host:port, got {value}"))?;
    let port = port
        .parse::<i64>()
        .map_err(|error| format!("invalid port in {value}: {error}"))?;
    Ok((host.to_string(), port))
}

fn transport(host: &str, port: i64) -> Result<HttpEtcdTransport, String> {
    HttpEtcdTransport::new(host, port, None, Duration::from_secs(5))
}

fn read_document(path: &str) -> Result<Json, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    Json::parse(&text).map_err(|error| format!("{path}: {error}"))
}

fn cases(document: &Json) -> Result<&[Json], String> {
    match document.get("cases") {
        Some(Json::Array(items)) => Ok(items),
        _ => Err("document has no `cases` array".to_string()),
    }
}

fn case_fields(case: &Json) -> Result<(&str, &Json, i64, f64), String> {
    let id = case
        .get("id")
        .and_then(Json::as_str)
        .ok_or_else(|| "case has no string `id`".to_string())?;
    let (data, version, timestamp) = payload_fields(case)?;
    Ok((id, data, version, timestamp))
}

fn payload_fields(payload: &Json) -> Result<(&Json, i64, f64), String> {
    let data = payload
        .get("data")
        .ok_or_else(|| "payload has no `data`".to_string())?;
    let version = payload
        .get("version")
        .and_then(Json::as_i64)
        .ok_or_else(|| "payload has no integer `version`".to_string())?;
    let timestamp = match payload.get("timestamp") {
        Some(Json::Float(value)) => *value,
        _ => return Err("payload has no float `timestamp`".to_string()),
    };
    Ok((data, version, timestamp))
}

fn write_json(path: &str, document: &serde_json::Value) -> Result<(), String> {
    if let Some(parent) = Path::new(path).parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(document)
        .map_err(|error| format!("serialize {path}: {error}"))?;
    std::fs::write(path, format!("{text}\n")).map_err(|error| format!("{path}: {error}"))
}

fn client(args: &[String]) -> Result<EtcdClient<HttpEtcdTransport>, String> {
    let (host, port) = endpoint(args)?;
    let namespace = option(args, "--namespace")?;
    let job = option(args, "--job")?;
    Ok(EtcdClient::new(transport(&host, port)?, namespace, job, 5))
}

/// Rust → etcd → Python: write every case with the Rust-computed checksum.
fn rust_write(args: &[String]) -> Result<(), String> {
    let mut client = client(args)?;
    let namespace = option(args, "--namespace")?;
    let job = option(args, "--job")?;
    let fixture = option(args, "--cases")?;
    let out = option(args, "--out")?;
    let document = read_document(&fixture)?;
    let cases = cases(&document)?;
    let mut mismatches: Vec<String> = Vec::new();
    let mut written = 0_usize;
    for case in cases {
        let (id, data, version, timestamp) = case_fields(case)?;
        let checksum = calculate_checksum(data, version, timestamp);
        match case.get("expected_checksum").and_then(Json::as_str) {
            Some(expected) if expected == checksum => {}
            Some(expected) => {
                mismatches.push(format!("{id}: rust {checksum} != fixture {expected}"));
                continue;
            }
            None => {
                mismatches.push(format!("{id}: fixture has no expected_checksum"));
                continue;
            }
        }
        let payload = Json::Object(vec![
            ("data".to_string(), data.clone()),
            ("version".to_string(), Json::Int(version.to_string())),
            ("timestamp".to_string(), Json::Float(timestamp)),
            ("checksum".to_string(), Json::Str(checksum)),
        ]);
        if client.put_json(&format!("{CASES_PREFIX}/{id}"), &payload, None) {
            written += 1;
        } else {
            mismatches.push(format!("{id}: etcd put failed"));
        }
    }
    let case_count = cases.len();
    let mismatch_count = mismatches.len();
    let result = serde_json::json!({
        "direction": "rust-to-python",
        "endpoint": option(args, "--endpoint")?,
        "namespace": namespace,
        "job": job,
        "count": case_count,
        "written": written,
        "mismatches": mismatches,
    });
    write_json(&out, &result)?;
    if written != case_count || mismatch_count != 0 {
        return Err(format!(
            "rust-to-python: wrote {written}/{case_count} cases, {mismatch_count} mismatch(es); see {out}"
        ));
    }
    Ok(())
}

/// etcd → Rust: verify the cases the Python reference wrote.
fn rust_verify(args: &[String]) -> Result<(), String> {
    let mut client = client(args)?;
    let namespace = option(args, "--namespace")?;
    let job = option(args, "--job")?;
    let manifest_path = option(args, "--manifest")?;
    let out = option(args, "--out")?;
    let manifest = read_document(&manifest_path)?;
    let manifest_cases = cases(&manifest)?;
    let mut stored: HashMap<String, Json> =
        client.get_prefix_data(CASES_PREFIX).into_iter().collect();
    let mut mismatches: Vec<String> = Vec::new();
    for entry in manifest_cases {
        let id = entry
            .get("id")
            .and_then(Json::as_str)
            .ok_or_else(|| "manifest case has no string `id`".to_string())?;
        let expected = entry
            .get("checksum")
            .and_then(Json::as_str)
            .ok_or_else(|| format!("{id}: manifest has no `checksum`"))?;
        let Some(payload) = stored.remove(id) else {
            mismatches.push(format!("{id}: missing from etcd"));
            continue;
        };
        let Ok((data, version, timestamp)) = payload_fields(&payload) else {
            mismatches.push(format!("{id}: unreadable payload"));
            continue;
        };
        let recomputed = calculate_checksum(data, version, timestamp);
        let stored_checksum = payload
            .get("checksum")
            .and_then(Json::as_str)
            .unwrap_or_default();
        if recomputed != stored_checksum {
            mismatches.push(format!(
                "{id}: rust {recomputed} != stored {stored_checksum}"
            ));
        } else if recomputed != expected {
            mismatches.push(format!("{id}: rust {recomputed} != python {expected}"));
        }
    }
    let case_count = manifest_cases.len();
    let mismatch_count = mismatches.len();
    let equal = case_count.saturating_sub(mismatch_count);
    let result = serde_json::json!({
        "direction": "python-to-rust",
        "endpoint": option(args, "--endpoint")?,
        "namespace": namespace,
        "job": job,
        "count": case_count,
        "equal_count": equal,
        "mismatches": mismatches,
    });
    write_json(&out, &result)?;
    if mismatch_count != 0 || case_count < 200 {
        return Err(format!(
            "python-to-rust: {equal}/{case_count} cases equal, {mismatch_count} mismatch(es); see {out}"
        ));
    }
    Ok(())
}

/// Lease grant/keepalive/revoke, compare-create lock and prefix persistence.
fn lease_lock(args: &[String]) -> Result<(), String> {
    let (host, port) = endpoint(args)?;
    let namespace = option(args, "--namespace")?;
    let job = option(args, "--job")?;
    let out = option(args, "--out")?;
    let mut first = EtcdClient::new(transport(&host, port)?, namespace.clone(), job.clone(), 5);
    let mut second = EtcdClient::new(transport(&host, port)?, namespace.clone(), job.clone(), 5);
    let mut failures: Vec<String> = Vec::new();

    if first.acquire_lock(LOCK_KEY, LOCK_TTL).is_none() {
        failures.push("first acquire failed".to_string());
    }
    if second.acquire_lock(LOCK_KEY, LOCK_TTL).is_some() {
        failures.push("second acquire succeeded while the lock was held".to_string());
        let _ = second.release_lock(LOCK_KEY);
    }
    if !first.renew_lease(LOCK_KEY) {
        failures.push("keepalive failed".to_string());
    }
    if !first.release_lock(LOCK_KEY) {
        failures.push("release failed".to_string());
    }
    if second.acquire_lock(LOCK_KEY, LOCK_TTL).is_none() {
        failures.push("re-acquire after release failed".to_string());
    } else if !second.release_lock(LOCK_KEY) {
        failures.push("second release failed".to_string());
    }

    let state = Json::Object(vec![
        ("a".to_string(), Json::Int("1".to_string())),
        ("b".to_string(), Json::Str("x".to_string())),
        (
            "c".to_string(),
            Json::Array(vec![Json::Int("1".to_string()), Json::Int("2".to_string())]),
        ),
    ]);
    if !first.persist_data("/state", &state) {
        failures.push("persist_data failed".to_string());
    }
    let restored = first.restore_data("/state");
    let mut restored_map: HashMap<String, Json> = HashMap::new();
    match restored {
        Some(entries) => {
            for (key, value) in entries {
                restored_map.insert(key, value);
            }
        }
        None => failures.push("restore_data returned None".to_string()),
    }
    let expected: HashMap<String, Json> = match &state {
        Json::Object(entries) => entries.iter().cloned().collect(),
        _ => HashMap::new(),
    };
    if restored_map != expected {
        failures.push(format!(
            "restored state differs: {restored_map:?} != {expected:?}"
        ));
    }

    let failure_count = failures.len();
    let result = serde_json::json!({
        "direction": "lease-lock",
        "endpoint": option(args, "--endpoint")?,
        "namespace": namespace,
        "job": job,
        "acquired": failure_count == 0,
        "restored_entries": restored_map.len(),
        "failures": failures,
    });
    write_json(&out, &result)?;
    if failure_count != 0 {
        return Err(format!("lease-lock: {failure_count} failure(s); see {out}"));
    }
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(command) = args.first() else {
        return Err("usage: etcd_interop <rust-write|rust-verify|lease-lock> ...".to_string());
    };
    match command.as_str() {
        "rust-write" => rust_write(&args[1..]),
        "rust-verify" => rust_verify(&args[1..]),
        "lease-lock" => lease_lock(&args[1..]),
        other => Err(format!("unknown subcommand {other}")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("etcd_interop: {error}");
            ExitCode::FAILURE
        }
    }
}
