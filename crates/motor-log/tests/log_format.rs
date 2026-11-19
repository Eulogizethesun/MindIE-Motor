// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test log_format`: the template engine, lazy `%s` expansion, multi-line
//! alignment and the max-length wrapper, frozen against the Python test suite
//! (`tests/common/logger/test_logger.py`) and `LoggingConfig` defaults.

use std::collections::BTreeMap;

use motor_log::{
    collapse_for_single_line, fileinfo_for, format_message, resolve_level, should_use_color,
    shrink_path, ArgValue, FormatError, Formatter, LogLevel, LogRecord, LogSettings,
    MaxLengthFormatter, NewLineFormatter, PlainFormatter, DEFAULT_DATE_FORMAT, DEFAULT_LOG_FORMAT,
    LOCATION_FORMAT, PYTHON_LOG_FORMAT,
};

fn sample_record() -> LogRecord {
    let mut record = LogRecord::new(
        "node_manager",
        LogLevel::Info,
        "successfully parsed vllm engine configuration",
    );
    record.pathname = "/app/motor/node_manager/main.py".to_string();
    record.filename = "main.py".to_string();
    record.lineno = 31;
    record.process_name = "MainProcess".to_string();
    record.process = 412;
    record.asctime = "04-05 19:34:38".to_string();
    record
}

#[test]
fn defaults_match_python_logging_config() {
    let settings = LogSettings::default();
    assert_eq!(settings.log_level, "INFO");
    assert_eq!(settings.log_max_line_length, 8192);
    assert_eq!(settings.log_format, PYTHON_LOG_FORMAT);
    assert_eq!(settings.log_date_format, "%m-%d %H:%M:%S");
    assert_eq!(settings.host_log_dir, "/root/ascend/log");
    assert_eq!(settings.log_rotation_size_mb, 20);
    assert_eq!(settings.log_rotation_count, 10);
    assert!(!settings.log_compress);
    assert_eq!(settings.log_compress_level, 6);
    assert_eq!(settings.log_max_total_size_mb, 200);
    assert_eq!(settings.log_cleanup_interval, 1800);
    assert!(settings.log_collector_enabled);
    assert_eq!(
        settings
            .third_party_log_levels
            .as_ref()
            .and_then(|map| map.get("default")),
        Some(&"WARNING".to_string())
    );
    assert_eq!(DEFAULT_LOG_FORMAT, PYTHON_LOG_FORMAT);
    assert_eq!(DEFAULT_DATE_FORMAT, "%m-%d %H:%M:%S");
    assert_eq!(LOCATION_FORMAT, "[%(name)s][%(fileinfo)s:%(lineno)d]");
    assert!(settings
        .log_format
        .contains("%(processName)s pid=%(process)d)"));
    assert!(settings.log_format.contains(LOCATION_FORMAT));
}

#[test]
fn new_line_formatter_matches_python_output() {
    let formatter = NewLineFormatter::new(DEFAULT_LOG_FORMAT).expect("default template");
    let output = formatter.format(&sample_record()).expect("format");
    assert!(output.starts_with("(MainProcess pid=412) INFO "));
    assert!(output.contains("[node_manager][main.py:31]"));
    assert!(output.ends_with("successfully parsed vllm engine configuration"));
}

#[test]
fn colored_formatter_adds_ansi() {
    let formatter = NewLineFormatter::colored(DEFAULT_LOG_FORMAT).expect("colored template");
    let output = formatter.format(&sample_record()).expect("format");
    assert!(output.contains("\x1b[32mINFO\x1b[0m"));
    assert!(output.contains("\x1b[90m"));
    assert!(output.contains("\x1b[0m"));
}

