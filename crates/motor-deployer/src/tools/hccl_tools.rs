// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Ranktable generation (`examples/deployer/startup/hccl_tools.py`).
//!
//! The Python reference shells out to CANN (`lspci`, `hccn_tool`, `npu-smi`)
//! and assembles `ranktable.json`. The port keeps the command contract and the
//! exact JSON shape; command execution is behind [`CommandRunner`] so the
//! assembly is testable without NPU hardware.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use crate::json::JsonValue;

const SERVER_LIST: &str = "server_list";
const MAX_RETRIES: usize = 10;
const RETRY_INTERVAL: Duration = Duration::from_secs(3);

/// External command execution seam.
pub trait CommandRunner {
    /// Run `program args...` and return stdout.
    ///
    /// # Errors
    /// Returns the reference-style failure detail for a non-zero exit.
    fn run(&self, program: &str, args: &[String]) -> Result<String, String>;
}

/// Production runner (`subprocess.run(..., check=False)`).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&self, program: &str, args: &[String]) -> Result<String, String> {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .map_err(|error| format!("{program}: {error}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if stderr.is_empty() { stdout } else { stderr };
            return Err(format!(
                "'{program} {}' failed: {}",
                args.join(" "),
                if detail.is_empty() {
                    format!("exit code {}", output.status.code().unwrap_or(-1))
                } else {
                    detail
                }
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// Detected hardware class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hardware {
    /// `d802`.
    A2,
    /// `d803`.
    A3,
}

/// Parse `lspci` output.
///
/// # Errors
/// Returns the Python `unknown hardware type!` message.
pub fn hardware_from_lspci(output: &str) -> Result<Hardware, String> {
    if output.contains("d802") {
        Ok(Hardware::A2)
    } else if output.contains("d803") {
        Ok(Hardware::A3)
    } else {
        Err("unknown hardware type!".to_string())
    }
}

/// Visible device ids from `/dev/davinci*` and `ASCEND_*_VISIBLE_DEVICES`.
///
/// # Errors
/// Returns the reference message when an explicitly requested device is
/// missing from the container.
pub fn visible_devices(
    device_dir: &Path,
    env: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    let mut device_ids = Vec::new();
    if let Ok(entries) = std::fs::read_dir(device_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(rest) = name.strip_prefix("davinci") {
                if !rest.is_empty() && rest.chars().all(|character| character.is_ascii_digit()) {
                    device_ids.push(rest.to_string());
                }
            }
        }
    }
    if device_ids.is_empty() {
        return Ok(Vec::new());
    }
    let limited = env
        .get("ASCEND_RT_VISIBLE_DEVICES")
        .or_else(|| env.get("ASCEND_VISIBLE_DEVICES"))
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if limited.is_empty() {
        device_ids.sort();
        return Ok(device_ids);
    }
    let present: std::collections::BTreeSet<&String> = device_ids.iter().collect();
    let missing = limited
        .iter()
        .filter(|device| !present.contains(device))
        .cloned()
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(format!(
            "ASCEND_RT_VISIBLE_DEVICES requests {} but those /dev/davinci nodes are not in this container.",
            missing.join(",")
        ));
    }
    Ok(limited)
}

fn retry_command(
    runner: &dyn CommandRunner,
    program: &str,
    args: &[String],
) -> Result<String, String> {
    let mut last = String::new();
    for attempt in 0..MAX_RETRIES {
        match runner.run(program, args) {
            Ok(output) if !output.trim().is_empty() => return Ok(output),
            Ok(_) => last = "empty result".to_string(),
            Err(error) => last = error,
        }
        if attempt + 1 < MAX_RETRIES {
            std::thread::sleep(RETRY_INTERVAL);
        }
    }
    Err(format!(
        "Command failed after {MAX_RETRIES} attempts: {program} {args:?} ({last})"
    ))
}

fn parse_kv_line(output: &str, device_id: &str, label: &str) -> Result<String, String> {
    let line = output.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return Err(format!(
            "Device {device_id}: {label} command returned no output"
        ));
    }
    let Some((_, value)) = line.split_once(':') else {
        return Err(format!(
            "Device {device_id}: {label} output has unexpected format: {line:?}"
        ));
    };
    Ok(value.trim().to_string())
}

