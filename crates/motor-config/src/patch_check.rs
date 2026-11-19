// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Safe path checks mirrored from `motor/common/utils/patch_check.py`.
//!
//! `safe_open` is what `NodeManagerConfig::from_json` uses, so the checks it
//! performs (name length/characters, soft link, existence, owner/group) are
//! part of the parity environment.

use std::fs;
use std::path::Path;

/// Path checks mirroring Python `PathCheck`.
pub struct PathCheck;

impl PathCheck {
    /// All checks in Python `check_path_full` order (mode check omitted).
    #[must_use]
    pub fn check_path_full(path: &str, is_support_root: bool) -> bool {
        Self::check_name_valid(path)
            && Self::check_soft_link(path)
            && Self::check_exists(path)
            && Self::check_owner_group(path, is_support_root)
    }

    /// `check_exists`.
    #[must_use]
    pub fn check_exists(path: &str) -> bool {
        Path::new(path).exists()
    }

    /// `check_soft_link` (normalized path).
    #[must_use]
    pub fn check_soft_link(path: &str) -> bool {
        let normalized = normalize_path(path);
        fs::symlink_metadata(&normalized).map_or(true, |meta| !meta.file_type().is_symlink())
    }

    /// `check_name_valid`: non-empty, <= 2048 chars, only `[0-9A-Za-z_./-]`.
    #[must_use]
    pub fn check_name_valid(path: &str) -> bool {
        if path.is_empty() || path.chars().count() > 2048 {
            return false;
        }
        path.chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '/' | '-'))
    }

    /// `check_owner_group`: owner+group match the process, or root-owned.
    ///
    /// Ownership is only meaningful on Unix; on Windows the node-manager
    /// loader is not the gate platform, so this returns true.
    #[cfg(unix)]
    #[must_use]
    pub fn check_owner_group(path: &str, is_support_root: bool) -> bool {
        use std::os::unix::fs::MetadataExt;
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        let (uid, gid) = current_uid_gid();
        let owner_match = meta.uid() == uid && meta.gid() == gid;
        let root_owned = meta.uid() == 0 && meta.gid() == 0;
        owner_match || (is_support_root && root_owned)
    }

    /// Non-Unix fallback: ownership checks are not applicable.
    #[cfg(not(unix))]
    #[must_use]
    pub fn check_owner_group(_path: &str, _is_support_root: bool) -> bool {
        true
    }
}

/// Read the effective uid/gid from `/proc/self/status` (Linux gate machine).
///
/// `os.getuid()`/`os.getgid()` are real ids; in the containerized gate both
/// real and effective ids are identical. Falling back to `(0, 0)` keeps the
/// root-owned branch of `check_owner_group` working.
#[cfg(unix)]
fn current_uid_gid() -> (u32, u32) {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return (0, 0);
    };
    let mut uid = 0;
    let mut gid = 0;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            if let Some(first) = rest.split_whitespace().next() {
                uid = first.parse().unwrap_or(0);
            }
        } else if let Some(rest) = line.strip_prefix("Gid:") {
            if let Some(first) = rest.split_whitespace().next() {
                gid = first.parse().unwrap_or(0);
            }
        }
    }
    (uid, gid)
}

fn normalize_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let absolute = path.starts_with('/');
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// `safe_open`: validate the path, then read the file as UTF-8.
///
/// # Errors
/// Returns the Python-compatible message when a path check fails or the file
/// cannot be read.
pub fn safe_read_to_string(path: &str) -> Result<String, String> {
    if !PathCheck::check_path_full(path, true) {
        return Err(format!("Failed to open file {path}"));
    }
    fs::read_to_string(normalize_path(path)).map_err(|_| format!("Failed to open file {path}"))
}
