// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test log_anchors`: the three frozen grep anchors, verbatim (A14).
//!
//! These assertions are deliberately string-equality checks: a single changed
//! character breaks downstream `grep`/alerting, so the test must fail.

use motor_log::{
    format_message, ArgValue, Formatter, LogLevel, LogRecord, NewLineFormatter,
    LOG_ANCHOR_BOOTSTRAP, LOG_ANCHOR_RECONFIGURE, LOG_ANCHOR_UNKNOWN_LEVEL, LOG_GREP_ANCHORS,
    LOG_GREP_TOKENS,
};

#[test]
fn anchors_are_verbatim_python_literals() {
    assert_eq!(
        LOG_ANCHOR_BOOTSTRAP,
        "Internal logs of pod will be saved to %s, will mounted to host %s"
    );
    assert_eq!(
        LOG_ANCHOR_UNKNOWN_LEVEL,
        "Unknown log level '%s', falling back to WARNING"
    );
    assert_eq!(
        LOG_ANCHOR_RECONFIGURE,
        "Logging reconfigured with level: %s"
    );
    assert_eq!(
        LOG_GREP_ANCHORS,
        [
            LOG_ANCHOR_BOOTSTRAP,
            LOG_ANCHOR_UNKNOWN_LEVEL,
            LOG_ANCHOR_RECONFIGURE,
        ]
    );
    assert_eq!(LOG_GREP_ANCHORS.len(), 3);
}

#[test]
fn grep_tokens_are_prefixes_of_the_anchors() {
    for (anchor, token) in LOG_GREP_ANCHORS.iter().zip(LOG_GREP_TOKENS.iter()) {
        assert!(
            anchor.starts_with(token),
            "anchor {anchor:?} does not start with grep token {token:?}"
        );
    }
}

#[test]
fn bootstrap_anchor_renders_exact_text() {
    let rendered = format_message(
        LOG_ANCHOR_BOOTSTRAP,
        &[
            ArgValue::from("/var/log/pod"),
            ArgValue::from("/root/ascend/log"),
        ],
    )
    .expect("bootstrap anchor");
    assert_eq!(
        rendered,
        "Internal logs of pod will be saved to /var/log/pod, will mounted to host /root/ascend/log"
    );
}

#[test]
fn unknown_level_and_reconfigure_anchors_render_exact_text() {
    assert_eq!(
        format_message(LOG_ANCHOR_UNKNOWN_LEVEL, &[ArgValue::from("TRACE")]).unwrap(),
        "Unknown log level 'TRACE', falling back to WARNING"
    );
    assert_eq!(
        format_message(LOG_ANCHOR_RECONFIGURE, &[ArgValue::from("DEBUG")]).unwrap(),
        "Logging reconfigured with level: DEBUG"
    );
}

#[test]
fn anchors_survive_the_formatter_as_final_message_text() {
    let formatter = NewLineFormatter::new("%(message)s").expect("template");
    let record = LogRecord::new("common.logger", LogLevel::Info, LOG_ANCHOR_RECONFIGURE)
        .with_args(vec![ArgValue::from("INFO")]);
    assert_eq!(
        formatter.format(&record).expect("format"),
        "Logging reconfigured with level: INFO"
    );
}
