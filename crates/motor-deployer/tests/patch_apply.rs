// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p20 batch B: `patch_apply*.py` parity.
//!
//! The Python sources are parsed with `ast.literal_eval` (no import, so the
//! `import vllm` line cannot fail the test) and every frozen table — target
//! versions, spec order, markers and the 0.30/0.32 store maps — is compared
//! with the Rust constants. Failure semantics are exercised against a fake
//! `patch` binary.

#![cfg(feature = "tools")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use motor_deployer::tools::patch::{
    detect, is_patched, normalize_vllm_version, python_source_plausible, run_all,
    store_specs_for_version, version_is_target, Detected, PatchSpec, MULTI_CONNECTOR_SPECS,
    MULTI_CONNECTOR_TARGET_VERSIONS, SHUFFLE_SPECS, SHUFFLE_TARGET_VERSIONS, STORE_CONNECTOR_SPEC,
    STORE_CONNECTOR_TARGET_VERSIONS, STORE_CPU_EVENT_SPEC, STORE_CPU_EVENT_SPEC_V032,
    STORE_DEFAULT_SPECS, STORE_METADATA_SPEC_V032, STORE_V030_SPECS, STORE_V032_SPECS,
};

#[cfg(unix)]
use motor_deployer::tools::patch::{
    apply_one, run_multi_connector, run_shuffle, run_store_connector, PatchOutcome,
    STORE_CONNECTOR_SPEC_V032,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root")
        .to_path_buf()
}

fn python() -> String {
    if let Ok(explicit) = std::env::var("MOTOR_INTEROP_PYTHON") {
        if !explicit.is_empty() {
            return explicit;
        }
    }
    for candidate in ["python3", "python"] {
        // `ast.Constant` and `importlib.metadata` are 3.8+; older hosts often
        // ship a 3.7 `python3` next to a modern `python`.
        let probe = Command::new(candidate)
            .args([
                "-c",
                "import sys; raise SystemExit(0 if sys.version_info >= (3, 8) else 1)",
            ])
            .output();
        if probe.map(|output| output.status.success()).unwrap_or(false) {
            return candidate.to_string();
        }
    }
    panic!("p20 patch parity needs Python >= 3.8 on PATH");
}

fn python_stdout(script: &str, args: &[&str]) -> String {
    let output = Command::new(python())
        .arg("-I")
        .arg("-c")
        .arg(script)
        .args(args)
        .output()
        .expect("spawn python");
    assert!(
        output.status.success(),
        "python failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf-8")
        .trim()
        .to_string()
}

const AST_SCRIPT: &str = r#"
import ast, json, sys
tree = ast.parse(open(sys.argv[1], encoding="utf-8").read())
wanted = {
    "TARGET_VLLM_VERSIONS", "PATCH_SPECS", "CONNECTOR_SPEC", "CPU_EVENT_SPEC",
    "CPU_EVENT_SPEC_V030", "METADATA_SPEC_V032", "CONNECTOR_SPEC_V032",
    "CPU_EVENT_SPEC_V032", "VERSION_PATCH_SPECS",
}

def resolve(node, env):
    if isinstance(node, ast.Name):
        return env[node.id]
    if isinstance(node, ast.List):
        return [resolve(item, env) for item in node.elts]
    if isinstance(node, ast.Tuple):
        return tuple(resolve(item, env) for item in node.elts)
    if isinstance(node, ast.Dict):
        return {resolve(key, env): resolve(value, env)
                for key, value in zip(node.keys, node.values)}
    if isinstance(node, ast.Constant):
        return node.value
    raise ValueError("unsupported node")

env = {}
for node in tree.body:
    if isinstance(node, ast.Assign) and len(node.targets) == 1:
        target = node.targets[0]
        if isinstance(target, ast.Name):
            try:
                env[target.id] = resolve(node.value, env)
            except (ValueError, KeyError):
                continue
values = {name: env[name] for name in wanted if name in env}
print(json.dumps(values, sort_keys=True))
"#;

