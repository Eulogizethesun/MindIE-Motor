// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `config_tool` — vLLM startup-script → Motor `user_config.json`/`env.json`.
//!
//! Faithful port of `examples/deployer/config_tool/vllm_to_motor.py` (frozen
//! reference `bed3374c`). All tables keep the reference order because the
//! output files are byte-compared by `tests/config_tool_golden.rs`.

pub mod convert;
pub mod shell;

use crate::json::JsonValue;

pub const SKIP_RUNTIME_KEYS: &[&str] = &[
    "host",
    "port",
    "data_parallel_rank",
    "data_parallel_address",
    "master_addr",
    "node_rank",
    "nnodes",
];

pub const SKIP_PARALLEL_CLI_KEYS: &[&str] = &[
    "data_parallel_size",
    "tensor_parallel_size",
    "pipeline_parallel_size",
    "data_parallel_rpc_port",
];

pub const DEFAULT_DP_RPC_PORT: i64 = 9000;
pub const DEFAULT_MASTER_PORT: i64 = 7060;

pub const SKIP_ENV_KEYS: &[&str] = &[
    "HCCL_IF_IP",
    "GLOO_SOCKET_IFNAME",
    "TP_SOCKET_IFNAME",
    "HCCL_SOCKET_IFNAME",
    "LD_PRELOAD",
    "ASCEND_RT_VISIBLE_DEVICES",
];

pub const DEFAULT_OUTPUT_DIR: &str = "output_config";
pub const DEFAULT_USER_CONFIG_NAME: &str = "user_config.json";
pub const DEFAULT_ENV_NAME: &str = "env.json";
pub const DEPLOY_SCENARIO_HYBRID: &str = "hybrid";
pub const DEPLOY_SCENARIO_SEPARATE: &str = "separate";
pub const AUTO_HYBRID_SCRIPT: &str = "run_dp_template_hybrid.sh";
pub const AUTO_PREFILL_SCRIPT: &str = "run_dp_template_prefill.sh";
pub const AUTO_DECODE_SCRIPT: &str = "run_dp_template_decode.sh";
pub const MANUAL_FILL_WEIGHT_MOUNT_PATH: &str = "<请按实际情况填写模型权重文件的访问路径>";
pub const MANUAL_FILL_IMAGE_NAME: &str = "<请按实际情况填写镜像名称>";
pub const MANUAL_FILL_PARALLEL_FIELD: &str =
    "<请手动填写该参数，因为kv-transfer-config中未识别到dp_size和tp_size>";
pub const MANUAL_FILL_DEPLOY_POD_FIELD: &str =
    "<请手动填写该参数，未获取到dp_size和tp_size，无法推断pod切分情况>";

pub const ENV_CONFIG_KEY_ORDER: &[&str] = &[
    "version",
    "motor_common_env",
    "motor_controller_env",
    "motor_coordinator_env",
    "motor_engine_prefill_env",
    "motor_engine_decode_env",
    "motor_kv_cache_store_env",
];

pub const HYBRID_ENV_CONFIG_KEY_ORDER: &[&str] = &[
    "version",
    "motor_common_env",
    "motor_controller_env",
    "motor_coordinator_env",
    "motor_engine_union_env",
    "motor_kv_cache_store_env",
];

pub const UNION_ENV_KEY_ORDER: &[&str] = &[
    "VLLM_RPC_TIMEOUT",
    "VLLM_EXECUTE_MODEL_TIMEOUT_SECONDS",
    "HCCL_EXEC_TIMEOUT",
    "HCCL_CONNECT_TIMEOUT",
    "OMP_PROC_BIND",
    "OMP_NUM_THREADS",
    "PYTORCH_NPU_ALLOC_CONF",
    "HCCL_BUFFSIZE",
    "TASK_QUEUE_ENABLE",
    "HCCL_OP_EXPANSION_MODE",
    "VLLM_ASCEND_ENABLE_FLASHCOMM1",
    "VLLM_ASCEND_ENABLE_FUSED_MC2",
    "DYNAMIC_EPLB",
    "VLLM_TORCH_PROFILER_DIR",
    "VLLM_TORCH_PROFILER_WITH_STACK",
];

