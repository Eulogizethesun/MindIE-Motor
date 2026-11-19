// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Shell-parsing contract of the config_tool port (`shlex.split(posix=True)`
//! semantics, export extraction, inline `--flag=value` expansion).

use std::collections::BTreeMap;

use motor_deployer::config_tool::shell::{
    cli_to_config, parse_script_exports, script_to_cli_tokens, shlex_split,
};
use motor_deployer::json::JsonValue;

#[test]
fn shlex_keeps_quoted_json_blobs() {
    let tokens = shlex_split("--additional-config '{\"a\": {\"b\": true}}' --flag").expect("split");
    assert_eq!(
        tokens,
        vec![
            "--additional-config".to_string(),
            "{\"a\": {\"b\": true}}".to_string(),
            "--flag".to_string()
        ]
    );
}

#[test]
fn shlex_handles_double_quotes_and_escapes() {
    let tokens = shlex_split(r#"a "b c" d\ e"#).expect("split");
    assert_eq!(
        tokens,
        vec!["a".to_string(), "b c".to_string(), "d e".to_string()]
    );
    let empty = shlex_split("''").expect("empty quoted token");
    assert_eq!(empty, vec![String::new()]);
    assert!(shlex_split("'unterminated").is_err());
}

#[test]
fn script_tokens_expand_inline_assignments() {
    let script = "\
export OMP_NUM_THREADS=10
vllm serve /models/demo \\
    --tensor-parallel-size 2 \\
    --model-loader-extra-config='{\"num_threads\": 8}' \\
    --gpu-memory-utilization 0.9
";
    let variables = BTreeMap::new();
    let tokens = script_to_cli_tokens(script, &variables).expect("tokens");
    assert_eq!(
        tokens,
        vec![
            "/models/demo".to_string(),
            "--tensor-parallel-size".to_string(),
            "2".to_string(),
            "--model-loader-extra-config".to_string(),
            "{\"num_threads\": 8}".to_string(),
            "--gpu-memory-utilization".to_string(),
            "0.9".to_string(),
        ]
    );
    let config = cli_to_config(&tokens);
    assert_eq!(
        config.get("model").and_then(|item| item.as_str()),
        Some("/models/demo")
    );
    assert_eq!(
        config
            .get("tensor-parallel-size")
            .and_then(|item| item.as_i64()),
        Some(2)
    );
}

#[test]
fn exports_skip_shell_expansions_and_coerce_scalars() {
    let script = "\
export OMP_PROC_BIND=false
export LD_PRELOAD=/usr/lib/aarch64-linux-gnu/libjemalloc.so.2:$LD_PRELOAD
export HCCL_BUFFSIZE=1024
export HCCL_OP_EXPANSION_MODE=\"AIV\"
vllm serve /models/demo
";
    let env = parse_script_exports(script);
    assert_eq!(
        env.get("OMP_PROC_BIND").and_then(|item| item.as_str()),
        Some("false")
    );
    assert!(env.get("LD_PRELOAD").is_none());
    assert_eq!(
        env.get("HCCL_BUFFSIZE").and_then(|item| item.as_i64()),
        Some(1024)
    );
    assert_eq!(
        env.get("HCCL_OP_EXPANSION_MODE")
            .and_then(|item| item.as_str()),
        Some("AIV")
    );
    assert_eq!(env.as_object().map(|items| items.len()), Some(3));
}

#[test]
fn json_flags_parse_to_objects() {
    let tokens = shlex_split(r#"--compilation-config '{"cudagraph_mode":"FULL_DECODE_ONLY"}'"#)
        .expect("split");
    let config = cli_to_config(&tokens);
    let compilation = config
        .get("compilation-config")
        .expect("compilation-config parsed");
    assert_eq!(
        compilation
            .get("cudagraph_mode")
            .and_then(|item| item.as_str()),
        Some("FULL_DECODE_ONLY")
    );
    assert!(matches!(
        config.get("compilation-config"),
        Some(JsonValue::Object(_))
    ));
}
