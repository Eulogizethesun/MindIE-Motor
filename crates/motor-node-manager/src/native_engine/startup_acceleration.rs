// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! vLLM startup acceleration
//! (`motor/node_manager/core/services/native_engine/startup_acceleration.py`).
//!
//! Translates Motor's startup-plan / graph-reuse settings into vLLM
//! environment variables and engine overrides, and preflights the cache root.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use motor_config::node_manager::VLLMStartupAccelerationConfig;
use motor_types::PDRole;

use super::models::NativeEngineError;
use super::ordered_json::OrderedJson;

/// Cache directory that holds startup-plan profiles.
pub const STARTUP_PLAN_DIRECTORY: &str = "startup_plan";
/// Profile file prefix inside [`STARTUP_PLAN_DIRECTORY`].
pub const STARTUP_PLAN_PATTERN: &str = "startup_plan_*.json";
/// Largest accepted startup-plan profile.
pub const MAX_STARTUP_PLAN_FILE_SIZE_BYTES: u64 = 1024 * 1024;

/// vLLM cache root environment variable.
pub const VLLM_CACHE_ROOT_ENV: &str = "VLLM_CACHE_ROOT";
/// Enables the startup plan.
pub const VLLM_ENABLE_STARTUP_PLAN_ENV: &str = "VLLM_ENABLE_STARTUP_PLAN";
/// vLLM compile cache switch.
pub const VLLM_DISABLE_COMPILE_CACHE_ENV: &str = "VLLM_DISABLE_COMPILE_CACHE";
const VLLM_CUDAGRAPH_MODE_FULL: &str = "FULL";
const VLLM_CUDAGRAPH_MODE_FULL_DECODE_ONLY: &str = "FULL_DECODE_ONLY";

/// Resolve Motor config → inherited environment → vLLM-compatible default.
///
/// # Errors
/// Returns a validation error for non-string, empty, relative or non-absolute
/// cache roots and when no home directory can be resolved.
pub fn resolve_vllm_cache_root(
    config: &VLLMStartupAccelerationConfig,
    base_environment: &BTreeMap<String, String>,
) -> Result<String, NativeEngineError> {
    let configured_root = config.cache_root.trim();
    let inherited_root = base_environment
        .get(VLLM_CACHE_ROOT_ENV)
        .map(|value| value.trim())
        .unwrap_or_default();
    if !configured_root.is_empty() {
        return normalize_cache_root(configured_root, "configured cache_root");
    }
    if !inherited_root.is_empty() {
        return normalize_cache_root(inherited_root, VLLM_CACHE_ROOT_ENV);
    }
    let xdg_cache_home = base_environment
        .get("XDG_CACHE_HOME")
        .map(|value| value.trim())
        .unwrap_or_default();
    if !xdg_cache_home.is_empty() {
        let root = expand_user(xdg_cache_home, base_environment)?.join("vllm");
        return normalize_cache_root(root.to_str().unwrap_or_default(), "vLLM default");
    }
    let home = base_environment
        .get("HOME")
        .map(|value| value.trim())
        .unwrap_or_default();
    let home_path = if home.is_empty() {
        home_directory()?
    } else {
        expand_user(home, base_environment)?
    };
    let root = home_path.join(".cache").join("vllm");
    normalize_cache_root(root.to_str().unwrap_or_default(), "vLLM default")
}

