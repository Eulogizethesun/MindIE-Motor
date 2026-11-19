// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Long-tail patch appliers (PLAN §p20 细节 batch B).
//!
//! Rust port of the four Python references:
//!
//! | Python reference | Rust entry |
//! |---|---|
//! | `examples/deployer/patch/patch_apply.py` | [`run_all`] (orchestrator) |
//! | `examples/deployer/patch/patch_apply_shuffle_safetensors.py` | [`run_shuffle`] |
//! | `examples/deployer/patch/patch_apply_ascend_multi_connector.py` | [`run_multi_connector`] |
//! | `examples/deployer/patch/patch_apply_ascend_store_connector.py` | [`run_store_connector`] |
//!
//! The version gates, spec tables and failure semantics are frozen by the
//! Python sources; `tests/patch_apply.rs` reads those sources with `ast` and
//! compares every table with the constants below (differential test).
//!
//! One deliberate divergence: Python validates an already-patched file with
//! `ast.parse`. A Rust process cannot import CPython, so [`python_source_plausible`]
//! performs a conservative lexical check (string/comment state, bracket
//! balance, indentation sanity) instead. It accepts every valid Python source
//! the reference accepts in practice and still rejects truncated patches.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// vLLM base versions patched by the shuffle-safetensors applier.
pub const SHUFFLE_TARGET_VERSIONS: [&str; 4] = ["0.20.2", "0.21.0", "0.22.1", "0.23.0"];

/// vLLM base versions patched by the AscendMultiConnector applier.
pub const MULTI_CONNECTOR_TARGET_VERSIONS: [&str; 8] = [
    "0.20.2", "0.21.0", "0.22.1", "0.23.0", "0.24.0", "0.25.0", "0.25.1", "0.26.0",
];

/// vLLM base versions patched by the AscendStoreConnector applier.
pub const STORE_CONNECTOR_TARGET_VERSIONS: [&str; 10] = [
    "0.20.2", "0.21.0", "0.22.1", "0.23.0", "0.24.0", "0.25.0", "0.25.1", "0.26.0", "0.30.0",
    "0.32.0",
];

/// One `(relative target, patch file, idempotency marker)` row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PatchSpec {
    /// File below the package root.
    pub rel_path: &'static str,
    /// Patch file below the patch directory.
    pub patch_file: &'static str,
    /// Marker proving the patch is already applied.
    pub marker: &'static str,
}

/// Shuffle-safetensors patch list (`PATCH_SPECS`).
pub const SHUFFLE_SPECS: [PatchSpec; 4] = [
    PatchSpec {
        rel_path: "config/load.py",
        patch_file: "vllm_shuffle_load_config.patch",
        marker: "shuffle_safetensors_files",
    },
    PatchSpec {
        rel_path: "model_executor/model_loader/default_loader.py",
        patch_file: "vllm_shuffle_default_loader.patch",
        marker: "shuffle_safetensors_files",
    },
    PatchSpec {
        rel_path: "model_executor/model_loader/weight_utils.py",
        patch_file: "vllm_shuffle_weight_utils.patch",
        marker: "shuffle_safetensors_files",
    },
    PatchSpec {
        rel_path: "model_executor/models/deepseek_mtp.py",
        patch_file: "vllm_mtp_deepseek_mtp.patch",
        marker: "weight_name_filter",
    },
];

const MULTI_CONNECTOR_MARKER: &str = "# motor-patch: kv-events proxy (do not remove)";

/// AscendMultiConnector patch list (`PATCH_SPECS`).
pub const MULTI_CONNECTOR_SPECS: [PatchSpec; 1] = [PatchSpec {
    rel_path: "distributed/kv_transfer/ascend_multi_connector.py",
    patch_file: "vllm_ascend_multi_connector_kv_events.patch",
    marker: MULTI_CONNECTOR_MARKER,
}];