/// p22 deletes `examples/deployer/**/*.py`; the frozen reference lives in the
/// `python-reference` tag (A37). Materialise it in a scratch file for the
/// Python-reference parity checks.
fn reference_copy(relative: &str) -> PathBuf {
    let root = repo_root();
    let object = format!("python-reference:{}", relative);
    let output = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["show", &object])
        .output()
        .expect("git show python-reference");
    assert!(
        output.status.success(),
        "cannot read {object}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let scratch = std::env::temp_dir().join(format!(
        "p22-ref-{}-{}.py",
        std::process::id(),
        relative.replace(['/', '\\'], "_")
    ));
    fs::write(&scratch, &output.stdout).expect("write reference copy");
    scratch
}

fn python_tables(relative: &str) -> String {
    let scratch = reference_copy(relative);
    let result = python_stdout(AST_SCRIPT, &[scratch.to_str().expect("utf-8 path")]);
    let _ = fs::remove_file(&scratch);
    result
}

fn specs_json(specs: &[PatchSpec]) -> String {
    let rows: Vec<String> = specs
        .iter()
        .map(|spec| {
            format!(
                "[{}, {}, {}]",
                json_string(spec.rel_path),
                json_string(spec.patch_file),
                json_string(spec.marker)
            )
        })
        .collect();
    format!("[{}]", rows.join(", "))
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            _ => out.push(character),
        }
    }
    out.push('"');
    out
}

fn spec_json(spec: &PatchSpec) -> String {
    format!(
        "[{}, {}, {}]",
        json_string(spec.rel_path),
        json_string(spec.patch_file),
        json_string(spec.marker)
    )
}

fn version_list_json(values: &[&str]) -> String {
    let rows: Vec<String> = values.iter().map(|value| json_string(value)).collect();
    format!("[{}]", rows.join(", "))
}

#[test]
fn shuffle_tables_match_the_python_reference() {
    let python = python_tables("examples/deployer/patch/patch_apply_shuffle_safetensors.py");
    let expected_versions = format!(
        "\"TARGET_VLLM_VERSIONS\": {}",
        version_list_json(&SHUFFLE_TARGET_VERSIONS)
    );
    assert!(python.contains(&expected_versions), "{python}");
    let expected_specs = format!("\"PATCH_SPECS\": {}", specs_json(&SHUFFLE_SPECS));
    assert!(python.contains(&expected_specs), "{python}");
}

#[test]
fn multi_connector_tables_match_the_python_reference() {
    let python = python_tables("examples/deployer/patch/patch_apply_ascend_multi_connector.py");
    assert!(
        python.contains(&format!(
            "\"TARGET_VLLM_VERSIONS\": {}",
            version_list_json(&MULTI_CONNECTOR_TARGET_VERSIONS)
        )),
        "{python}"
    );
    assert!(
        python.contains(&format!(
            "\"PATCH_SPECS\": {}",
            specs_json(&MULTI_CONNECTOR_SPECS)
        )),
        "{python}"
    );
}

#[test]
fn store_connector_tables_match_the_python_reference() {
    let python = python_tables("examples/deployer/patch/patch_apply_ascend_store_connector.py");
    assert!(
        python.contains(&format!(
            "\"TARGET_VLLM_VERSIONS\": {}",
            version_list_json(&STORE_CONNECTOR_TARGET_VERSIONS)
        )),
        "{python}"
    );
    assert!(
        python.contains(&format!(
            "\"PATCH_SPECS\": {}",
            specs_json(&STORE_DEFAULT_SPECS)
        )),
        "{python}"
    );
    assert!(
        python.contains(&format!(
            "\"CONNECTOR_SPEC\": {}",
            spec_json(&STORE_CONNECTOR_SPEC)
        )),
        "{python}"
    );
    assert!(
        python.contains(&format!(
            "\"CPU_EVENT_SPEC\": {}",
            spec_json(&STORE_CPU_EVENT_SPEC)
        )),
        "{python}"
    );
    assert!(
        python.contains(&format!(
            "\"METADATA_SPEC_V032\": {}",
            spec_json(&STORE_METADATA_SPEC_V032)
        )),
        "{python}"
    );
    assert!(
        python.contains(&format!(
            "\"CPU_EVENT_SPEC_V032\": {}",
            spec_json(&STORE_CPU_EVENT_SPEC_V032)
        )),
        "{python}"
    );
    let version_map = format!(
        "\"VERSION_PATCH_SPECS\": {{\"0.30.0\": {}, \"0.32.0\": {}}}",
        specs_json(&STORE_V030_SPECS),
        specs_json(&STORE_V032_SPECS)
    );
    assert!(python.contains(&version_map), "{python}");
}

