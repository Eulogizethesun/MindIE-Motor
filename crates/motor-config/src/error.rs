// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Configuration load/validation errors.
//!
//! Python raises `ValueError("Configuration validation failed:\n  - ...")`
//! after collecting every validation message; [`ConfigError`] keeps the same
//! text so callers (and the negative parity corpus) see identical categories.

use std::fmt;

/// Coarse rejection category used by the `config_negative` parity gate.
///
/// The mapping is symmetric between the Python reference generator and this
/// crate: both classify the message text they produced (see
/// `scripts/gen_config_golden.py::classify_message`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCategory {
    /// Wrong JSON/dataclass type for a field (`must be a number`, `got str`).
    Type,
    /// Numeric / port / window range violation.
    Range,
    /// Enum / literal outside the accepted set.
    Enum,
    /// Required section/key missing or empty.
    Missing,
    /// Anything else.
    Other,
}

impl ErrorCategory {
    /// Stable token used by the CLI and the frozen corpus.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Range => "range",
            Self::Enum => "enum",
            Self::Missing => "missing",
            Self::Other => "other",
        }
    }

    /// Classify a Python-compatible error message.
    pub fn classify(message: &str) -> Self {
        let lowered = message.to_ascii_lowercase();
        if lowered.contains("must be one of")
            || lowered.contains("invalid encryption algorithm")
            || lowered.contains("invalid scheduler type")
            || lowered.contains("must be 'simple' or 'olc'")
        {
            return Self::Enum;
        }
        if lowered.contains("must be a number")
            || lowered.contains("must be an integer")
            || lowered.contains("must be a bool")
            || lowered.contains("must be a boolean")
            || lowered.contains("must be a string")
            || lowered.contains("must be an object")
            || lowered.contains("must be an array")
            || lowered.contains("contains unsupported fields")
            || lowered.contains("must be a scalar")
            || lowered.contains("unsupported fields")
        {
            return Self::Type;
        }
        if lowered.contains("not found")
            || lowered.contains("is required")
            || lowered.contains("cannot be empty")
            || lowered.contains("must not be empty")
            || lowered.contains("no model directory")
            || lowered.contains("does not exist")
        {
            return Self::Missing;
        }
        if lowered.contains("must be greater than 0")
            || lowered.contains("must be positive")
            || lowered.contains("cannot be negative")
            || lowered.contains("must not be negative")
            || lowered.contains("must be in range")
            || lowered.contains("must be >= ")
            || lowered.contains("must be > ")
            || lowered.contains("must be <= ")
            || lowered.contains("must be in [")
            || lowered.contains("must be in (")
            || lowered.contains("must be greater than or equal")
            || lowered.contains("must contain")
            || lowered.contains("must be divisible")
            || lowered.contains("must bigger than")
        {
            return Self::Range;
        }
        Self::Other
    }
}

/// A configuration rejection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    /// Every validation message, in Python emission order.
    pub messages: Vec<String>,
    /// True when the error happened before validation (type/shape errors).
    pub parse_error: bool,
}

impl ConfigError {
    /// Build from collected validation messages.
    #[must_use]
    pub fn validation(messages: Vec<String>) -> Self {
        Self {
            messages,
            parse_error: false,
        }
    }

    /// Build from a single parse/type error.
    #[must_use]
    pub fn parse(message: impl Into<String>) -> Self {
        Self {
            messages: vec![message.into()],
            parse_error: true,
        }
    }

    /// Category derived from the first message (parse errors are `type`).
    #[must_use]
    pub fn category(&self) -> ErrorCategory {
        if self.parse_error {
            return ErrorCategory::Type;
        }
        self.messages
            .first()
            .map_or(ErrorCategory::Other, |message| {
                ErrorCategory::classify(message)
            })
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.parse_error {
            return formatter.write_str(&self.messages.join("\n"));
        }
        formatter.write_str("Configuration validation failed:\n")?;
        for message in &self.messages {
            formatter.write_str("  - ")?;
            formatter.write_str(message)?;
            formatter.write_str("\n")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

/// Result alias for config loads.
pub type ConfigResult<T> = Result<T, ConfigError>;
