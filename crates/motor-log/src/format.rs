// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `%`-style format template engine, lazy `%s` message expansion and the
//! formatter stack ported from `motor/common/logger/formatter.py` and
//! `logger.py`.
//!
//! Two distinct layers, matching Python:
//!
//! 1. **Message expansion** — `record.msg % record.args`, performed lazily at
//!    format time ([`format_message`]). No args means the message is literal,
//!    so a `%s` in a constant message is never consumed.
//! 2. **Template rendering** — `%(field)s` placeholders from
//!    `LoggingConfig.log_format` ([`Template`] / [`NewLineFormatter`]).
//!
//! Multi-line user messages are re-headed on every line; tracebacks appended
//! by `Formatter.format` are not part of the Rust record model, so only the
//! user-message path is reproduced (identical to the Python test expectations).

use std::fmt;

use crate::settings::LogLevel;

/// Default message template (mirrors `LoggingConfig.log_format`).
pub const DEFAULT_LOG_FORMAT: &str = "(%(processName)s pid=%(process)d) %(levelname)s %(asctime)s [%(name)s][%(fileinfo)s:%(lineno)d] %(message)s";
/// Default timestamp template (mirrors `LoggingConfig.log_date_format`).
pub const DEFAULT_DATE_FORMAT: &str = "%m-%d %H:%M:%S";
/// `[name][fileinfo:lineno]` block, colored as one unit by the ANSI formatter.
pub const LOCATION_FORMAT: &str = "[%(name)s][%(fileinfo)s:%(lineno)d]";

pub const ANSI_GREY: &str = "\x1b[90m";
pub const ANSI_RESET: &str = "\x1b[0m";
pub const ANSI_DEBUG: &str = "\x1b[37m";
pub const ANSI_INFO: &str = "\x1b[32m";
pub const ANSI_WARNING: &str = "\x1b[33m";
pub const ANSI_ERROR: &str = "\x1b[31m";
pub const ANSI_CRITICAL: &str = "\x1b[35m";

/// ANSI color for a level, mirroring `ColoredFormatter.COLORS`.
pub fn level_color(level: LogLevel) -> Option<&'static str> {
    match level {
        LogLevel::Debug => Some(ANSI_DEBUG),
        LogLevel::Info => Some(ANSI_INFO),
        LogLevel::Warning => Some(ANSI_WARNING),
        LogLevel::Error => Some(ANSI_ERROR),
        LogLevel::Critical => Some(ANSI_CRITICAL),
    }
}

/// One lazy `%s`/`%d`/`%r` argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgValue {
    Str(String),
    Int(i64),
}

impl From<&str> for ArgValue {
    fn from(value: &str) -> Self {
        Self::Str(value.to_string())
    }
}

impl From<String> for ArgValue {
    fn from(value: String) -> Self {
        Self::Str(value)
    }
}

impl From<i64> for ArgValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl ArgValue {
    fn display(&self) -> String {
        match self {
            Self::Str(value) => value.clone(),
            Self::Int(value) => value.to_string(),
        }
    }

    fn repr(&self) -> String {
        match self {
            Self::Str(value) => format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'")),
            Self::Int(value) => value.to_string(),
        }
    }
}

/// Formatting failures. All are hard errors: a malformed template is a
/// programming defect, not a runtime condition to swallow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatError {
    UnknownField(String),
    UnsupportedConversion(char),
    UnterminatedPlaceholder,
    TooFewArguments { expected: usize, found: usize },
    ExtraArguments { expected: usize, found: usize },
    TypeMismatch { field: String, spec: char },
    BadInteger,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownField(name) => write!(f, "unknown format field: {name}"),
            Self::UnsupportedConversion(spec) => {
                write!(f, "unsupported conversion: %{spec}")
            }
            Self::UnterminatedPlaceholder => write!(f, "unterminated format placeholder"),
            Self::TooFewArguments { expected, found } => {
                write!(
                    f,
                    "not enough arguments: expected {expected}, found {found}"
                )
            }
            Self::ExtraArguments { expected, found } => {
                write!(f, "too many arguments: expected {expected}, found {found}")
            }
            Self::TypeMismatch { field, spec } => {
                write!(f, "type mismatch for {field}: %{spec}")
            }
            Self::BadInteger => write!(f, "%d requires an integer argument"),
        }
    }
}

impl std::error::Error for FormatError {}