/// Generate `hccl.json` with a hardware runner.
///
/// # Errors
/// Returns any command/format failure; the caller exits non-zero.
pub fn generate(
    hccl_path: &str,
    env: &BTreeMap<String, String>,
    device_ids: &[String],
    hardware: Hardware,
    runner: &dyn CommandRunner,
) -> Result<(), String> {
    let mut device_ips = BTreeMap::new();
    for device_id in device_ids {
        let output = retry_command(
            runner,
            "hccn_tool",
            &[
                "-i".to_string(),
                device_id.clone(),
                "-ip".to_string(),
                "-g".to_string(),
            ],
        )?;
        device_ips.insert(
            device_id.clone(),
            parse_kv_line(&output, device_id, "device IP")?,
        );
    }
    let mut device_sdids = BTreeMap::new();
    if hardware == Hardware::A3 {
        for device_id in device_ids {
            let Ok(id) = device_id.parse::<u32>() else {
                return Err(format!("Device {device_id}: invalid device id"));
            };
            let output = retry_command(
                runner,
                "npu-smi",
                &[
                    "info".to_string(),
                    "-t".to_string(),
                    "spod-info".to_string(),
                    "-i".to_string(),
                    (id / 2).to_string(),
                    "-c".to_string(),
                    (id % 2).to_string(),
                ],
            )?;
            device_sdids.insert(
                device_id.clone(),
                parse_kv_line(&output, device_id, "super device ID")?,
            );
        }
    }
    let host_ip = env.get("HOST_IP").map_or("127.0.0.1", String::as_str);
    let pod_ip = env.get("POD_IP").map_or("127.0.0.1", String::as_str);
    let mut devices = Vec::new();
    for (rank_id, device_id) in device_ids.iter().enumerate() {
        let mut info = vec![
            ("device_id".to_string(), JsonValue::Str(device_id.clone())),
            (
                "device_ip".to_string(),
                JsonValue::Str(device_ips.get(device_id).cloned().unwrap_or_default()),
            ),
            ("rank_id".to_string(), JsonValue::Str(rank_id.to_string())),
        ];
        if hardware == Hardware::A3 {
            info.push((
                "super_device_id".to_string(),
                JsonValue::Str(device_sdids.get(device_id).cloned().unwrap_or_default()),
            ));
        }
        devices.push(JsonValue::Object(info));
    }
    let mut table = vec![
        ("version".to_string(), JsonValue::Str("1.0".to_string())),
        ("server_count".to_string(), JsonValue::Str("1".to_string())),
        (SERVER_LIST.to_string(), JsonValue::Array(Vec::new())),
    ];
    let server = JsonValue::Object(vec![
        ("server_id".to_string(), JsonValue::Str(host_ip.to_string())),
        (
            "container_ip".to_string(),
            JsonValue::Str(pod_ip.to_string()),
        ),
        ("device".to_string(), JsonValue::Array(devices)),
    ]);
    if let Some((_, JsonValue::Array(servers))) =
        table.iter_mut().find(|(name, _)| name == SERVER_LIST)
    {
        servers.push(server);
    }
    if hardware == Hardware::A3 {
        table.push((
            "super_pod_list".to_string(),
            JsonValue::Array(vec![JsonValue::Object(vec![
                ("super_pod_id".to_string(), JsonValue::Str("0".to_string())),
                (
                    SERVER_LIST.to_string(),
                    JsonValue::Array(vec![JsonValue::Object(vec![(
                        "server_id".to_string(),
                        JsonValue::Str(host_ip.to_string()),
                    )])]),
                ),
            ])]),
        ));
    }
    table.push((
        "status".to_string(),
        JsonValue::Str("completed".to_string()),
    ));
    let document = JsonValue::Object(table);
    if let Some(parent) = Path::new(hccl_path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
    }
    std::fs::write(hccl_path, document.to_pretty_n(4)).map_err(|error| error.to_string())
}

/// Full reference flow: detect hardware, enumerate devices, generate the table.
///
/// # Errors
/// Returns any detection/command failure.
pub fn run(
    hccl_path: &str,
    env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> Result<(), String> {
    let devices = visible_devices(Path::new("/dev"), env)?;
    if devices.is_empty() {
        return Err("no visible /dev/davinci device".to_string());
    }
    let lspci = runner.run("lspci", &[])?;
    let hardware = hardware_from_lspci(&lspci)?;
    generate(hccl_path, env, &devices, hardware, runner)
}