/// Translate Motor startup acceleration settings into vLLM env variables.
///
/// # Errors
/// Propagates cache-root resolution failures.
pub fn build_vllm_startup_environment(
    config: &VLLMStartupAccelerationConfig,
    base_environment: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, NativeEngineError> {
    if !config.enable_startup_plan && !config.enable_graph_reuse {
        return Ok(BTreeMap::new());
    }
    let mut environment = BTreeMap::new();
    environment.insert(
        VLLM_CACHE_ROOT_ENV.to_string(),
        resolve_vllm_cache_root(config, base_environment)?,
    );
    if config.enable_startup_plan {
        environment.insert(VLLM_ENABLE_STARTUP_PLAN_ENV.to_string(), "1".to_string());
    }
    if config.enable_graph_reuse {
        environment.insert(VLLM_DISABLE_COMPILE_CACHE_ENV.to_string(), "0".to_string());
    }
    Ok(environment)
}

/// vLLM/vLLM-Ascend engine overrides required for reusable full graphs.
#[must_use]
pub fn build_vllm_graph_reuse_engine_overrides(
    config: &VLLMStartupAccelerationConfig,
    role: PDRole,
) -> OrderedJson {
    if !config.enable_graph_reuse {
        return OrderedJson::empty_object();
    }
    let cudagraph_mode = if role == PDRole::Decode {
        VLLM_CUDAGRAPH_MODE_FULL_DECODE_ONLY
    } else {
        VLLM_CUDAGRAPH_MODE_FULL
    };
    OrderedJson::object(vec![
        ("enforce_eager".to_string(), OrderedJson::Bool(false)),
        (
            "compilation_config".to_string(),
            OrderedJson::object(vec![(
                "cudagraph_mode".to_string(),
                OrderedJson::String(cudagraph_mode.to_string()),
            )]),
        ),
        (
            "additional_config".to_string(),
            OrderedJson::object(vec![(
                "ascend_compilation_config".to_string(),
                OrderedJson::object(vec![(
                    "enable_npugraph_ex".to_string(),
                    OrderedJson::Bool(true),
                )]),
            )]),
        ),
    ])
}

/// Preflight the graph-reuse cache root (create/update permission surface).
///
/// # Errors
/// Returns a validation error when the root exists but is not a writable
/// directory, or when no existing ancestor is a real directory.
pub fn inspect_graph_reuse_cache_root(cache_root: &str) -> Result<(), NativeEngineError> {
    let root = normalize_path(cache_root)?;
    if root.exists() {
        return validate_directory(&root, "vLLM graph reuse cache root");
    }
    validate_creatable_root(&root, "vLLM graph reuse cache parent")
}

/// Inspect startup-plan profiles; returns `(candidates, readable, issues)`.
///
/// # Errors
/// Returns a validation error when the cache root exists but is not a real
/// directory, or when no existing ancestor is a real directory.
pub fn inspect_startup_plan_profiles(
    cache_root: &str,
) -> Result<(usize, usize, usize), NativeEngineError> {
    let root = normalize_path(cache_root)?;
    if !root.exists() {
        validate_creatable_root(&root, "StartPlan cache parent")?;
        return Ok((0, 0, 0));
    }
    validate_directory(&root, "StartPlan cache root")?;
    let plan_directory = root.join(STARTUP_PLAN_DIRECTORY);
    if !plan_directory.exists() {
        return Ok((0, 0, 0));
    }
    validate_directory(&plan_directory, "StartPlan directory")?;
    let mut candidates = Vec::new();
    let Ok(entries) = fs::read_dir(&plan_directory) else {
        return Ok((0, 0, 0));
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("startup_plan_") && name.ends_with(".json") {
            candidates.push(entry.path());
        }
    }
    candidates.sort();
    if candidates.is_empty() {
        return Ok((0, 0, 0));
    }
    let mut readable = 0;
    let mut issues = 0;
    for candidate in &candidates {
        if !is_readable_profile(candidate) {
            issues += 1;
        } else {
            readable += 1;
        }
    }
    Ok((candidates.len(), readable, issues))
}

fn is_readable_profile(path: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return false;
    }
    if metadata.len() == 0 || metadata.len() > MAX_STARTUP_PLAN_FILE_SIZE_BYTES {
        return false;
    }
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    matches!(
        serde_json::from_str::<serde_json::Value>(&text),
        Ok(serde_json::Value::Object(_))
    )
}

fn normalize_cache_root(cache_root: &str, source: &str) -> Result<String, NativeEngineError> {
    if cache_root.is_empty() {
        return Err(NativeEngineError::new(
            "cache_root must be a non-empty string",
        ));
    }
    let root = normalize_path(cache_root)?;
    if !root.is_absolute() {
        return Err(NativeEngineError::new(format!(
            "{source} must resolve to an absolute path: {cache_root}"
        )));
    }
    Ok(root.to_string_lossy().into_owned())
}

fn normalize_path(cache_root: &str) -> Result<PathBuf, NativeEngineError> {
    let root = PathBuf::from(expand_home_prefix(cache_root)?);
    if !root.is_absolute() {
        return Err(NativeEngineError::new(format!(
            "cache_root must resolve to an absolute path: {cache_root}"
        )));
    }
    Ok(root)
}

fn expand_home_prefix(path: &str) -> Result<String, NativeEngineError> {
    if path == "~" {
        return Ok(home_directory()?.to_string_lossy().into_owned());
    }
    if let Some(rest) = path.strip_prefix("~/") {
        let home = home_directory()?;
        return Ok(home.join(rest).to_string_lossy().into_owned());
    }
    Ok(path.to_string())
}

fn expand_user(
    path: &str,
    base_environment: &BTreeMap<String, String>,
) -> Result<PathBuf, NativeEngineError> {
    if path == "~" || path.starts_with("~/") {
        let home = base_environment
            .get("HOME")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home_directory().ok());
        let Some(home) = home else {
            return Err(NativeEngineError::new("could not determine home directory"));
        };
        if path == "~" {
            return Ok(home);
        }
        return Ok(home.join(&path[2..]));
    }
    Ok(PathBuf::from(path))
}

fn home_directory() -> Result<PathBuf, NativeEngineError> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| NativeEngineError::new("could not determine home directory"))
}

fn validate_creatable_root(root: &Path, label: &str) -> Result<(), NativeEngineError> {
    let mut parent = root.parent().map(Path::to_path_buf).unwrap_or_default();
    while !parent.exists() {
        let Some(next) = parent.parent().map(Path::to_path_buf) else {
            break;
        };
        if next == parent {
            break;
        }
        parent = next;
    }
    validate_directory(&parent, label)
}

fn validate_directory(path: &Path, label: &str) -> Result<(), NativeEngineError> {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return Err(NativeEngineError::new(format!(
            "{label} must be a real directory: {}",
            path.display()
        )));
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(NativeEngineError::new(format!(
            "{label} must be a real directory: {}",
            path.display()
        )));
    }
    Ok(())
}
