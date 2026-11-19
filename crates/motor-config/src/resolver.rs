// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Engine-section key resolution (`motor/config/resolver.py`).
//!
//! Engine-native keys (`data-parallel-size`, `mem-fraction-static`, ...) are
//! normalized to Motor-internal names. Priority is `engine_config` over the
//! deprecated `model_config`; computed world sizes always win.

use serde_json::{Map, Value};

/// Recursively convert `-` to `_` in object keys.
#[must_use]
pub fn normalize_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut normalized = Map::new();
            for (key, item) in map {
                normalized.insert(key.replace('-', "_"), normalize_keys(item));
            }
            Value::Object(normalized)
        }
        Value::Array(items) => Value::Array(items.iter().map(normalize_keys).collect()),
        other => other.clone(),
    }
}

/// Engine family selecting the key-variant table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineKind {
    Vllm,
    Sglang,
}

/// Resolver over one engine section.
#[derive(Debug, Clone)]
pub struct ConfigResolver {
    kind: EngineKind,
    section: Map<String, Value>,
    model_cfg: Map<String, Value>,
    engine_cfg: Map<String, Value>,
}

fn as_object(value: &Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    }
}

fn get_i64(map: &Map<String, Value>, key: &str, default: i64) -> i64 {
    map.get(key).and_then(Value::as_i64).unwrap_or(default)
}

impl ConfigResolver {
    /// Factory mirroring `ConfigResolver(engine_section, engine_type)`.
    #[must_use]
    pub fn new(engine_section: &Value, engine_type: Option<&str>) -> Self {
        let section = as_object(&normalize_keys(engine_section));
        let model_cfg = as_object(&normalize_keys(
            section.get("model_config").unwrap_or(&Value::Null),
        ));
        let engine_cfg = as_object(&normalize_keys(
            section.get("engine_config").unwrap_or(&Value::Null),
        ));
        let engine_type = engine_type
            .map(ToOwned::to_owned)
            .or_else(|| {
                section
                    .get("engine_type")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_default();
        let kind = if engine_type == "sglang" {
            EngineKind::Sglang
        } else {
            EngineKind::Vllm
        };
        Self {
            kind,
            section,
            model_cfg,
            engine_cfg,
        }
    }

    /// Resolver kind.
    #[must_use]
    pub fn kind(&self) -> EngineKind {
        self.kind
    }

    fn generic_variants(&self, key: &str) -> Vec<&'static str> {
        match (self.kind, key) {
            (EngineKind::Vllm, "model_name") => vec!["served_model_name", "served-model-name"],
            (EngineKind::Vllm, "model_path") => vec!["model"],
            (EngineKind::Vllm, "npu_mem_utils") => {
                vec!["gpu_memory_utilization", "gpu-memory-utilization"]
            }
            (EngineKind::Sglang, "model_name") => vec!["served_model_name", "served-model-name"],
            (EngineKind::Sglang, "model_path") => vec!["model-path", "model"],
            (EngineKind::Sglang, "npu_mem_utils") => {
                vec!["mem_fraction_static", "mem-fraction-static"]
            }
            _ => vec![],
        }
    }

    fn get_engine_key(&self, keys: &[&str]) -> Option<Value> {
        keys.iter().find_map(|key| {
            self.engine_cfg
                .get(*key)
                .filter(|value| !value.is_null())
                .cloned()
        })
    }

    /// Resolve a value: engine_config first, then legacy model_config.
    #[must_use]
    pub fn get(&self, key: &str, default: Option<Value>) -> Option<Value> {
        let variants = self.generic_variants(key);
        let engine_val = if variants.is_empty() {
            self.engine_cfg
                .get(key)
                .filter(|value| !value.is_null())
                .cloned()
        } else {
            self.get_engine_key(&variants)
        };
        if engine_val.is_some() {
            return engine_val;
        }
        self.model_cfg
            .get(key)
            .filter(|value| !value.is_null())
            .cloned()
            .or(default)
    }

    /// `get_model_name` (vLLM falls back to `model_path`).
    #[must_use]
    pub fn get_model_name(&self, default: &str) -> String {
        let mut name = self
            .get("model_name", None)
            .and_then(|value| value.as_str().map(ToOwned::to_owned));
        if (name.is_none() || name.as_deref() == Some("")) && self.kind == EngineKind::Vllm {
            let path = self.get_model_path("");
            if !path.is_empty() {
                name = Some(path);
            }
        }
        name.unwrap_or_else(|| default.to_string())
    }

    /// `get_model_path`.
    #[must_use]
    pub fn get_model_path(&self, default: &str) -> String {
        self.get("model_path", None)
            .and_then(|value| value.as_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| default.to_string())
    }

    /// `get_npu_mem_utils`.
    #[must_use]
    pub fn get_npu_mem_utils(&self, default: f64) -> f64 {
        self.get("npu_mem_utils", None)
            .and_then(|value| value.as_f64())
            .unwrap_or(default)
    }

    /// `get_enable_multi_endpoints`.
    #[must_use]
    pub fn get_enable_multi_endpoints(&self, default: bool) -> bool {
        if self.kind == EngineKind::Sglang {
            return self
                .engine_cfg
                .get("enable_multi_endpoints")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }
        if let Some(value) = self.section.get("enable_multi_endpoints") {
            return value.as_bool().unwrap_or(false);
        }
        self.engine_cfg
            .get("enable_multi_endpoints")
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }

    fn parallel_variants(&self, key: &str) -> Vec<&'static str> {
        match (self.kind, key) {
            (EngineKind::Vllm, "dp_size") => vec!["data_parallel_size", "data-parallel-size"],
            (EngineKind::Vllm, "tp_size") => vec!["tensor_parallel_size", "tensor-parallel-size"],
            (EngineKind::Vllm, "pp_size") => {
                vec!["pipeline_parallel_size", "pipeline-parallel-size"]
            }
            (EngineKind::Vllm, "pcp_size") => {
                vec![
                    "prefill_context_parallel_size",
                    "prefill-context-parallel-size",
                ]
            }
            (EngineKind::Vllm, "dp_rpc_port") => {
                vec!["data_parallel_rpc_port", "data-parallel-rpc-port"]
            }
            (EngineKind::Vllm, "enable_ep") => {
                vec!["enable_expert_parallel", "enable-expert-parallel"]
            }
            (EngineKind::Vllm, "cp_kv_cache_interleave_size") => {
                vec!["cp_kv_cache_interleave_size", "cp-kv-cache-interleave-size"]
            }
            (EngineKind::Sglang, "dp_size") => vec!["dp_size", "dp-size"],
            (EngineKind::Sglang, "tp_size") => vec!["tp_size", "tp-size"],
            (EngineKind::Sglang, "pp_size") => vec!["pp_size", "pp-size"],
            _ => vec![],
        }
    }