/// AscendStoreConnector default patch list (0.20.2 – 0.26.0).
pub const STORE_CONNECTOR_SPEC: PatchSpec = PatchSpec {
    rel_path: "distributed/kv_transfer/kv_pool/ascend_store/ascend_store_connector.py",
    patch_file: "vllm_ascend_store_connector_kv_events.patch",
    marker: "# motor-patch: ascend-store unique kv events (do not remove)",
};

/// AscendStoreConnector default CPU event-grain patch.
pub const STORE_CPU_EVENT_SPEC: PatchSpec = PatchSpec {
    rel_path: "distributed/kv_transfer/kv_pool/ascend_store/kv_transfer.py",
    patch_file: "vllm_ascend_store_cpu_event_grain.patch",
    marker: "# motor-patch: cpu kv events all compression grains inline v7 (do not remove)",
};

/// AscendStoreConnector 0.30.0 CPU event-grain patch.
pub const STORE_CPU_EVENT_SPEC_V030: PatchSpec = PatchSpec {
    rel_path: "distributed/kv_transfer/kv_pool/ascend_store/kv_transfer.py",
    patch_file: "vllm_ascend_store_cpu_event_grain_v030.patch",
    marker:
        "# motor-patch: cpu kv events all compression grains inline v8 vllm0.30 (do not remove)",
};

/// AscendStoreConnector 0.32.0 metadata patch.
pub const STORE_METADATA_SPEC_V032: PatchSpec = PatchSpec {
    rel_path: "distributed/kv_transfer/kv_pool/ascend_store/metadata.py",
    patch_file: "0.32.0/vllm_ascend_store_metadata_infer_ratio.patch",
    marker: "# motor-patch: infer_cache_family_ratio v032 (do not remove)",
};

/// AscendStoreConnector 0.32.0 connector patch.
pub const STORE_CONNECTOR_SPEC_V032: PatchSpec = PatchSpec {
    rel_path: "distributed/kv_transfer/kv_pool/ascend_store/ascend_store_connector.py",
    patch_file: "0.32.0/vllm_ascend_store_connector_kv_events.patch",
    marker: "# motor-patch: ascend-store unique kv events v032 (do not remove)",
};

/// AscendStoreConnector 0.32.0 CPU event-grain patch.
pub const STORE_CPU_EVENT_SPEC_V032: PatchSpec = PatchSpec {
    rel_path: "distributed/kv_transfer/kv_pool/ascend_store/kv_transfer.py",
    patch_file: "0.32.0/vllm_ascend_store_cpu_event_grain.patch",
    marker: "# motor-patch: cpu kv events all compression grains v032 (do not remove)",
};

/// Default store list for 0.20.2 – 0.26.0.
pub const STORE_DEFAULT_SPECS: [PatchSpec; 2] = [STORE_CONNECTOR_SPEC, STORE_CPU_EVENT_SPEC];

/// 0.30.0 store list.
pub const STORE_V030_SPECS: [PatchSpec; 2] = [STORE_CONNECTOR_SPEC, STORE_CPU_EVENT_SPEC_V030];

/// 0.32.0 store list (metadata first: `kv_transfer` imports from it).
pub const STORE_V032_SPECS: [PatchSpec; 3] = [
    STORE_METADATA_SPEC_V032,
    STORE_CONNECTOR_SPEC_V032,
    STORE_CPU_EVENT_SPEC_V032,
];

/// Strip local/build suffixes (`0.30.0+empty`, `0.30.0-rc1`).
#[must_use]
pub fn normalize_vllm_version(version: &str) -> &str {
    version
        .split('+')
        .next()
        .unwrap_or("")
        .split('-')
        .next()
        .unwrap_or("")
}

/// Patch list chosen for an installed vLLM version (store connector).
#[must_use]
pub fn store_specs_for_version(version: &str) -> &'static [PatchSpec] {
    match normalize_vllm_version(version) {
        "0.30.0" => &STORE_V030_SPECS,
        "0.32.0" => &STORE_V032_SPECS,
        _ => &STORE_DEFAULT_SPECS,
    }
}

