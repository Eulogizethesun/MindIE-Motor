// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Host-side snapshot restore glue
//! (`motor/node_manager/core/register_manager.py` snapshot preparation).
//!
//! The frozen decisions are: an existing metadata value always wins; a
//! configured explicit metadata path suppresses the default write for the
//! model paths; the DP master IP is always filled from the start command when
//! missing; and a container is only ready after the post-restore start
//! command has been handled.

use std::collections::BTreeMap;

use motor_config::node_manager::SnapshotConfig;
use serde_json::Value;

/// Snapshot workspace directory.
pub const SNAPSHOT_WORKSPACE_DIR: &str = "/snapshot";
/// Snapshot weight directory used as the default model path.
pub const SNAPSHOT_WEIGHT_DIR: &str = "/snapshot/weight";
/// Default snapshot metadata path.
pub const SNAPSHOT_METADATA_PATH: &str = "/snapshot/snapshot_metadata.json";
/// Restored-container flag written by the platform.
pub const RESTORED_FLAG_PATH: &str = "/root/.grusflag";

/// Whether the platform restored this container from a host-side snapshot.
#[must_use]
pub fn is_restored_from_host_side_snapshot(restored_flag_exists: bool) -> bool {
    restored_flag_exists
}

/// Snapshot metadata and restore state for one NodeManager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotGlue {
    enabled: bool,
    explicit_metadata_path: bool,
    metadata: BTreeMap<String, String>,
    restored_from_snapshot: bool,
    started_after_restore: bool,
}

impl SnapshotGlue {
    /// Create glue state from the configuration and the current metadata file.
    #[must_use]
    pub fn new(
        config: &SnapshotConfig,
        metadata: BTreeMap<String, String>,
        restored_from_snapshot: bool,
    ) -> Self {
        Self {
            enabled: config.enable_snapshot,
            explicit_metadata_path: !config.snapshot_metadata_path.is_empty(),
            metadata,
            restored_from_snapshot,
            started_after_restore: false,
        }
    }