#[test]
fn multiline_message_gets_headers_on_every_line() {
    let formatter = NewLineFormatter::new(DEFAULT_LOG_FORMAT).expect("default template");
    let mut record = sample_record();
    record.msg = "line one\nline two".to_string();
    let output = formatter.format(&record).expect("format");
    assert_eq!(output.matches("INFO").count(), 2);
    assert!(output.contains("line one"));
    assert!(output.contains("line two"));
    assert_eq!(output.matches("[node_manager][main.py:31]").count(), 2);
}

#[test]
fn template_without_message_placeholder_ignores_message() {
    let formatter = NewLineFormatter::new("%(levelname)s").expect("template");
    let mut record = sample_record();
    record.msg = "line1\nline2".to_string();
    assert_eq!(formatter.format(&record).expect("format"), "INFO");
}

#[test]
fn max_length_keeps_newlines_under_limit() {
    let inner = NewLineFormatter::new(DEFAULT_LOG_FORMAT).expect("default template");
    let formatter = MaxLengthFormatter::new(inner, 8192);
    let mut record = sample_record();
    record.msg = "proxy failed\nretrying".to_string();
    let output = formatter.format(&record).expect("format");
    assert!(output.contains('\n'));
    assert!(output.contains("retrying"));
}

#[test]
fn max_length_collapses_before_truncating() {
    let inner = PlainFormatter::new("%(message)s").expect("template");
    let formatter = MaxLengthFormatter::new(inner, 20);
    let mut record = sample_record();
    record.msg = format!("line1\nline2\n{}", "x".repeat(100));
    let output = formatter.format(&record).expect("format");
    assert!(!output.contains('\n'));
    assert!(!output.contains("\\n"));
    assert!(output.ends_with("..."));
    assert_eq!(output.chars().count(), 20 + 3);
    assert!(output.starts_with("line1 line2 "));
}

#[test]
fn max_length_returns_collapsed_text_when_it_fits() {
    let inner = PlainFormatter::new("%(message)s").expect("template");
    let formatter = MaxLengthFormatter::new(inner, 11);
    let mut record = sample_record();
    record.msg = "12345\r\n67890".to_string();
    let output = formatter.format(&record).expect("format");
    assert_eq!(output, "12345 67890");
    assert!(!output.ends_with("..."));
}

#[test]
fn collapse_replaces_all_line_break_flavors() {
    assert_eq!(collapse_for_single_line("a\r\nb\nc\rd"), "a b c d");
}

#[test]
fn lazy_percent_s_is_only_expanded_at_format_time() {
    assert_eq!(
        format_message("prefix %s", &[ArgValue::from("plain ascii message")]).unwrap(),
        "prefix plain ascii message"
    );
    assert_eq!(
        format_message("prefix %s", &[ArgValue::from("中文日志消息")]).unwrap(),
        "prefix 中文日志消息"
    );
    assert_eq!(format_message("%s literal", &[]).unwrap(), "%s literal");
    assert_eq!(format_message("%d%%", &[ArgValue::Int(7)]).unwrap(), "7%");
    assert_eq!(
        format_message("%s %s", &[ArgValue::from("a")]).unwrap_err(),
        FormatError::TooFewArguments {
            expected: 2,
            found: 1
        }
    );
    assert_eq!(
        format_message("%s", &[ArgValue::from("a"), ArgValue::from("b")]).unwrap_err(),
        FormatError::ExtraArguments {
            expected: 1,
            found: 2
        }
    );
    assert_eq!(
        format_message("%d", &[ArgValue::from("a")]).unwrap_err(),
        FormatError::BadInteger
    );
}

#[test]
fn custom_template_is_configurable() {
    let formatter = NewLineFormatter::new("%(levelname)s %(message)s").expect("template");
    let output = formatter
        .format(
            &LogRecord::new("bucket", LogLevel::Warning, "hello %s")
                .with_args(vec![ArgValue::from("world")]),
        )
        .expect("format");
    assert_eq!(output, "WARNING hello world");
}