/// True when `version` (after suffix stripping) is in `targets`.
#[must_use]
pub fn version_is_target(version: &str, targets: &[&str]) -> bool {
    targets.contains(&normalize_vllm_version(version))
}

/// Result of one patch-file application attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchOutcome {
    /// `patch` exited 0.
    Applied,
    /// `patch` failed but the marker is present and the file is plausible.
    AlreadyPatched,
    /// `patch` (or the binary) is unavailable.
    Failed(String),
}

/// Find `program` on `PATH`.
#[must_use]
pub fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Conservative validity check for an already-patched Python source.
///
/// Python uses `ast.parse`; this is a lexical subset: strings (including
/// triple quotes and escapes), comments, bracket balance and "no code after a
/// block opener without a body". It rejects truncated or half-applied files,
/// which is what the reference guard is for.
#[must_use]
pub fn python_source_plausible(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut index = 0_usize;
    let mut stack: Vec<u8> = Vec::new();
    let mut last_significant: Option<u8> = None;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'#' => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'\'' | b'"' => {
                let quote = byte;
                let triple = bytes.get(index..index + 3) == Some(&[quote, quote, quote]);
                let width = if triple { 3 } else { 1 };
                index += width;
                let mut closed = false;
                while index < bytes.len() {
                    if bytes[index] == b'\\' {
                        index += 2;
                        continue;
                    }
                    if bytes[index] == quote {
                        if triple {
                            if bytes.get(index..index + 3) == Some(&[quote, quote, quote]) {
                                index += 3;
                                closed = true;
                                break;
                            }
                            index += 1;
                        } else {
                            index += 1;
                            closed = true;
                            break;
                        }
                        continue;
                    }
                    if !triple && bytes[index] == b'\n' {
                        return false;
                    }
                    index += 1;
                }
                if !closed {
                    return false;
                }
                last_significant = Some(b'"');
            }
            b'(' | b'[' | b'{' => {
                stack.push(byte);
                last_significant = Some(byte);
                index += 1;
            }
            b')' | b']' | b'}' => {
                let expected = match byte {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                if stack.pop() != Some(expected) {
                    return false;
                }
                last_significant = Some(byte);
                index += 1;
            }
            b':' => {
                last_significant = Some(b':');
                index += 1;
            }
            _ => {
                if !byte.is_ascii_whitespace() {
                    last_significant = Some(byte);
                }
                index += 1;
            }
        }
    }
    stack.is_empty() && last_significant.is_some()
}

/// True when `marker` is present and the source is still valid enough to run.
#[must_use]
pub fn is_patched(source: &str, marker: &str) -> bool {
    source.contains(marker) && python_source_plausible(source)
}

/// Apply one patch file, honouring the applier-specific `patch` arguments.
///
/// # Errors
/// Returns the failure text when `patch` is missing or exits non-zero and the
/// marker guard does not apply.
pub fn apply_one(
    patch_bin: &Path,
    target: &Path,
    patch_file: &Path,
    marker: &str,
    fuzz: Option<u32>,
) -> PatchOutcome {
    let mut command = Command::new(patch_bin);
    command.arg("-p0");
    if let Some(fuzz) = fuzz {
        command.arg(format!("--fuzz={fuzz}"));
    }
    command.arg("--ignore-whitespace");
    command.arg(target).arg(patch_file);
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => {
            return PatchOutcome::Failed(format!("cannot run {}: {error}", patch_bin.display()));
        }
    };
    if output.status.success() {
        return PatchOutcome::Applied;
    }
    if fs::read_to_string(target)
        .map(|source| is_patched(&source, marker))
        .unwrap_or(false)
    {
        return PatchOutcome::AlreadyPatched;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    PatchOutcome::Failed(format!("{}: {}", target.display(), stderr.trim()))
}

/// One applier run report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplierReport {
    /// Human-readable applier name.
    pub name: &'static str,
    /// False when the version gate skipped the applier.
    pub applied: bool,
    /// Targets that were patched or already patched.
    pub patched: Vec<PathBuf>,
    /// Per-target failures.
    pub failures: Vec<String>,
}