/// Expand a lazy message (`record.msg % args`). Empty args leave the message
/// untouched, which is what keeps constant `%s` text literal.
pub fn format_message(msg: &str, args: &[ArgValue]) -> Result<String, FormatError> {
    if args.is_empty() {
        return Ok(msg.to_string());
    }

    let mut out = String::with_capacity(msg.len());
    let mut index = 0usize;
    let mut chars = msg.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let Some(spec) = chars.next() else {
            return Err(FormatError::UnterminatedPlaceholder);
        };
        match spec {
            '%' => out.push('%'),
            's' | 'r' | 'd' => {
                let Some(arg) = args.get(index) else {
                    return Err(FormatError::TooFewArguments {
                        expected: index + 1,
                        found: args.len(),
                    });
                };
                index += 1;
                match spec {
                    's' => out.push_str(&arg.display()),
                    'r' => out.push_str(&arg.repr()),
                    _ => match arg {
                        ArgValue::Int(value) => out.push_str(&value.to_string()),
                        ArgValue::Str(_) => return Err(FormatError::BadInteger),
                    },
                }
            }
            other => return Err(FormatError::UnsupportedConversion(other)),
        }
    }

    if index != args.len() {
        return Err(FormatError::ExtraArguments {
            expected: index,
            found: args.len(),
        });
    }
    Ok(out)
}

/// A log record; fields map 1:1 onto the Python `LogRecord` attributes that
/// the frozen template may reference.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogRecord {
    pub name: String,
    pub level: LogLevel,
    pub pathname: String,
    pub filename: String,
    pub lineno: u32,
    pub msg: String,
    pub args: Vec<ArgValue>,
    pub process: u32,
    pub process_name: String,
    pub asctime: String,
    pub thread: u64,
    pub thread_name: String,
}

impl LogRecord {
    pub fn new(name: impl Into<String>, level: LogLevel, msg: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            level,
            msg: msg.into(),
            ..Self::default()
        }
    }

    /// Lazy message expansion (`record.getMessage()`).
    pub fn message(&self) -> Result<String, FormatError> {
        format_message(&self.msg, &self.args)
    }

    /// Attach lazy `%s` arguments.
    pub fn with_args(mut self, args: Vec<ArgValue>) -> Self {
        self.args = args;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    ProcessName,
    Process,
    LevelName,
    Asctime,
    Name,
    FileInfo,
    LineNo,
    Message,
    Filename,
    Pathname,
    Thread,
    ThreadName,
}

impl Field {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "processName" => Some(Self::ProcessName),
            "process" => Some(Self::Process),
            "levelname" => Some(Self::LevelName),
            "asctime" => Some(Self::Asctime),
            "name" => Some(Self::Name),
            "fileinfo" => Some(Self::FileInfo),
            "lineno" => Some(Self::LineNo),
            "message" => Some(Self::Message),
            "filename" => Some(Self::Filename),
            "pathname" => Some(Self::Pathname),
            "thread" => Some(Self::Thread),
            "threadName" => Some(Self::ThreadName),
            _ => None,
        }
    }

    fn accepts(self, spec: char) -> bool {
        match self {
            Self::Process | Self::LineNo | Self::Thread => spec == 'd',
            _ => spec == 's',
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::ProcessName => "processName",
            Self::Process => "process",
            Self::LevelName => "levelname",
            Self::Asctime => "asctime",
            Self::Name => "name",
            Self::FileInfo => "fileinfo",
            Self::LineNo => "lineno",
            Self::Message => "message",
            Self::Filename => "filename",
            Self::Pathname => "pathname",
            Self::Thread => "thread",
            Self::ThreadName => "threadName",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Literal(String),
    Field(Field),
}

/// Parsed `%(field)s` template. Parsing validates every placeholder against
/// the fixed field table so a typo fails at construction, not at log time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    raw: String,
    parts: Vec<Part>,
}

