// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Behavioral conformance harness.
//!
//! Record (`tools/parity/record.py --write`, dev-only) and check (this crate, CI read-only)
//! are two separate entry points that never call each other. Expected values may only come
//! from the frozen Python reference (`python-reference` tag); running `record` against Rust
//! output is rejected by the recorder itself.
//!
//! Normalization is implemented here exactly once (A12 rule 5): JSON object keys are sorted,
//! dynamic fields listed in the corpus-family allowlist are dropped, but the *set of required
//! fields must be equal* on both sides. Whole-object ignores are not allowed.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Fields that may differ between recordings without being a behavioral divergence.
/// These are the A12 defaults; a corpus family may add entries, but never `*`.
pub const DEFAULT_ALLOWLIST: &[&str] = &[
    "id",
    "req_id",
    "timestamp",
    "elapsed_ms",
    "port",
    "pid",
    "shm_name",
    "instance_version",
];

/// True when `key` is a dynamic field for the given corpus family.
///
/// `*_ts` suffixes are allowlisted by rule (recording timestamps). The family-specific
/// list is additive only.
#[must_use]
pub fn is_allowlisted(key: &str, family_extra: &[String]) -> bool {
    DEFAULT_ALLOWLIST.contains(&key)
        || key.ends_with("_ts")
        || family_extra.iter().any(|extra| extra == key)
}

/// Recursively normalize a JSON value: object keys sorted, allowlisted keys dropped,
/// arrays kept in order (order is behavior for SSE frames and ZMQ frames).
#[must_use]
pub fn normalize(value: &Value, family_extra: &[String]) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, child) in map {
                if is_allowlisted(key, family_extra) {
                    continue;
                }
                out.insert(key.clone(), normalize(child, family_extra));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| normalize(item, family_extra))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Compare two normalized values. Returns `None` when equal, otherwise a short reason.
#[must_use]
pub fn divergence_reason(expected: &Value, actual: &Value) -> Option<String> {
    if expected == actual {
        return None;
    }
    let expected_keys = required_keys(expected);
    let actual_keys = required_keys(actual);
    if expected_keys != actual_keys {
        let missing: Vec<&String> = expected_keys.difference(&actual_keys).copied().collect();
        let unexpected: Vec<&String> = actual_keys.difference(&expected_keys).copied().collect();
        if !missing.is_empty() || !unexpected.is_empty() {
            return Some(format!(
                "required field set differs: missing={missing:?} unexpected={unexpected:?}"
            ));
        }
    }
    Some("normalized values differ".to_string())
}

fn required_keys(value: &Value) -> std::collections::BTreeSet<&String> {
    match value {
        Value::Object(map) => map.keys().collect(),
        _ => std::collections::BTreeSet::new(),
    }
}

/// One recorded corpus entry.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CorpusEntry {
    pub id: String,
    pub component: String,
    pub kind: String,
    /// Path relative to the fixtures root.
    pub path: String,
    /// Optional expected-value file, relative to the fixtures root.
    #[serde(default)]
    pub expect: Option<String>,
    /// sha256 of the recorded file (frozen; drift means the recording was edited).
    #[serde(default)]
    pub sha256: Option<String>,
}

/// One append-only fixture shard registered by `fixtures/MANIFEST.json` (A12).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Shard {
    /// Path relative to the fixtures root (`manifests/p0.json`).
    pub path: String,
    /// sha256 of the shard file; any edit after recording is drift.
    pub sha256: String,
    /// Phase that owns the shard (`p0`..`p22`).
    pub phase: String,
}

/// `fixtures/MANIFEST.json` — schema 2 append-only shard index (A12 rule 1).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Manifest {
    pub schema: u32,
    /// Must equal `git rev-parse python-reference^{commit}` (never the tag object).
    pub git_commit: String,
    #[serde(default)]
    pub python_version: String,
    #[serde(default)]
    pub recorded_at: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub platform: BTreeMap<String, String>,
    /// Python dependency lock file and its sha256.
    #[serde(default)]
    pub deps_lock: BTreeMap<String, String>,
    /// Append-only shard index; every corpus entry lives in exactly one shard.
    pub shards: Vec<Shard>,
    /// Frozen count of files under `tests/` at the `python-reference` tag (p22 assertion).
    #[serde(default)]
    pub tests_files: u64,
    /// Frozen count of `capabilities/python-exempt.txt` entries.
    #[serde(default)]
    pub python_exempt_entries: u64,
}