    /// Parse the metadata JSON object.
    ///
    /// # Errors
    /// Returns a description when the root is not an object. Non-string fields
    /// are treated as absent, matching the Python `load_snapshot_metadata`
    /// exception path during preparation.
    pub fn parse_metadata(value: &Value) -> Result<BTreeMap<String, String>, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "Snapshot metadata JSON root must be an object".to_string())?;
        Ok(object
            .iter()
            .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_string())))
            .collect())
    }

    /// Whether snapshot support is enabled.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Current metadata fields.
    #[must_use]
    pub fn metadata(&self) -> &BTreeMap<String, String> {
        &self.metadata
    }

    /// `RegisterManager.engine_suspend_prepare`.
    ///
    /// Returns the fields written by this call (empty when the snapshot mode
    /// is disabled or an existing/explicit value is kept).
    pub fn suspend_prepare(&mut self) -> Vec<String> {
        if !self.enabled {
            return Vec::new();
        }
        self.ensure_path_field("model_save_path")
    }

    /// `RegisterManager.engine_resume_prepare`.
    pub fn resume_prepare(&mut self, master_dp_ip: &str) -> Vec<String> {
        if !self.enabled {
            return Vec::new();
        }
        let mut written = self.ensure_path_field("model_load_path");
        if !self.metadata.contains_key("data_parallel_master_ip") {
            self.metadata.insert(
                "data_parallel_master_ip".to_string(),
                master_dp_ip.to_string(),
            );
            written.push("data_parallel_master_ip".to_string());
        }
        written
    }

    fn ensure_path_field(&mut self, field: &str) -> Vec<String> {
        if self.metadata.contains_key(field) {
            return Vec::new();
        }
        if self.explicit_metadata_path {
            return Vec::new();
        }
        self.metadata
            .insert(field.to_string(), SNAPSHOT_WEIGHT_DIR.to_string());
        vec![field.to_string()]
    }

    /// `RegisterManager.is_engine_checkpoint_done`.
    #[must_use]
    pub fn checkpoint_done(&self) -> bool {
        if !self.enabled {
            return true;
        }
        self.metadata.get("checkpoint").map(String::as_str) == Some("done")
    }

    /// Whether this container was restored from a snapshot.
    #[must_use]
    pub fn restored_from_snapshot(&self) -> bool {
        self.restored_from_snapshot
    }

    /// Record that the post-restore start command was handled.
    pub fn mark_started_after_restore(&mut self) {
        self.started_after_restore = true;
    }

    /// Whether the post-restore start command was handled.
    #[must_use]
    pub fn started_after_restore(&self) -> bool {
        self.started_after_restore
    }

    /// Readiness gate: only a restored container that has not handled its
    /// start command is held back.
    #[must_use]
    pub fn readiness_allows(&self, endpoints_healthy: bool) -> bool {
        if self.restored_from_snapshot && !self.started_after_restore {
            return false;
        }
        endpoints_healthy
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(enabled: bool, explicit_path: &str) -> SnapshotConfig {
        SnapshotConfig {
            enable_snapshot: enabled,
            snapshot_metadata_path: explicit_path.to_string(),
        }
    }

    fn make_glue(
        enabled: bool,
        explicit_path: &str,
        metadata: BTreeMap<String, String>,
    ) -> SnapshotGlue {
        SnapshotGlue::new(&config(enabled, explicit_path), metadata, true)
    }

    #[test]
    fn existing_metadata_values_always_win() {
        let mut metadata = BTreeMap::new();
        metadata.insert("model_save_path".to_string(), "/custom/save".to_string());
        metadata.insert("model_load_path".to_string(), "/custom/load".to_string());
        metadata.insert(
            "data_parallel_master_ip".to_string(),
            "10.0.0.9".to_string(),
        );
        let mut glue = make_glue(true, "", metadata);
        assert!(glue.suspend_prepare().is_empty());
        assert!(glue.resume_prepare("10.0.0.1").is_empty());
        assert_eq!(glue.metadata()["model_save_path"], "/custom/save");
        assert_eq!(glue.metadata()["data_parallel_master_ip"], "10.0.0.9");
    }

    #[test]
    fn defaults_are_written_only_without_an_explicit_metadata_path() {
        let mut glue = make_glue(true, "", BTreeMap::new());
        assert_eq!(glue.suspend_prepare(), vec!["model_save_path"]);
        assert_eq!(glue.metadata()["model_save_path"], SNAPSHOT_WEIGHT_DIR);
        assert_eq!(
            glue.resume_prepare("10.0.0.1"),
            vec!["model_load_path", "data_parallel_master_ip"]
        );
        assert_eq!(glue.metadata()["model_load_path"], SNAPSHOT_WEIGHT_DIR);
        assert_eq!(glue.metadata()["data_parallel_master_ip"], "10.0.0.1");

        let mut explicit = make_glue(true, "/etc/motor/snapshot.json", BTreeMap::new());
        assert!(explicit.suspend_prepare().is_empty());
        // The DP master IP is not suppressed by an explicit metadata path.
        assert_eq!(
            explicit.resume_prepare("10.0.0.2"),
            vec!["data_parallel_master_ip"]
        );
        assert!(explicit.metadata().get("model_load_path").is_none());
        assert_eq!(explicit.metadata()["data_parallel_master_ip"], "10.0.0.2");
    }

    #[test]
    fn disabled_snapshot_preparation_is_a_no_op() {
        let mut glue = make_glue(false, "", BTreeMap::new());
        assert!(glue.suspend_prepare().is_empty());
        assert!(glue.resume_prepare("10.0.0.1").is_empty());
        assert!(glue.metadata().is_empty());
        assert!(glue.checkpoint_done());
    }

    #[test]
    fn checkpoint_requires_the_done_marker() {
        let mut glue = make_glue(true, "", BTreeMap::new());
        assert!(!glue.checkpoint_done());
        glue.metadata
            .insert("checkpoint".to_string(), "running".to_string());
        assert!(!glue.checkpoint_done());
        glue.metadata
            .insert("checkpoint".to_string(), "done".to_string());
        assert!(glue.checkpoint_done());
    }

    #[test]
    fn metadata_parsing_keeps_only_string_fields() {
        let parsed = SnapshotGlue::parse_metadata(&json!({
            "model_save_path": "/snapshot/weight",
            "checkpoint": 3,
            "flag": true,
        }))
        .expect("object");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed["model_save_path"], SNAPSHOT_WEIGHT_DIR);
        assert!(SnapshotGlue::parse_metadata(&json!([1, 2])).is_err());
        assert!(SnapshotGlue::parse_metadata(&json!("text")).is_err());
    }

    #[test]
    fn readiness_waits_for_the_post_restore_start_command() {
        let mut glue = make_glue(true, "", BTreeMap::new());
        assert!(glue.restored_from_snapshot());
        assert!(!glue.readiness_allows(true));
        assert!(!glue.readiness_allows(false));
        glue.mark_started_after_restore();
        assert!(!glue.readiness_allows(false));
        assert!(glue.readiness_allows(true));
    }

    #[test]
    fn restored_flag_check_is_a_passthrough() {
        assert!(is_restored_from_host_side_snapshot(true));
        assert!(!is_restored_from_host_side_snapshot(false));
    }
}