impl Template {
    pub fn parse(raw: &str) -> Result<Self, FormatError> {
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut chars = raw.chars().peekable();

        while let Some(ch) = chars.next() {
            if ch != '%' {
                literal.push(ch);
                continue;
            }
            let Some(next) = chars.peek().copied() else {
                return Err(FormatError::UnterminatedPlaceholder);
            };
            if next != '(' {
                return Err(FormatError::UnsupportedConversion(next));
            }
            chars.next();
            let mut name = String::new();
            let mut closed = false;
            for inner in chars.by_ref() {
                if inner == ')' {
                    closed = true;
                    break;
                }
                name.push(inner);
            }
            if !closed {
                return Err(FormatError::UnterminatedPlaceholder);
            }
            let Some(spec) = chars.next() else {
                return Err(FormatError::UnterminatedPlaceholder);
            };
            let Some(field) = Field::parse(&name) else {
                return Err(FormatError::UnknownField(name));
            };
            if !field.accepts(spec) {
                return Err(FormatError::TypeMismatch {
                    field: field.name().to_string(),
                    spec,
                });
            }
            if !literal.is_empty() {
                parts.push(Part::Literal(std::mem::take(&mut literal)));
            }
            parts.push(Part::Field(field));
        }
        if !literal.is_empty() {
            parts.push(Part::Literal(literal));
        }
        Ok(Self {
            raw: raw.to_string(),
            parts,
        })
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    fn render(
        &self,
        record: &LogRecord,
        fileinfo: &str,
        message: &str,
        color_level: bool,
    ) -> String {
        let mut out = String::with_capacity(self.raw.len() + message.len());
        for part in &self.parts {
            match part {
                Part::Literal(text) => out.push_str(text),
                Part::Field(field) => match field {
                    Field::ProcessName => out.push_str(&record.process_name),
                    Field::Process => out.push_str(&record.process.to_string()),
                    Field::LevelName => {
                        let name = record.level.as_str();
                        if color_level {
                            if let Some(color) = level_color(record.level) {
                                out.push_str(color);
                                out.push_str(name);
                                out.push_str(ANSI_RESET);
                            } else {
                                out.push_str(name);
                            }
                        } else {
                            out.push_str(name);
                        }
                    }
                    Field::Asctime => out.push_str(&record.asctime),
                    Field::Name => out.push_str(&record.name),
                    Field::FileInfo => out.push_str(fileinfo),
                    Field::LineNo => out.push_str(&record.lineno.to_string()),
                    Field::Message => out.push_str(message),
                    Field::Filename => out.push_str(&record.filename),
                    Field::Pathname => out.push_str(&record.pathname),
                    Field::Thread => out.push_str(&record.thread.to_string()),
                    Field::ThreadName => out.push_str(&record.thread_name),
                },
            }
        }
        out
    }
}

/// Everything that renders a record; [`MaxLengthFormatter`] wraps another one.
pub trait Formatter {
    fn format(&self, record: &LogRecord) -> Result<String, FormatError>;
}

/// Plain template formatter without multi-line re-heading (Python
/// `logging.Formatter`), used by passthrough sinks such as the merged-log
/// collector.
#[derive(Debug, Clone)]
pub struct PlainFormatter {
    template: Template,
}

impl PlainFormatter {
    pub fn new(raw: &str) -> Result<Self, FormatError> {
        Ok(Self {
            template: Template::parse(raw)?,
        })
    }
}

impl Formatter for PlainFormatter {
    fn format(&self, record: &LogRecord) -> Result<String, FormatError> {
        let message = record.message()?;
        Ok(self
            .template
            .render(record, &record.filename, &message, false))
    }
}

/// `NewLineFormatter`: sets `fileinfo`, renders the template, then re-heads
/// every line of a multi-line user message.
#[derive(Debug, Clone)]
pub struct NewLineFormatter {
    template: Template,
    use_relpath: bool,
    color_level: bool,
    motor_root: Option<String>,
}

impl NewLineFormatter {
    pub fn new(raw: &str) -> Result<Self, FormatError> {
        Self::build(raw, false, false, None)
    }

    pub fn with_relpath(raw: &str) -> Result<Self, FormatError> {
        Self::build(raw, true, false, None)
    }

    /// Rel-path mode with an explicit repository root; paths outside it fall
    /// back to the bare filename (Python `relative_to` failure).
    pub fn with_relpath_root(
        raw: &str,
        motor_root: impl Into<String>,
    ) -> Result<Self, FormatError> {
        Self::build(raw, true, false, Some(motor_root.into()))
    }

    /// ANSI formatter: grey `asctime`/location block, colored level name.
    pub fn colored(raw: &str) -> Result<Self, FormatError> {
        let mut template = raw.to_string();
        if !template.is_empty() {
            template = template.replace(
                "%(asctime)s",
                &format!("{ANSI_GREY}%(asctime)s{ANSI_RESET}"),
            );
            template = template.replace(
                LOCATION_FORMAT,
                &format!("{ANSI_GREY}{LOCATION_FORMAT}{ANSI_RESET}"),
            );
            template = template.replace(
                "[%(fileinfo)s:%(lineno)d]",
                &format!("{ANSI_GREY}[%(fileinfo)s:%(lineno)d]{ANSI_RESET}"),
            );
        }
        Self::build(&template, false, true, None)
    }

    fn build(
        raw: &str,
        use_relpath: bool,
        color_level: bool,
        motor_root: Option<String>,
    ) -> Result<Self, FormatError> {
        Ok(Self {
            template: Template::parse(raw)?,
            use_relpath,
            color_level,
            motor_root,
        })
    }

