// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Kubernetes Pod hooks and startup-script rules (PLAN §p20 细节).
//!
//! The YAML templates are the deployment contract: kubelet invokes exactly
//! the argv produced here. Keeping the builders in Rust lets the batch-A gate
//! compare the shipped templates against the same constants instead of two
//! independent string copies.

use std::fs;
use std::path::Path;

/// Probe script inside the ConfigMap.
pub const PROBE_SH: &str = "$CONFIGMAP_PATH/probe.sh";
/// PreStop script inside the ConfigMap.
pub const PRESTOP_SH: &str = "$CONFIGMAP_PATH/prestop.sh";
/// Valid probe types.
pub const PROBE_TYPES: [&str; 3] = ["startup", "readiness", "liveness"];

/// kubelet exec hook for `probe.sh <probe_type>`.
///
/// # Panics
/// Panics for an unknown probe type; templates are compile-time constants and
/// a typo must fail the gate, not silently ship.
#[must_use]
pub fn probe_hook(probe_type: &str) -> Vec<String> {
    assert!(
        PROBE_TYPES.contains(&probe_type),
        "unknown probe type: {probe_type}"
    );
    vec![
        "bash".to_string(),
        "-c".to_string(),
        format!("{PROBE_SH} {probe_type}"),
    ]
}

/// kubelet lifecycle `preStop` hook for `prestop.sh`.
#[must_use]
pub fn prestop_hook() -> Vec<String> {
    vec!["bash".to_string(), "-c".to_string(), PRESTOP_SH.to_string()]
}

/// Result of scanning the shipped templates and role scripts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HookAudit {
    /// `probe.sh <type>` command lines.
    pub probe_hooks: usize,
    /// `prestop.sh` command lines.
    pub prestop_hooks: usize,
    /// `python -m motor.*` lines in role scripts / templates.
    pub python_motor_refs: usize,
    /// `probe.py` / `prestop.py` references in startup scripts.
    pub python_probe_refs: usize,
    /// `ccae_reporter` references without an `ENABLE_CCAE_REPORTER` guard.
    pub unguarded_ccae: usize,
}

/// Scan `examples/deployer/yaml_template` and `examples/deployer/startup`.
///
/// # Errors
/// Returns a message naming the offending file/line; the caller prints it and
/// fails the gate.
pub fn audit(startup_dir: &Path, template_dir: &Path) -> Result<HookAudit, String> {
    let mut audit = HookAudit::default();
    for entry in fs::read_dir(template_dir).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("yaml") {
            continue;
        }
        let text = fs::read_to_string(&path).map_err(|error| error.to_string())?;
        for (number, line) in text.lines().enumerate() {
            let location = format!("{}:{}", path.display(), number + 1);
            if line.contains("probe.sh") {
                audit.probe_hooks += 1;
                let valid = PROBE_TYPES
                    .iter()
                    .any(|probe_type| line.contains(&format!("probe.sh {probe_type}")));
                if !valid {
                    return Err(format!("{location}: probe.sh without a probe type"));
                }
            }
            if line.contains("prestop.sh") {
                audit.prestop_hooks += 1;
            }
            if contains_python_motor(line) {
                return Err(format!("{location}: direct Python Motor entry"));
            }
            if line.contains("probe.py") || line.contains("prestop.py") {
                audit.python_probe_refs += 1;
            }
        }
    }
    for entry in walk(startup_dir)? {
        let path = entry;
        let text = fs::read_to_string(&path).map_err(|error| error.to_string())?;
        let lines: Vec<&str> = text.lines().collect();
        for (number, line) in lines.iter().enumerate() {
            if contains_python_motor(line) {
                return Err(format!(
                    "{}:{}: direct Python Motor entry",
                    path.display(),
                    number + 1
                ));
            }
            if line.contains("ccae_reporter.run") || line.contains("-m ccae_reporter") {
                // The p22 grep gate requires every ccae start to sit inside
                // an explicit opt-in guard; a bare line would make cutover
                // impossible. Look at the three preceding lines for the guard.
                let start = number.saturating_sub(3);
                let guarded = lines[start..=number]
                    .iter()
                    .any(|candidate| candidate.contains("ENABLE_CCAE_REPORTER"));
                if !guarded {
                    audit.unguarded_ccae += 1;
                }
            }
        }
    }
    if audit.unguarded_ccae > 0 {
        return Err(format!(
            "{} unguarded ccae_reporter start(s); use ENABLE_CCAE_REPORTER",
            audit.unguarded_ccae
        ));
    }
    Ok(audit)
}

fn walk(root: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        if !directory.exists() {
            continue;
        }
        for entry in fs::read_dir(&directory).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().and_then(|value| value.to_str()) != Some("__pycache__") {
                    stack.push(path);
                }
            } else if matches!(
                path.extension().and_then(|value| value.to_str()),
                Some("sh" | "yaml" | "tpl")
            ) {
                files.push(path);
            }
        }
    }
    Ok(files)
}

fn contains_python_motor(line: &str) -> bool {
    let mut rest = line;
    while let Some(index) = rest.find("python") {
        rest = &rest[index + "python".len()..];
        let trimmed = rest
            .trim_start_matches(|character: char| character.is_ascii_digit() || character == '.')
            .trim_start();
        if let Some(after) = trimmed.strip_prefix("-m") {
            if after.trim_start().starts_with("motor.") {
                return true;
            }
        }
        if trimmed.starts_with("motor.") {
            return true;
        }
    }
    false
}