    fn resolve_engine_parallel_keys(&self) -> Map<String, Value> {
        let mut result = Map::new();
        let keys = [
            "dp_size",
            "tp_size",
            "pp_size",
            "pcp_size",
            "dp_rpc_port",
            "enable_ep",
            "cp_kv_cache_interleave_size",
        ];
        for key in keys {
            let variants = self.parallel_variants(key);
            if variants.is_empty() {
                continue;
            }
            if let Some(value) = self.get_engine_key(&variants) {
                result.insert(key.to_string(), value);
            }
        }
        if self.kind == EngineKind::Sglang {
            let cp_size = self.get_engine_key(&["context_parallel_size", "context-parallel-size"]);
            let cp_enabled = self
                .get_engine_key(&[
                    "enable_prefill_context_parallel",
                    "enable-prefill-context-parallel",
                ])
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            if let (Some(size), true) = (cp_size, cp_enabled) {
                result.insert("pcp_size".to_string(), size);
            }
        }
        result
    }

    fn compute_local_world_size(config: &Map<String, Value>) -> i64 {
        let pcp = config.get("pcp_size").and_then(Value::as_i64).unwrap_or(1);
        let tp = config.get("tp_size").and_then(Value::as_i64).unwrap_or(1);
        let pp = config.get("pp_size").and_then(Value::as_i64).unwrap_or(1);
        pcp * tp * pp
    }

    fn compute_world_size(&self, config: &Map<String, Value>) -> i64 {
        if self.kind == EngineKind::Sglang {
            let dp_attention = self
                .get_engine_key(&["enable_dp_attention", "enable-dp-attention"])
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            if dp_attention {
                return Self::compute_local_world_size(config);
            }
        }
        let dp = config.get("dp_size").and_then(Value::as_i64).unwrap_or(1);
        dp * Self::compute_local_world_size(config)
    }

    /// `get_parallel_config`: engine keys, legacy fallback, computed sizes.
    #[must_use]
    pub fn get_parallel_config(&self) -> Map<String, Value> {
        let mut result = self.resolve_engine_parallel_keys();
        if let Some(Value::Object(legacy)) = self.model_cfg.get("parallel_config") {
            for (key, value) in legacy {
                result.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
        let local = Self::compute_local_world_size(&result);
        result.insert("local_world_size".to_string(), Value::from(local));
        let world = self.compute_world_size(&result);
        result.insert("world_size".to_string(), Value::from(world));
        result
    }

    /// Declared dp master port (engine section, defaulted at the caller).
    #[must_use]
    pub fn engine_i64(&self, key: &str, default: i64) -> i64 {
        get_i64(&self.engine_cfg, key, default)
    }

    /// Raw engine_config object.
    #[must_use]
    pub fn engine_config(&self) -> &Map<String, Value> {
        &self.engine_cfg
    }

    /// Whether a deprecated `model_config` block exists.
    #[must_use]
    pub fn has_model_config(&self) -> bool {
        !self.model_cfg.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn vllm_parallel_variants_and_computed_sizes() {
        let section = json!({
            "engine_type": "vllm",
            "engine_config": {
                "data-parallel-size": 2,
                "tensor-parallel-size": 4,
                "pipeline_parallel_size": 1,
                "data_parallel_rpc_port": 9001
            }
        });
        let resolver = ConfigResolver::new(&section, None);
        let parallel = resolver.get_parallel_config();
        assert_eq!(parallel["dp_size"], 2);
        assert_eq!(parallel["tp_size"], 4);
        assert_eq!(parallel["world_size"], 8);
        assert_eq!(parallel["local_world_size"], 4);
        assert_eq!(parallel["dp_rpc_port"], 9001);
        assert_eq!(resolver.kind(), EngineKind::Vllm);
    }

    #[test]
    fn sglang_dp_attention_folds_world_size() {
        let section = json!({
            "engine_type": "sglang",
            "engine_config": {"tp-size": 8, "dp-size": 2, "enable-dp-attention": true}
        });
        let resolver = ConfigResolver::new(&section, None);
        let parallel = resolver.get_parallel_config();
        assert_eq!(parallel["world_size"], 8);
        assert_eq!(parallel["local_world_size"], 8);
        assert!(!resolver.get_enable_multi_endpoints(true));
    }
}