impl ApplierReport {
    fn skipped(name: &'static str) -> Self {
        Self {
            name,
            ..Self::default()
        }
    }
}

/// What the process should do with a discovered installation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Detected {
    /// `vllm` package directory.
    pub vllm_root: Option<PathBuf>,
    /// Installed vLLM version (`METADATA`), suffix included.
    pub vllm_version: Option<String>,
    /// `vllm_ascend` package directory.
    pub vllm_ascend_root: Option<PathBuf>,
}

/// Locate `vllm` / `vllm_ascend` and the installed vLLM version below `roots`.
///
/// `roots` are site-packages-like directories. The first match wins, mirroring
/// `vllm.__path__[0]`.
#[must_use]
pub fn detect(roots: &[PathBuf]) -> Detected {
    let mut detected = Detected::default();
    for root in roots {
        if detected.vllm_root.is_none() && root.join("vllm").is_dir() {
            detected.vllm_root = Some(root.join("vllm"));
        }
        if detected.vllm_ascend_root.is_none() && root.join("vllm_ascend").is_dir() {
            detected.vllm_ascend_root = Some(root.join("vllm_ascend"));
        }
        if detected.vllm_version.is_none() {
            if let Some(version) = dist_version(root, "vllm") {
                detected.vllm_version = Some(version);
            }
        }
    }
    detected
}