    fn fileinfo(&self, record: &LogRecord) -> String {
        fileinfo_for(
            Some(&record.pathname),
            &record.filename,
            self.motor_root.as_deref(),
            self.use_relpath,
        )
    }
}

impl Formatter for NewLineFormatter {
    fn format(&self, record: &LogRecord) -> Result<String, FormatError> {
        let message = record.message()?;
        let fileinfo = self.fileinfo(record);
        let mut out = self
            .template
            .render(record, &fileinfo, &message, self.color_level);
        if !message.is_empty() && message.contains('\n') {
            if let Some((header, suffix)) = out.split_once(message.as_str()) {
                let expanded = message.replace('\n', &format!("\r\n{header}"));
                out = format!("{header}{expanded}{suffix}");
            }
        }
        Ok(out)
    }
}

/// Wrap a formatter and cap formatted output length. Records within
/// `max_length` keep their newlines; oversized records are collapsed to a
/// single physical line before truncation (Python `MaxLengthFormatter`).
#[derive(Debug, Clone)]
pub struct MaxLengthFormatter<F> {
    inner: F,
    max_length: usize,
}

impl<F> MaxLengthFormatter<F> {
    pub fn new(inner: F, max_length: usize) -> Self {
        Self { inner, max_length }
    }

    pub fn max_length(&self) -> usize {
        self.max_length
    }
}

impl<F: Formatter> Formatter for MaxLengthFormatter<F> {
    fn format(&self, record: &LogRecord) -> Result<String, FormatError> {
        let formatted = self.inner.format(record)?;
        if formatted.chars().count() <= self.max_length {
            return Ok(formatted);
        }
        let collapsed = collapse_for_single_line(&formatted);
        if collapsed.chars().count() <= self.max_length {
            return Ok(collapsed);
        }
        let mut truncated: String = collapsed.chars().take(self.max_length).collect();
        truncated.push_str("...");
        Ok(truncated)
    }
}

/// Collapse all line-break flavors to a single space (order matters: CRLF
/// first, then LF, then bare CR).
pub fn collapse_for_single_line(msg: &str) -> String {
    msg.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

/// Python `_shrink_path`: drop the leading `motor` segment, keep the first
/// segment, and elide the middle when more than two segments remain.
pub fn shrink_path(path: &str) -> String {
    let mut parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if parts.first() == Some(&"motor") {
        parts.remove(0);
    }
    let mut out: Vec<&str> = Vec::new();
    if let Some(first) = parts.first().copied() {
        out.push(first);
        parts.remove(0);
    }
    if parts.len() > 2 {
        out.push("...");
        out.extend_from_slice(&parts[parts.len() - 2..]);
    } else {
        out.extend_from_slice(&parts);
    }
    out.join("/")
}

/// Compute the `fileinfo` value. In rel-path mode a pathname under
/// `motor_root` is trimmed to a repo-relative `motor/...` path; any failure
/// falls back to the bare filename, matching Python's `except Exception`.
pub fn fileinfo_for(
    pathname: Option<&str>,
    filename: &str,
    motor_root: Option<&str>,
    use_relpath: bool,
) -> String {
    if !use_relpath {
        return filename.to_string();
    }
    let Some(pathname) = pathname else {
        return shrink_path(filename);
    };
    let Some(root) = motor_root else {
        // No root: a relative pathname is assumed repo-relative; an absolute
        // path outside a known root falls back to the filename.
        if pathname.starts_with('/') || pathname.is_empty() {
            return filename.to_string();
        }
        return shrink_path(pathname);
    };
    let root = root.trim_end_matches('/');
    let relative = match pathname.strip_prefix(root) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => rest.trim_start_matches('/'),
        _ => return filename.to_string(),
    };
    if relative.is_empty() {
        return filename.to_string();
    }
    shrink_path(relative)
}

/// Python `_use_color`: `NO_COLOR` wins, then `MOTOR_LOGGING_COLOR`, then TTY.
pub fn should_use_color(no_color: bool, motor_logging_color: Option<&str>, is_tty: bool) -> bool {
    if no_color {
        return false;
    }
    match motor_logging_color {
        Some("0") => false,
        Some("1") => true,
        _ => is_tty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_rejects_unknown_field() {
        assert_eq!(
            Template::parse("%(bogus)s").unwrap_err(),
            FormatError::UnknownField("bogus".to_string())
        );
    }

    #[test]
    fn template_rejects_wrong_spec() {
        assert_eq!(
            Template::parse("%(process)s").unwrap_err(),
            FormatError::TypeMismatch {
                field: "process".to_string(),
                spec: 's'
            }
        );
    }

    #[test]
    fn lazy_message_without_args_is_literal() {
        assert_eq!(format_message("%s", &[]).unwrap(), "%s");
    }

    #[test]
    fn repr_escapes_quotes() {
        assert_eq!(
            format_message("%r", &[ArgValue::from("a'b")]).unwrap(),
            "'a\\'b'"
        );
    }
}