pub const PREFILL_ENV_KEY_ORDER: &[&str] = &[
    "VLLM_RPC_TIMEOUT",
    "VLLM_EXECUTE_MODEL_TIMEOUT_SECONDS",
    "HCCL_EXEC_TIMEOUT",
    "HCCL_CONNECT_TIMEOUT",
    "OMP_PROC_BIND",
    "OMP_NUM_THREADS",
    "PYTORCH_NPU_ALLOC_CONF",
    "HCCL_BUFFSIZE",
    "TASK_QUEUE_ENABLE",
    "HCCL_OP_EXPANSION_MODE",
    "VLLM_ASCEND_ENABLE_FLASHCOMM1",
];

pub const DECODE_ENV_KEY_ORDER: &[&str] = &[
    "HCCL_OP_EXPANSION_MODE",
    "TASK_QUEUE_ENABLE",
    "VLLM_RPC_TIMEOUT",
    "VLLM_EXECUTE_MODEL_TIMEOUT_SECONDS",
    "HCCL_EXEC_TIMEOUT",
    "HCCL_CONNECT_TIMEOUT",
    "VLLM_ASCEND_ENABLE_FUSED_MC2",
    "OMP_PROC_BIND",
    "OMP_NUM_THREADS",
    "PYTORCH_NPU_ALLOC_CONF",
    "HCCL_BUFFSIZE",
    "VLLM_ASCEND_ENABLE_FLASHCOMM1",
    "DYNAMIC_EPLB",
    "VLLM_TORCH_PROFILER_DIR",
    "VLLM_TORCH_PROFILER_WITH_STACK",
];

pub const UNDERSCORE_KEYS: &[&str] = &[
    "data_parallel_size",
    "tensor_parallel_size",
    "pipeline_parallel_size",
    "data_parallel_rpc_port",
    "enable_expert_parallel",
    "gpu_memory_utilization",
    "no_disable_hybrid_kv_cache_manager",
    "served_model_name",
    "model",
    "kv_transfer_config",
];

pub const USER_CONFIG_KEY_ORDER: &[&str] = &[
    "version",
    "motor_deploy_config",
    "motor_controller_config",
    "motor_coordinator_config",
    "motor_engine_prefill_config",
    "motor_engine_decode_config",
];

pub const HYBRID_USER_CONFIG_KEY_ORDER: &[&str] = &[
    "version",
    "motor_deploy_config",
    "motor_controller_config",
    "motor_coordinator_config",
    "motor_engine_union_config",
];

pub const DEPLOY_CONFIG_KEY_ORDER: &[&str] = &[
    "p_instances_num",
    "d_instances_num",
    "single_p_instance_pod_num",
    "single_d_instance_pod_num",
    "p_pod_npu_num",
    "d_pod_npu_num",
    "image_name",
    "job_id",
    "hardware_type",
    "weight_mount_path",
];

pub const HYBRID_DEPLOY_CONFIG_KEY_ORDER: &[&str] = &[
    "deploy_mode",
    "hybrid_instances_num",
    "single_hybrid_instance_pod_num",
    "hybrid_pod_npu_num",
    "image_name",
    "job_id",
    "hardware_type",
    "weight_mount_path",
];

pub const ENGINE_ROLE_KEY_ORDER: &[&str] = &["engine_type", "engine_config"];

pub const HYBRID_ENGINE_CONFIG_KEY_ORDER: &[&str] = &[
    "served_model_name",
    "model",
    "gpu_memory_utilization",
    "data_parallel_size",
    "tensor_parallel_size",
    "pipeline_parallel_size",
    "enable_expert_parallel",
    "data_parallel_rpc_port",
    "seed",
    "max-model-len",
    "max-num-batched-tokens",
    "max-num-seqs",
    "block-size",
    "enforce-eager",
    "async-scheduling",
    "enable-prefix-caching",
    "no-enable-prefix-caching",
    "trust-remote-code",
    "quantization",
    "safetensors-load-strategy",
    "model-loader-extra-config",
    "tokenizer-mode",
    "tool-call-parser",
    "enable-auto-tool-choice",
    "reasoning-parser",
    "speculative-config",
    "compilation-config",
    "profiler-config",
    "additional-config",
];