#[test]
fn relpath_mode_shrinks_motor_paths() {
    assert_eq!(shrink_path("motor/main.py"), "main.py");
    assert_eq!(
        shrink_path("motor/coordinator/router/dispatch.py"),
        "coordinator/router/dispatch.py"
    );
    assert_eq!(shrink_path("motor/a/b/c/d.py"), "a/.../c/d.py");
    assert_eq!(
        fileinfo_for(
            Some("/app/motor/coordinator/router/dispatch.py"),
            "dispatch.py",
            Some("/app"),
            true
        ),
        "coordinator/router/dispatch.py"
    );
    // Outside the motor root Python falls back to the bare filename.
    assert_eq!(
        fileinfo_for(
            Some("/usr/lib/python/site.py"),
            "site.py",
            Some("/app"),
            true
        ),
        "site.py"
    );
    // Non-relpath mode always uses the filename.
    assert_eq!(
        fileinfo_for(Some("/app/motor/main.py"), "main.py", Some("/app"), false),
        "main.py"
    );
}

#[test]
fn relpath_formatter_uses_shrunken_fileinfo() {
    let formatter =
        NewLineFormatter::with_relpath_root(DEFAULT_LOG_FORMAT, "/app").expect("template");
    let mut record = sample_record();
    record.pathname = "/app/motor/coordinator/router/dispatch.py".to_string();
    record.filename = "dispatch.py".to_string();
    record.lineno = 209;
    let output = formatter.format(&record).expect("format");
    assert!(output.contains("[coordinator/router/dispatch.py:209]"));
}

#[test]
fn color_selection_precedence() {
    assert!(!should_use_color(true, Some("1"), true));
    assert!(!should_use_color(false, Some("0"), true));
    assert!(should_use_color(false, Some("1"), false));
    assert!(should_use_color(false, None, true));
    assert!(!should_use_color(false, None, false));
}

#[test]
fn level_resolution_supports_aliases_and_warns_on_unknown() {
    assert_eq!(resolve_level("debug").0, LogLevel::Debug);
    assert_eq!(resolve_level("WARN").0, LogLevel::Warning);
    assert_eq!(resolve_level("FATAL").0, LogLevel::Critical);
    let (level, warning) = resolve_level("TRACE");
    assert_eq!(level, LogLevel::Warning);
    assert_eq!(
        warning.as_deref(),
        Some("Unknown log level 'TRACE', falling back to WARNING")
    );
    let settings = LogSettings {
        log_level: "debug".to_string(),
        ..LogSettings::default()
    };
    assert!(settings.use_relpath());
}

#[test]
fn third_party_levels_use_default_and_specific_overrides() {
    let mut levels = BTreeMap::new();
    levels.insert("default".to_string(), "ERROR".to_string());
    levels.insert("httpx".to_string(), "INFO".to_string());
    let settings = LogSettings {
        third_party_log_levels: Some(levels),
        ..LogSettings::default()
    };
    let names = vec![
        "httpx".to_string(),
        "urllib3".to_string(),
        "uvicorn.error".to_string(),
    ];
    let resolved = settings.resolve_third_party(&names);
    assert_eq!(
        resolved.assignments,
        vec![
            ("httpx".to_string(), LogLevel::Info),
            ("urllib3".to_string(), LogLevel::Error),
            ("uvicorn.error".to_string(), LogLevel::Error),
        ]
    );
    assert!(resolved.warnings.is_empty());
}

#[test]
fn invalid_third_party_level_is_skipped_with_warning() {
    let mut levels = BTreeMap::new();
    levels.insert("default".to_string(), "LOUD".to_string());
    let settings = LogSettings {
        third_party_log_levels: Some(levels),
        ..LogSettings::default()
    };
    let resolved = settings.resolve_third_party(&["httpx".to_string()]);
    assert!(resolved.assignments.is_empty());
    assert_eq!(
        resolved.warnings,
        vec!["Unknown log level 'LOUD', falling back to WARNING".to_string()]
    );
}