#[test]
fn normalize_matches_the_python_function() {
    let path = reference_copy("examples/deployer/patch/patch_apply_ascend_store_connector.py");
    let script = r#"
import importlib.util, json, sys
spec = importlib.util.spec_from_file_location("store_patch", sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
versions = sys.argv[2:]
print(json.dumps([module.normalize_vllm_version(value) for value in versions]))
"#;
    let versions = [
        "0.32.0+empty",
        "0.30.0-rc1",
        "0.20.2",
        "0.31.0",
        "0.26.0rc2",
    ];
    let mut args: Vec<&str> = vec![path.to_str().expect("utf-8 path")];
    args.extend(versions);
    let python = python_stdout(script, &args);
    let _ = fs::remove_file(&path);
    let expected: Vec<String> = versions
        .iter()
        .map(|value| json_string(normalize_vllm_version(value)))
        .collect();
    assert_eq!(python, format!("[{}]", expected.join(", ")));
}

#[test]
fn store_spec_selection_follows_the_version_map() {
    assert_eq!(store_specs_for_version("0.32.0"), &STORE_V032_SPECS);
    assert_eq!(store_specs_for_version("0.32.0+empty"), &STORE_V032_SPECS);
    assert_eq!(store_specs_for_version("0.30.0-rc1"), &STORE_V030_SPECS);
    assert_eq!(store_specs_for_version("0.26.0"), &STORE_DEFAULT_SPECS);
    let v032 = store_specs_for_version("0.32.0");
    assert_eq!(v032[0], STORE_METADATA_SPEC_V032);
    assert!(version_is_target(
        "0.26.0+empty",
        &STORE_CONNECTOR_TARGET_VERSIONS
    ));
    assert!(!version_is_target(
        "0.31.0",
        &STORE_CONNECTOR_TARGET_VERSIONS
    ));
}

#[test]
fn lexical_python_check_rejects_truncated_sources() {
    assert!(python_source_plausible("x = 1\n"));
    assert!(python_source_plausible("def f():\n    return 'a#b'\n"));
    assert!(python_source_plausible("s = '''multi\nline'''\n"));
    assert!(!python_source_plausible("x = 'unterminated\n"));
    assert!(!python_source_plausible("def f(:\n    pass\n"));
    assert!(!python_source_plausible("x = (1 + 2\n"));
    assert!(!python_source_plausible(""));
}

#[test]
fn marker_guard_requires_valid_source() {
    let marker = "# motor-patch: kv-events proxy (do not remove)";
    let valid = format!("{marker}\nx = 1\n");
    assert!(is_patched(&valid, marker));
    let broken = format!("{marker}\nx = (\n");
    assert!(!is_patched(&broken, marker));
    assert!(!is_patched("x = 1\n", marker));
}

#[test]
fn detect_reads_the_dist_info_metadata() {
    let dir = temp_dir("detect");
    fs::create_dir_all(dir.join("vllm")).expect("vllm dir");
    fs::create_dir_all(dir.join("vllm_ascend")).expect("ascend dir");
    let dist = dir.join("vllm-0.32.0+empty.dist-info");
    fs::create_dir_all(&dist).expect("dist-info");
    fs::write(
        dist.join("METADATA"),
        "Metadata-Version: 2.1\nName: vllm\nVersion: 0.32.0+empty\n",
    )
    .expect("metadata");
    let detected = detect(std::slice::from_ref(&dir));
    assert_eq!(detected.vllm_version.as_deref(), Some("0.32.0+empty"));
    assert_eq!(detected.vllm_root, Some(dir.join("vllm")));
    assert_eq!(detected.vllm_ascend_root, Some(dir.join("vllm_ascend")));
    let absent = detect(&[dir.join("missing")]);
    assert_eq!(absent, Detected::default());
}

#[test]
fn orchestrator_skips_when_vllm_is_absent() {
    let dir = temp_dir("absent");
    let (reports, code) = run_all(&Detected::default(), &dir, None);
    assert!(reports.is_empty());
    assert_eq!(code, 0);
}

#[test]
fn orchestrator_fails_when_patch_is_missing() {
    let dir = temp_dir("no-patch");
    let root = dir.join("site");
    fs::create_dir_all(root.join("vllm")).expect("vllm");
    fs::create_dir_all(root.join("vllm-0.20.2.dist-info")).expect("dist-info");
    fs::write(
        root.join("vllm-0.20.2.dist-info/METADATA"),
        "Version: 0.20.2\n",
    )
    .expect("metadata");
    let detected = detect(&[root]);
    let (reports, code) = run_all(&detected, &dir, None);
    assert_eq!(code, 1);
    assert!(reports.iter().any(|report| !report.failures.is_empty()));
}

#[cfg(unix)]
#[test]
fn shuffle_uses_fuzz_and_marks_already_patched_files() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("shuffle-run");
    let site = dir.join("site");
    let patch_dir = dir.join("patch");
    let version_dir = patch_dir.join("0.20.2");
    fs::create_dir_all(&version_dir).expect("version dir");
    let log = dir.join("patch.log");
    let fake = dir.join("fake-patch");
    fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\nexit 0\n",
            log.display()
        ),
    )
    .expect("fake patch");
    let mut permissions = fs::metadata(&fake).expect("meta").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).expect("chmod");

    for spec in &SHUFFLE_SPECS {
        let target = site.join(spec.rel_path);
        fs::create_dir_all(target.parent().expect("parent")).expect("target dir");
        fs::write(&target, "x = 1\n").expect("target");
        fs::write(version_dir.join(spec.patch_file), "diff\n").expect("patch file");
    }
    let report = run_shuffle("0.20.2+empty", &site, &patch_dir, &fake);
    assert!(report.applied);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.patched.len(), SHUFFLE_SPECS.len());
    let recorded = fs::read_to_string(&log).expect("patch log");
    assert_eq!(recorded.lines().count(), SHUFFLE_SPECS.len());
    for line in recorded.lines() {
        assert!(
            line.starts_with("-p0 --fuzz=500 --ignore-whitespace "),
            "{line}"
        );
    }

    // Non-target version skips without touching anything.
    let skipped = run_shuffle("0.26.0", &site, &patch_dir, &fake);
    assert!(!skipped.applied);

    // patch exits 1 but the marker is present and the file parses: skip.
    let failing = dir.join("patch-failing");
    fs::write(&failing, "#!/bin/sh\nexit 1\n").expect("failing patch");
    let mut permissions = fs::metadata(&failing).expect("meta").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&failing, permissions).expect("chmod");
    let target = site.join(SHUFFLE_SPECS[0].rel_path);
    fs::write(&target, "shuffle_safetensors_files\nx = 1\n").expect("patched target");
    let outcome = apply_one(
        &failing,
        &target,
        &version_dir.join(SHUFFLE_SPECS[0].patch_file),
        SHUFFLE_SPECS[0].marker,
        Some(500),
    );
    assert_eq!(outcome, PatchOutcome::AlreadyPatched);
}