pub const PREFILL_ENGINE_CONFIG_KEY_ORDER: &[&str] = &[
    "data_parallel_size",
    "tensor_parallel_size",
    "pipeline_parallel_size",
    "data_parallel_rpc_port",
    "served_model_name",
    "model",
    "seed",
    "enable_expert_parallel",
    "max-model-len",
    "max-num-batched-tokens",
    "max-num-seqs",
    "block-size",
    "enforce-eager",
    "async-scheduling",
    "no_disable_hybrid_kv_cache_manager",
    "enable-prefix-caching",
    "trust-remote-code",
    "gpu_memory_utilization",
    "quantization",
    "safetensors-load-strategy",
    "model-loader-extra-config",
    "tokenizer-mode",
    "tool-call-parser",
    "enable-auto-tool-choice",
    "reasoning-parser",
    "speculative-config",
    "profiler-config",
    "additional-config",
    "kv_transfer_config",
];

pub const DECODE_ENGINE_CONFIG_KEY_ORDER: &[&str] = &[
    "data_parallel_size",
    "tensor_parallel_size",
    "pipeline_parallel_size",
    "data_parallel_rpc_port",
    "served_model_name",
    "model",
    "seed",
    "enable_expert_parallel",
    "max-model-len",
    "max-num-batched-tokens",
    "max-num-seqs",
    "async-scheduling",
    "block-size",
    "no-enable-prefix-caching",
    "no_disable_hybrid_kv_cache_manager",
    "safetensors-load-strategy",
    "model-loader-extra-config",
    "trust-remote-code",
    "tokenizer-mode",
    "tool-call-parser",
    "enable-auto-tool-choice",
    "reasoning-parser",
    "gpu_memory_utilization",
    "quantization",
    "compilation-config",
    "speculative-config",
    "profiler-config",
    "additional-config",
    "kv_transfer_config",
];

fn nested_key_order(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "profiler-config" => Some(&[
            "profiler",
            "torch_profiler_dir",
            "torch_profiler_with_stack",
        ]),
        "kv_transfer_config" => Some(&["kv_connector", "kv_role", "kv_port", "engine_id"]),
        "compilation-config" => Some(&["cudagraph_mode"]),
        "ascend_compilation_config" => Some(&["enable_npugraph_ex", "enable_static_kernel"]),
        "additional-config" => Some(&[
            "enable_cpu_binding",
            "enable_shared_expert_dp",
            "enable_dsa_cp",
            "multistream_overlap_shared_expert",
            "recompute_scheduler_enable",
            "ascend_compilation_config",
        ]),
        _ => None,
    }
}

/// Reorder object keys; unknown keys are appended in their original order.
pub fn reorder_dict(data: &JsonValue, key_order: &[&str]) -> JsonValue {
    let mut ordered = JsonValue::object();
    let Some(items) = data.as_object() else {
        return data.clone();
    };
    for key in key_order {
        if let Some(value) = data.get(key) {
            let maybe_nested = match nested_key_order(key) {
                Some(order) if value.is_object() => reorder_dict(value, order),
                _ => value.clone(),
            };
            ordered.set(key, maybe_nested);
        }
    }
    for (key, value) in items {
        if ordered.get(key).is_some() {
            continue;
        }
        let maybe_nested = match nested_key_order(key) {
            Some(order) if value.is_object() => reorder_dict(value, order),
            _ => value.clone(),
        };
        ordered.set(key, maybe_nested);
    }
    ordered
}

pub fn format_engine_config(engine_config: &JsonValue, role: &str) -> JsonValue {
    let order = match role {
        "hybrid" => HYBRID_ENGINE_CONFIG_KEY_ORDER,
        "prefill" => PREFILL_ENGINE_CONFIG_KEY_ORDER,
        _ => DECODE_ENGINE_CONFIG_KEY_ORDER,
    };
    reorder_dict(engine_config, order)
}

pub fn format_engine_role_config(role_config: &JsonValue, role: &str) -> JsonValue {
    let mut formatted = reorder_dict(role_config, ENGINE_ROLE_KEY_ORDER);
    if let Some(engine_config) = formatted.get("engine_config").cloned() {
        formatted.set("engine_config", format_engine_config(&engine_config, role));
    }
    formatted
}