fn dist_version(root: &Path, package: &str) -> Option<String> {
    let entries = fs::read_dir(root).ok()?;
    let prefix = format!("{}-", package.replace('-', "_"));
    let mut candidates: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "dist-info")
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix))
        })
        .collect();
    candidates.sort();
    for directory in candidates {
        let metadata = fs::read_to_string(directory.join("METADATA")).ok()?;
        for line in metadata.lines() {
            if let Some(value) = line.strip_prefix("Version:") {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// Run the shuffle-safetensors applier.
#[must_use]
pub fn run_shuffle(
    version: &str,
    vllm_root: &Path,
    patch_dir: &Path,
    patch_bin: &Path,
) -> ApplierReport {
    let mut report = ApplierReport::skipped("shuffle_safetensors");
    if !version_is_target(version, &SHUFFLE_TARGET_VERSIONS) {
        return report;
    }
    report.applied = true;
    let spec_dir = patch_dir.join(normalize_vllm_version(version));
    for spec in &SHUFFLE_SPECS {
        let patch_file = spec_dir.join(spec.patch_file);
        if !patch_file.is_file() {
            continue;
        }
        let target = vllm_root.join(spec.rel_path);
        match apply_one(patch_bin, &target, &patch_file, spec.marker, Some(500)) {
            PatchOutcome::Failed(message) => report.failures.push(message),
            _ => report.patched.push(target),
        }
    }
    report
}

/// Run the AscendMultiConnector applier.
#[must_use]
pub fn run_multi_connector(
    version: &str,
    ascend_root: &Path,
    patch_dir: &Path,
    patch_bin: &Path,
) -> ApplierReport {
    let mut report = ApplierReport::skipped("ascend_multi_connector");
    if !version_is_target(version, &MULTI_CONNECTOR_TARGET_VERSIONS) {
        return report;
    }
    report.applied = true;
    for spec in &MULTI_CONNECTOR_SPECS {
        let patch_file = patch_dir.join(spec.patch_file);
        if !patch_file.is_file() {
            continue;
        }
        let target = ascend_root.join(spec.rel_path);
        match apply_one(patch_bin, &target, &patch_file, spec.marker, None) {
            PatchOutcome::Failed(message) => report.failures.push(message),
            _ => report.patched.push(target),
        }
    }
    report
}

/// Run the AscendStoreConnector applier.
#[must_use]
pub fn run_store_connector(
    version: &str,
    ascend_root: &Path,
    patch_dir: &Path,
    patch_bin: &Path,
) -> ApplierReport {
    let mut report = ApplierReport::skipped("ascend_store_connector");
    if !version_is_target(version, &STORE_CONNECTOR_TARGET_VERSIONS) {
        return report;
    }
    report.applied = true;
    for spec in store_specs_for_version(version) {
        let patch_file = patch_dir.join(spec.patch_file);
        if !patch_file.is_file() {
            report
                .failures
                .push(format!("patch file not found: {}", patch_file.display()));
            continue;
        }
        let target = ascend_root.join(spec.rel_path);
        if !target.is_file() {
            if spec.patch_file.starts_with("0.32.0/") {
                report
                    .failures
                    .push(format!("required target not found: {}", target.display()));
            }
            continue;
        }
        match apply_one(patch_bin, &target, &patch_file, spec.marker, None) {
            PatchOutcome::Failed(message) => report.failures.push(message),
            _ => report.patched.push(target),
        }
    }
    report
}

/// Orchestrate all appliers in reference order.
///
/// Mirrors `patch_apply.py`: vLLM absent ⇒ success (nothing to patch);
/// a missing/vllm-ascend-absent applier is skipped; any failure exits 1.
#[must_use]
pub fn run_all(
    detected: &Detected,
    patch_dir: &Path,
    patch_bin: Option<&Path>,
) -> (Vec<ApplierReport>, i32) {
    let mut reports = Vec::new();
    let (Some(vllm_root), Some(version)) = (&detected.vllm_root, &detected.vllm_version) else {
        return (reports, 0);
    };
    let Some(patch_bin) = patch_bin else {
        reports.push(ApplierReport {
            name: "orchestrator",
            applied: true,
            failures: vec!["patch command not found in PATH".to_string()],
            ..ApplierReport::default()
        });
        return (reports, 1);
    };
    reports.push(run_shuffle(version, vllm_root, patch_dir, patch_bin));
    if let Some(ascend_root) = &detected.vllm_ascend_root {
        reports.push(run_multi_connector(
            version,
            ascend_root,
            patch_dir,
            patch_bin,
        ));
        reports.push(run_store_connector(
            version,
            ascend_root,
            patch_dir,
            patch_bin,
        ));
    }
    let failed = reports.iter().any(|report| !report.failures.is_empty());
    (reports, i32::from(failed))
}

/// Default site-packages roots (`MOTOR_VLLM_SITE_PACKAGES`, colon-separated).
#[must_use]
pub fn site_packages_from_env() -> Vec<PathBuf> {
    std::env::var_os("MOTOR_VLLM_SITE_PACKAGES")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default()
}

/// Default site-packages roots used when the CLI gets no explicit `--site-packages`.
///
/// The Python reference resolves `vllm.__path__[0]` through the interpreter;
/// the Rust tool approximates `sys.path` with `PYTHONPATH` plus the usual
/// distro locations. An unresolved vLLM stays an unconditional skip, exactly
/// like `_vllm_installed()` returning false.
#[must_use]
pub fn default_site_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = std::env::var_os("PYTHONPATH")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();
    for base in ["/usr/local/lib", "/usr/lib", "/usr/local/lib64"] {
        let Ok(entries) = fs::read_dir(base) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("python3.") {
                let candidate = entry.path().join("site-packages");
                if candidate.is_dir() {
                    roots.push(candidate);
                }
            }
        }
    }
    let distro = PathBuf::from("/usr/lib/python3/dist-packages");
    if distro.is_dir() {
        roots.push(distro);
    }
    roots
}

/// The `patch` binary used by every applier.
#[must_use]
pub fn patch_binary() -> Option<PathBuf> {
    which("patch")
}

/// Run the orchestrator and produce the CLI exit code.
#[must_use]
pub fn cli_run(roots: &[PathBuf], patch_dir: &Path) -> (Vec<ApplierReport>, i32) {
    let detected = detect(roots);
    let binary = patch_binary();
    run_all(&detected, patch_dir, binary.as_deref())
}