/// One `fixtures/manifests/pN.json` shard payload.
#[derive(Debug, Clone, Deserialize)]
pub struct ShardFile {
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub corpus: Vec<CorpusEntry>,
    /// Minimum corpus size per kind (A12 rule 4).
    #[serde(default)]
    pub min_corpus: BTreeMap<String, usize>,
    /// Per-family additional allowlist entries.
    #[serde(default)]
    pub allowlist: BTreeMap<String, Vec<String>>,
}

/// Manifest index with every shard loaded and verified.
#[derive(Debug, Clone)]
pub struct ResolvedManifest {
    pub git_commit: String,
    pub corpus: Vec<CorpusEntry>,
    pub min_corpus: BTreeMap<String, usize>,
    pub allowlist: BTreeMap<String, Vec<String>>,
}

/// Per-kind corpus coverage result.
#[derive(Debug, Clone, Serialize)]
pub struct CorpusStatus {
    pub required: usize,
    pub found: usize,
    pub ok: bool,
}

/// Machine-readable check report (`out/conformance.json`).
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub component: String,
    /// Frozen `python-reference` commit the expectations were recorded from.
    pub git_commit: String,
    pub total: usize,
    pub checked: usize,
    pub divergences_required: usize,
    pub divergence_details: Vec<String>,
    pub unmapped_required: Vec<String>,
    pub fixtures_drift: usize,
    pub fixtures_drift_details: Vec<String>,
    pub fixtures_missing: usize,
    pub missing_details: Vec<String>,
    pub min_corpus_ok: bool,
    pub min_corpus: BTreeMap<String, CorpusStatus>,
    pub ok: bool,
}

/// Check options resolved from the CLI.
#[derive(Debug, Clone)]
pub struct CheckOptions {
    pub fixtures_root: PathBuf,
    pub manifest_path: PathBuf,
    pub component: String,
    pub actuals_root: Option<PathBuf>,
    pub strict_required: bool,
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let bytes = fs::read(path)?;
    let digest = Sha256::digest(&bytes);
    Ok(hex::encode(digest))
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    serde_json::from_str(&text).map_err(|err| format!("{}: {err}", path.display()))
}

/// Load the manifest index and every shard it registers.
///
/// The index is schema 2 (append-only shards); each shard sha256 is verified before its
/// corpus is merged, so an edited shard is a loud failure rather than silent drift.
pub fn load_manifest(path: &Path) -> Result<ResolvedManifest, String> {
    let text = fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|err| format!("{}: {err}", path.display()))?;
    if manifest.schema != 2 {
        return Err(format!("unsupported manifest schema {}", manifest.schema));
    }
    if manifest.git_commit.trim().is_empty() {
        return Err("manifest.git_commit is empty".to_string());
    }
    if manifest.shards.is_empty() {
        return Err("manifest.shards is empty".to_string());
    }

    let shard_root = path.parent().unwrap_or_else(|| Path::new("."));
    let mut corpus = Vec::new();
    let mut min_corpus: BTreeMap<String, usize> = BTreeMap::new();
    let mut allowlist: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for shard in &manifest.shards {
        if shard.phase.trim().is_empty() {
            return Err(format!("shard {}: phase is empty", shard.path));
        }
        let shard_path = shard_root.join(&shard.path);
        if !shard_path.is_file() {
            return Err(format!("missing shard: {}", shard.path));
        }
        let actual_sha =
            sha256_file(&shard_path).map_err(|err| format!("{}: {err}", shard_path.display()))?;
        if actual_sha != shard.sha256 {
            return Err(format!(
                "shard drifted: {} (expected {}, got {actual_sha})",
                shard.path, shard.sha256
            ));
        }
        let payload_text = fs::read_to_string(&shard_path)
            .map_err(|err| format!("{}: {err}", shard_path.display()))?;
        let payload: ShardFile = serde_json::from_str(&payload_text)
            .map_err(|err| format!("{}: {err}", shard_path.display()))?;
        if payload.schema != 2 {
            return Err(format!(
                "shard {}: unsupported schema {}",
                shard.path, payload.schema
            ));
        }
        if payload.phase != shard.phase {
            return Err(format!(
                "shard {}: phase {:?} != index {:?}",
                shard.path, payload.phase, shard.phase
            ));
        }
        if payload.corpus.is_empty() {
            return Err(format!("shard {}: corpus is empty", shard.path));
        }
        corpus.extend(payload.corpus);
        for (kind, required) in payload.min_corpus {
            let slot = min_corpus.entry(kind).or_insert(0);
            *slot = (*slot).max(required);
        }
        for (kind, extras) in payload.allowlist {
            allowlist.entry(kind).or_default().extend(extras);
        }
    }

    Ok(ResolvedManifest {
        git_commit: manifest.git_commit,
        corpus,
        min_corpus,
        allowlist,
    })
}