/// Canonical `user_config.json` ordering.
pub fn format_user_config(config: &JsonValue) -> JsonValue {
    if config.get("motor_engine_union_config").is_some() {
        let mut ordered = reorder_dict(config, HYBRID_USER_CONFIG_KEY_ORDER);
        if let Some(deploy) = ordered.get("motor_deploy_config").cloned() {
            ordered.set(
                "motor_deploy_config",
                reorder_dict(&deploy, HYBRID_DEPLOY_CONFIG_KEY_ORDER),
            );
        }
        if let Some(union) = ordered.get("motor_engine_union_config").cloned() {
            ordered.set(
                "motor_engine_union_config",
                format_engine_role_config(&union, "hybrid"),
            );
        }
        return ordered;
    }

    if config.get("motor_engine_prefill_config").is_none() && config.get("version").is_none() {
        let mut role = "prefill";
        if let Some(kv) = config.get("kv_transfer_config") {
            if let Some(kv_role) = kv.get("kv_role").and_then(|item| item.as_str()) {
                if kv_role.to_lowercase() == "kv_consumer" {
                    role = "decode";
                }
            }
        }
        return format_engine_config(config, role);
    }

    let mut ordered = reorder_dict(config, USER_CONFIG_KEY_ORDER);
    if let Some(deploy) = ordered.get("motor_deploy_config").cloned() {
        ordered.set(
            "motor_deploy_config",
            reorder_dict(&deploy, DEPLOY_CONFIG_KEY_ORDER),
        );
    }
    if let Some(prefill) = ordered.get("motor_engine_prefill_config").cloned() {
        ordered.set(
            "motor_engine_prefill_config",
            format_engine_role_config(&prefill, "prefill"),
        );
    }
    if let Some(decode) = ordered.get("motor_engine_decode_config").cloned() {
        ordered.set(
            "motor_engine_decode_config",
            format_engine_role_config(&decode, "decode"),
        );
    }
    ordered
}

pub fn format_role_env(env: &JsonValue, role: &str) -> JsonValue {
    let order = match role {
        "hybrid" => UNION_ENV_KEY_ORDER,
        "prefill" => PREFILL_ENV_KEY_ORDER,
        _ => DECODE_ENV_KEY_ORDER,
    };
    reorder_dict(env, order)
}

pub fn default_env_common() -> JsonValue {
    let mut value = JsonValue::object();
    value.set(
        "CANN_INSTALL_PATH",
        JsonValue::Str("/usr/local/Ascend".into()),
    );
    value.set(
        "MOTOR_LOG_ROOT_PATH",
        JsonValue::Str("/root/ascend/log".into()),
    );
    value
}

pub fn default_profiler_config() -> JsonValue {
    let mut value = JsonValue::object();
    value.set("profiler", JsonValue::Str("torch".into()));
    value.set(
        "torch_profiler_dir",
        JsonValue::Str("./vllm_profile".into()),
    );
    value.set("torch_profiler_with_stack", JsonValue::Bool(false));
    value
}

pub fn default_deploy_config() -> JsonValue {
    let mut value = JsonValue::object();
    value.set("p_instances_num", JsonValue::Int(1));
    value.set("d_instances_num", JsonValue::Int(1));
    value.set("single_p_instance_pod_num", JsonValue::Int(1));
    value.set("single_d_instance_pod_num", JsonValue::Int(1));
    value.set("p_pod_npu_num", JsonValue::Int(16));
    value.set("d_pod_npu_num", JsonValue::Int(16));
    value.set("image_name", JsonValue::Str(String::new()));
    value.set("job_id", JsonValue::Str("mindie-motor".into()));
    value.set("hardware_type", JsonValue::Str("800I_A3".into()));
    value.set("weight_mount_path", JsonValue::Str("/mnt/weight/".into()));
    value
}

pub fn default_hybrid_deploy_config() -> JsonValue {
    let mut value = JsonValue::object();
    value.set("deploy_mode", JsonValue::Str("infer_service_set".into()));
    value.set("hybrid_instances_num", JsonValue::Int(1));
    value.set("single_hybrid_instance_pod_num", JsonValue::Int(1));
    value.set("hybrid_pod_npu_num", JsonValue::Int(1));
    value.set("image_name", JsonValue::Str(String::new()));
    value.set("job_id", JsonValue::Str("mindie-motor".into()));
    value.set("hardware_type", JsonValue::Str("800I_A3".into()));
    value.set("weight_mount_path", JsonValue::Str("/mnt/weight/".into()));
    value
}