#[cfg(unix)]
#[test]
fn multi_connector_does_not_pass_fuzz() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("multi-run");
    let ascend = dir.join("site/vllm_ascend");
    let patch_dir = dir.join("patch");
    fs::create_dir_all(&patch_dir).expect("patch dir");
    let log = dir.join("multi.log");
    let fake = dir.join("fake-patch");
    fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\nexit 0\n",
            log.display()
        ),
    )
    .expect("fake patch");
    let mut permissions = fs::metadata(&fake).expect("meta").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).expect("chmod");
    for spec in &MULTI_CONNECTOR_SPECS {
        let target = ascend.join(spec.rel_path);
        fs::create_dir_all(target.parent().expect("parent")).expect("target dir");
        fs::write(&target, "x = 1\n").expect("target");
        fs::write(patch_dir.join(spec.patch_file), "diff\n").expect("patch file");
    }
    let report = run_multi_connector("0.25.1", &ascend, &patch_dir, &fake);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    let recorded = fs::read_to_string(&log).expect("patch log");
    assert!(
        recorded.starts_with("-p0 --ignore-whitespace "),
        "{recorded}"
    );
    assert!(!recorded.contains("--fuzz"), "{recorded}");
}

#[cfg(unix)]
#[test]
fn store_connector_requires_v032_targets_but_skips_old_ones() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("store-run");
    let ascend = dir.join("site/vllm_ascend");
    let patch_dir = dir.join("patch");
    fs::create_dir_all(patch_dir.join("0.32.0")).expect("patch dirs");
    let fake = dir.join("fake-patch");
    fs::write(&fake, "#!/bin/sh\nexit 0\n").expect("fake patch");
    let mut permissions = fs::metadata(&fake).expect("meta").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).expect("chmod");
    for spec in &STORE_DEFAULT_SPECS {
        fs::write(patch_dir.join(spec.patch_file), "diff\n").expect("default patch");
    }
    for spec in &STORE_V032_SPECS {
        fs::write(patch_dir.join(spec.patch_file), "diff\n").expect("v032 patch");
    }

    // 0.20.2 targets absent: the reference logs "skip", not an error.
    let old = run_store_connector("0.20.2", &ascend, &patch_dir, &fake);
    assert!(old.applied);
    assert!(old.failures.is_empty(), "{:?}", old.failures);
    assert!(old.patched.is_empty());

    // 0.32.0 metadata target is required even when absent. The reference also
    // lists kv_transfer.py for 0.32.0, so create it to isolate metadata.
    let connector = ascend.join(STORE_CONNECTOR_SPEC_V032.rel_path);
    fs::create_dir_all(connector.parent().expect("parent")).expect("connector dir");
    fs::write(&connector, "x = 1\n").expect("connector");
    let cpu_event = ascend.join(STORE_CPU_EVENT_SPEC_V032.rel_path);
    fs::create_dir_all(cpu_event.parent().expect("parent")).expect("cpu event dir");
    fs::write(&cpu_event, "x = 1\n").expect("cpu event");
    let required = run_store_connector("0.32.0", &ascend, &patch_dir, &fake);
    assert!(required.applied);
    assert_eq!(required.failures.len(), 1, "{:?}", required.failures);
    assert!(required.failures[0].contains("required target not found"));
}

#[cfg(unix)]
#[test]
fn store_connector_reports_missing_patch_files() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("store-missing-patch");
    let ascend = dir.join("site/vllm_ascend");
    fs::create_dir_all(&ascend).expect("ascend");
    let fake = dir.join("fake-patch");
    fs::write(&fake, "#!/bin/sh\nexit 0\n").expect("fake patch");
    let mut permissions = fs::metadata(&fake).expect("meta").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).expect("chmod");
    let report = run_store_connector("0.20.2", &ascend, &dir.join("empty"), &fake);
    assert_eq!(report.failures.len(), STORE_DEFAULT_SPECS.len());
    assert!(report
        .failures
        .iter()
        .all(|failure| failure.contains("patch file not found")));
}

fn temp_dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("p20-patch-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("temp dir");
    path
}
