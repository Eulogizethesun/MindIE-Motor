// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Validator subset mirrored from `motor/common/utils/validators.py`.
//!
//! Only the pieces configuration loading consumes are ported (path/file
//! validators and the rank/device helpers); the Python class hierarchy is
//! flattened into a single value-based checker.

use std::fs;
use std::path::Path;

/// Python `MAX_SIZE` / `MIN_SIZE`.
pub const MAX_SIZE: u64 = 1024 * 1024;
/// Python `MIN_SIZE`.
pub const MIN_SIZE: u64 = 0;
/// Python `MIN_RANK_SIZE`.
pub const MIN_RANK_SIZE: i64 = 0;
/// Python `MAX_RANK_SIZE`.
pub const MAX_RANK_SIZE: i64 = 4095;
/// Python `MIN_DEVICE_NUM`.
pub const MIN_DEVICE_NUM: i64 = 1;
/// Python `MAX_DEVICE_NUM`.
pub const MAX_DEVICE_NUM: i64 = 4096;

/// Result of a validator chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Validation {
    valid: bool,
    message: Option<String>,
}

impl Validation {
    /// Whether every registered checker passed.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    /// First failing message, if any.
    #[must_use]
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }
}

/// `FileValidator` chain used by `EndpointConfig::validate`.
#[derive(Debug, Clone)]
pub struct FileValidator {
    value: String,
    valid: bool,
    message: Option<String>,
}

impl FileValidator {
    /// Register the Python constructor checks: `str` and `isfile`.
    #[must_use]
    pub fn new(value: &str) -> Self {
        let is_file = Path::new(value).is_file();
        Self {
            value: value.to_string(),
            valid: is_file,
            message: if is_file {
                None
            } else {
                Some("type is not file".to_string())
            },
        }
    }

    /// `check_not_soft_link`: realpath equals the original string.
    #[must_use]
    pub fn check_not_soft_link(mut self) -> Self {
        if self.valid {
            let real = fs::canonicalize(&self.value)
                .ok()
                .map(|path| path.to_string_lossy().into_owned());
            if real.as_deref() != Some(self.value.as_str()) {
                self.valid = false;
                self.message = Some(
                    "soft link or relative path should not be in the path parameter".to_string(),
                );
            }
        }
        self
    }

    /// `check_file_size`: `MIN_SIZE < size <= MAX_SIZE`.
    #[must_use]
    pub fn check_file_size(mut self) -> Self {
        if self.valid {
            let size = fs::metadata(&self.value).map_or(0, |meta| meta.len());
            if size == MIN_SIZE || size > MAX_SIZE {
                self.valid = false;
                self.message = Some("file size is invalid".to_string());
            }
        }
        self
    }

    /// Finalise the chain.
    #[must_use]
    pub fn check(self) -> Validation {
        Validation {
            valid: self.valid,
            message: self.message,
        }
    }
}

/// Python `RankSizeValidator` range check.
#[must_use]
pub fn rank_size_valid(value: i64) -> bool {
    (MIN_RANK_SIZE..=MAX_RANK_SIZE).contains(&value)
}

/// Python `RankSizeValidator` device-count check.
#[must_use]
pub fn device_num_valid(value: i64) -> bool {
    (MIN_DEVICE_NUM..=MAX_DEVICE_NUM).contains(&value)
}