/// Run the check. Never writes to `fixtures/`.
pub fn check(options: &CheckOptions) -> Result<Report, String> {
    let manifest = load_manifest(&options.manifest_path)?;
    let mut report = Report {
        component: options.component.clone(),
        git_commit: manifest.git_commit.clone(),
        total: 0,
        checked: 0,
        divergences_required: 0,
        divergence_details: Vec::new(),
        unmapped_required: Vec::new(),
        fixtures_drift: 0,
        fixtures_drift_details: Vec::new(),
        fixtures_missing: 0,
        missing_details: Vec::new(),
        min_corpus_ok: false,
        min_corpus: BTreeMap::new(),
        ok: false,
    };

    for entry in &manifest.corpus {
        if options.component != "all" && entry.component != options.component {
            continue;
        }
        report.total += 1;
        let path = options.fixtures_root.join(&entry.path);
        if !path.is_file() {
            report.fixtures_missing += 1;
            report.missing_details.push(entry.id.clone());
            report.unmapped_required.push(entry.id.clone());
            continue;
        }
        if let Some(expected_sha) = &entry.sha256 {
            match sha256_file(&path) {
                Ok(actual_sha) => {
                    if &actual_sha != expected_sha {
                        report.fixtures_drift += 1;
                        report.fixtures_drift_details.push(format!(
                            "{}: expected {expected_sha}, got {actual_sha}",
                            entry.id
                        ));
                    }
                }
                Err(err) => {
                    return Err(format!("{}: {err}", path.display()));
                }
            }
        }
        if let (Some(expect_rel), Some(actuals_root)) = (&entry.expect, &options.actuals_root) {
            let actual_path = actuals_root.join(&entry.path);
            if actual_path.is_file() {
                let expected = normalize(
                    &read_json(&options.fixtures_root.join(expect_rel))?,
                    manifest
                        .allowlist
                        .get(&entry.kind)
                        .map_or(&[][..], Vec::as_slice),
                );
                let actual = normalize(
                    &read_json(&actual_path)?,
                    manifest
                        .allowlist
                        .get(&entry.kind)
                        .map_or(&[][..], Vec::as_slice),
                );
                if let Some(reason) = divergence_reason(&expected, &actual) {
                    report.divergences_required += 1;
                    report
                        .divergence_details
                        .push(format!("{}: {reason}", entry.id));
                }
                report.checked += 1;
            } else if options.strict_required {
                report.unmapped_required.push(entry.id.clone());
            }
        } else {
            report.checked += 1;
        }
    }

    let mut kind_counts: BTreeMap<String, usize> = BTreeMap::new();
    for entry in &manifest.corpus {
        if options.component == "all" || entry.component == options.component {
            *kind_counts.entry(entry.kind.clone()).or_insert(0) += 1;
        }
    }
    let mut min_corpus_ok = true;
    for (kind, required) in &manifest.min_corpus {
        let found = kind_counts.get(kind).copied().unwrap_or(0);
        let ok = found >= *required;
        min_corpus_ok &= ok;
        report.min_corpus.insert(
            kind.clone(),
            CorpusStatus {
                required: *required,
                found,
                ok,
            },
        );
    }
    report.min_corpus_ok = min_corpus_ok;
    report.ok = report.divergences_required == 0
        && report.fixtures_drift == 0
        && report.fixtures_missing == 0
        && report.min_corpus_ok
        && (!options.strict_required || report.unmapped_required.is_empty());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn no_extra() -> Vec<String> {
        Vec::new()
    }

    #[test]
    fn normalize_drops_dynamic_fields_and_keeps_required_ones() {
        let value = json!({
            "pid": 12,
            "created_ts": 1.5,
            "nested": {"port": 80, "name": "a"},
            "items": [{"req_id": "x", "value": 1}],
            "keep": true
        });
        let out = normalize(&value, &no_extra());
        assert_eq!(
            out,
            json!({"nested": {"name": "a"}, "items": [{"value": 1}], "keep": true})
        );
    }

    #[test]
    fn normalize_sorts_keys() {
        let value = json!({"b": 1, "a": 2});
        let out = normalize(&value, &no_extra());
        let keys: Vec<&String> = match &out {
            Value::Object(map) => map.keys().collect(),
            other => panic!("expected object, got {other:?}"),
        };
        assert_eq!(keys, vec!["a", "b"]);
    }

    #[test]
    fn one_field_diff_is_a_divergence() {
        let expected = normalize(&json!({"a": 1, "b": 2}), &no_extra());
        let actual = normalize(&json!({"a": 1}), &no_extra());
        let reason = divergence_reason(&expected, &actual).expect("must diverge");
        assert!(reason.contains("required field set differs"), "{reason}");
    }

    #[test]
    fn changed_value_is_a_divergence() {
        let expected = normalize(&json!({"a": 1}), &no_extra());
        let actual = normalize(&json!({"a": 2}), &no_extra());
        assert!(divergence_reason(&expected, &actual).is_some());
    }

    fn write_shard(dir: &Path, phase: &str, payload: Value) -> String {
        let shard_dir = dir.join("manifests");
        fs::create_dir_all(&shard_dir).expect("create shard dir");
        let shard_path = shard_dir.join(format!("{phase}.json"));
        fs::write(&shard_path, payload.to_string()).expect("write shard");
        sha256_file(&shard_path).expect("hash shard")
    }

    fn write_index(dir: &Path, shard_sha: &str) -> PathBuf {
        let manifest = json!({
            "schema": 2,
            "git_commit": "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
            "shards": [{"path": "manifests/p0.json", "sha256": shard_sha, "phase": "p0"}]
        });
        let manifest_path = dir.join("MANIFEST.json");
        fs::write(&manifest_path, manifest.to_string()).expect("write manifest");
        manifest_path
    }

    #[test]
    fn empty_shard_corpus_is_rejected() {
        let dir = std::env::temp_dir().join("motor-conformance-empty-corpus");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let shard_sha = write_shard(
            &dir,
            "p0",
            json!({"schema": 2, "phase": "p0", "corpus": [], "min_corpus": {"config": 3}}),
        );
        let manifest_path = write_index(&dir, &shard_sha);
        let result = check(&CheckOptions {
            fixtures_root: dir.clone(),
            manifest_path,
            component: "all".to_string(),
            actuals_root: None,
            strict_required: true,
        });
        assert!(result.is_err(), "empty corpus must be a loud failure");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drifted_shard_is_rejected() {
        let dir = std::env::temp_dir().join("motor-conformance-drifted-shard");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let shard_sha = write_shard(
            &dir,
            "p0",
            json!({
                "schema": 2,
                "phase": "p0",
                "corpus": [{"id": "x", "component": "config", "kind": "config", "path": "x.json"}]
            }),
        );
        // Index promises the pre-edit sha; the test rewrites the shard afterwards.
        let manifest_path = write_index(&dir, &shard_sha);
        let shard_path = dir.join("manifests/p0.json");
        let mut edited = fs::read_to_string(&shard_path).expect("read shard");
        edited.push('\n');
        fs::write(&shard_path, edited).expect("edit shard");
        let result = check(&CheckOptions {
            fixtures_root: dir.clone(),
            manifest_path,
            component: "all".to_string(),
            actuals_root: None,
            strict_required: true,
        });
        assert!(
            result.unwrap_err().contains("shard drifted"),
            "edited shard must be reported as drift"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
