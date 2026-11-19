// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p20 batch B: `log_monitor.py` parity.
//!
//! The Python reference is the contract. The differential tests shell out to a
//! `python`/`python3` interpreter (the same one `linux-gate` uses) and compare
//! `configparser` results and `datetime` formatting with the Rust port.

#![cfg(feature = "tools")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use motor_deployer::tools::log_collect::{
    allocate_unique_log_path, backoff_delay, classify_outcome, is_absolute, lexical_normalize,
    parse_ini, read_config, resolve_out_base, session_dir, since_time, strip_ansi, utc_stamp,
    Backoff, LogSettings, MonitorConfig, PullOutcome, RotatingFile, BACKOFF_MAX_SECONDS,
    QUIET_FOLLOW_SECONDS,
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
    panic!("p20 log_collect parity needs Python >= 3.8 on PATH");
}

fn python_json(script: &str, args: &[&str]) -> String {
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

fn temp_dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("p20-log-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("temp dir");
    path
}

#[test]
fn shipped_config_matches_python_configparser() {
    let config = repo_root().join("examples/deployer/log_collect/log_config.ini");
    let settings = read_config(&fs::read_to_string(&config).expect("read config")).expect("parse");
    assert_eq!(settings.name_space, "");
    assert_eq!(settings.out_path, "./log/");
    assert_eq!(settings.max_log_size, 10_000_000);
    assert_eq!(settings.backup_count, 10);

    let script = r#"
import configparser, json, sys
config = configparser.ConfigParser()
assert config.read(sys.argv[1])
section = config["LogSetting"]
values = {key: section.get(key) for key in section}
values["max_log_size"] = section.getint("max_log_size", 10000000)
values["backup_count"] = section.getint("backup_count", 10)
screen = (section.get("name_space") or "").strip()
out = ((section.get("out_path") or "").strip() or "./log/")
print(json.dumps({"name_space": screen, "out_path": out,
                  "max_log_size": values["max_log_size"],
                  "backup_count": values["backup_count"]}))
"#;
    let python = python_json(script, &[config.to_str().expect("path")]);
    assert_eq!(
        python,
        format!(
            "{{\"name_space\": \"{}\", \"out_path\": \"{}\", \"max_log_size\": {}, \"backup_count\": {}}}",
            settings.name_space, settings.out_path, settings.max_log_size, settings.backup_count
        )
    );
}

#[test]
fn edge_case_config_matches_python_configparser() {
    let dir = temp_dir("edge-config");
    let config = dir.join("edge.ini");
    let text = "[LogSetting]\nname_space =  demo-ns  \nout_path =\nmax_log_size = +2048\n\
                backup_count = 0\n; a comment\n# another comment\n[DEFAULT]\nout_path = ./ignored/\n";
    fs::write(&config, text).expect("write config");
    let settings = read_config(text).expect("parse");
    assert_eq!(settings.name_space, "demo-ns");
    assert_eq!(settings.out_path, "./log/");
    assert_eq!(settings.max_log_size, 2048);
    assert_eq!(settings.backup_count, 0);

    let script = r#"
import configparser, json, sys
config = configparser.ConfigParser()
config.read(sys.argv[1])
section = config["LogSetting"]
print(json.dumps({
  "name_space": (section.get("name_space") or "").strip(),
  "out_path": ((section.get("out_path") or "").strip() or "./log/"),
  "max_log_size": section.getint("max_log_size", 10000000),
  "backup_count": section.getint("backup_count", 10),
}))
"#;
    let python = python_json(script, &[config.to_str().expect("path")]);
    assert_eq!(
        python,
        format!(
            "{{\"name_space\": \"{}\", \"out_path\": \"{}\", \"max_log_size\": {}, \"backup_count\": {}}}",
            settings.name_space, settings.out_path, settings.max_log_size, settings.backup_count
        )
    );
}

#[test]
fn config_rejections_match_python_exit_codes() {
    assert!(
        read_config("[Other]\nkey = 1\n").is_err(),
        "missing section"
    );
    assert!(read_config("[LogSetting]\nmax_log_size = nope\n").is_err());
    assert!(read_config("[LogSetting]\nmax_log_size = 0\n").is_err());
    assert!(read_config("[LogSetting]\nbackup_count = -1\n").is_err());
    let duplicate = parse_ini("[LogSetting]\nkey = 1\nkey = 2\n");
    assert!(
        duplicate.is_err(),
        "configparser strict=True rejects duplicates"
    );
}

#[test]
fn ansi_escapes_are_stripped_like_the_reference_regex() {
    assert_eq!(strip_ansi("\u{1b}[32mgreen\u{1b}[0m text"), "green text");
    assert_eq!(strip_ansi("plain"), "plain");
    assert_eq!(strip_ansi("a\u{1b}[1;31mb\u{1b}[0mc"), "abc");
    // Not an SGR sequence: the ESC is preserved rather than eaten.
    assert_eq!(strip_ansi("\u{1b}[2Jclear"), "\u{1b}[2Jclear");
}

#[test]
fn pull_outcome_classification_uses_the_quiet_window() {
    assert_eq!(
        classify_outcome(true, Duration::from_secs(0)),
        PullOutcome::Wrote
    );
    assert_eq!(
        classify_outcome(false, Duration::from_secs(QUIET_FOLLOW_SECONDS)),
        PullOutcome::Quiet
    );
    assert_eq!(
        classify_outcome(false, Duration::from_secs(QUIET_FOLLOW_SECONDS - 1)),
        PullOutcome::Failed
    );
}

#[test]
fn backoff_doubles_caps_and_resets_after_the_window() {
    let schedule: Vec<u64> = (0..8).map(backoff_delay).collect();
    assert_eq!(schedule, vec![2, 4, 8, 16, 32, 64, 120, 120]);
    assert_eq!(backoff_delay(u32::MAX), BACKOFF_MAX_SECONDS);

    let mut backoff = Backoff::default();
    let start = Instant::now();
    assert_eq!(backoff.next_delay("pod", start), 2);
    assert_eq!(backoff.next_delay("pod", start + Duration::from_secs(1)), 4);
    assert_eq!(backoff.next_delay("pod", start + Duration::from_secs(2)), 8);
    // Past the window the counter restarts at zero.
    assert_eq!(
        backoff.next_delay("pod", start + Duration::from_secs(61)),
        2
    );
    assert_eq!(backoff.count("pod"), Some(0));
}

#[test]
fn unique_log_slots_skip_existing_files() {
    let dir = temp_dir("unique-slot");
    fs::write(dir.join("pod_node_0.log"), b"old").expect("seed 0");
    fs::write(dir.join("pod_node_1.log"), b"old").expect("seed 1");
    let (path, index) =
        allocate_unique_log_path(&dir, "pod", "node", 0, |candidate| candidate.exists());
    assert_eq!(index, 2);
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some("pod_node_2.log")
    );
    let inferred = allocate_unique_log_path(&dir, "pod", "node", 0, |candidate| {
        lexical_normalize(candidate).exists()
    });
    assert_eq!(inferred.1, 2);
}

#[test]
fn utc_and_since_time_match_python_datetime() {
    let script = r#"
import datetime, json, sys
epochs = [int(value) for value in sys.argv[1:]]
out = []
for epoch in epochs:
    stamp = datetime.datetime.fromtimestamp(epoch, datetime.timezone.utc).strftime("%Y%m%d_%H%M%S")
    since = (datetime.datetime.fromtimestamp(epoch, datetime.timezone.utc)
             - datetime.timedelta(seconds=2)).strftime("%Y-%m-%dT%H:%M:%SZ")
    out.append({"stamp": stamp, "since": since})
print(json.dumps(out))
"#;
    let epochs = [1_700_000_000_u64, 1_735_689_599, 951_782_400];
    let args: Vec<String> = epochs.iter().map(u64::to_string).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let json = python_json(script, &args);
    for (index, epoch) in epochs.iter().enumerate() {
        assert!(
            json.contains(&format!(
                "{{\"stamp\": \"{}\", \"since\": \"{}\"}}",
                utc_stamp(*epoch),
                since_time(*epoch, 2)
            )),
            "python datetime disagrees for epoch {epoch}: {json} (row {index})"
        );
    }
    assert_eq!(since_time(0, 0), "1970-01-01T00:00:00Z");
    assert_eq!(utc_stamp(0), "19700101_000000");
    assert_eq!(utc_stamp(1_700_000_000), "20231114_221320");
}

#[test]
fn argv_builders_match_the_python_subprocess_lists() {
    let kubectl = Path::new("/usr/bin/kubectl");
    let awk = Path::new("/usr/bin/awk");
    assert_eq!(
        motor_deployer::tools::log_collect::pod_node_argv(kubectl, "ns", "pod"),
        vec![
            "/usr/bin/kubectl",
            "get",
            "pod",
            "pod",
            "-n",
            "ns",
            "-o",
            "jsonpath={.spec.nodeName}"
        ]
    );
    assert_eq!(
        motor_deployer::tools::log_collect::pod_phase_argv(kubectl, "ns", "pod"),
        vec![
            "/usr/bin/kubectl",
            "get",
            "pod",
            "pod",
            "-n",
            "ns",
            "-o",
            "jsonpath={.status.phase}"
        ]
    );
    assert_eq!(
        motor_deployer::tools::log_collect::list_pods_argv(kubectl, "ns"),
        vec!["/usr/bin/kubectl", "get", "pods", "-n", "ns", "-o", "wide"]
    );
    assert_eq!(
        motor_deployer::tools::log_collect::pod_list_awk_argv(awk),
        vec!["/usr/bin/awk", "NR>1 {print $1}"]
    );
    assert_eq!(
        motor_deployer::tools::log_collect::pull_log_argv(
            kubectl,
            "ns",
            "pod",
            Some("2026-11-18T00:00:00Z")
        ),
        vec![
            "/usr/bin/kubectl",
            "logs",
            "-f",
            "-n",
            "ns",
            "pod",
            "--all-containers=true",
            "--since-time",
            "2026-11-18T00:00:00Z"
        ]
    );
}

#[test]
fn out_path_resolution_matches_os_path_normpath() {
    let base = Path::new("/opt/motor/examples/deployer/log_collect");
    assert_eq!(resolve_out_base(base, "./log/"), base.join("log"));
    assert_eq!(
        resolve_out_base(base, "../logs"),
        lexical_normalize(&base.join("../logs"))
    );
    #[cfg(unix)]
    assert_eq!(
        resolve_out_base(base, "/var/log/motor"),
        PathBuf::from("/var/log/motor")
    );
    assert!(is_absolute("/var/log"));
    assert!(!is_absolute("log"));
    assert_eq!(
        lexical_normalize(Path::new("a/./b/../c")),
        PathBuf::from("a/c")
    );
    assert_eq!(
        session_dir(Path::new("/tmp/out"), "20260101_000000"),
        PathBuf::from("/tmp/out/20260101_000000")
    );
}

#[test]
fn rotating_writer_keeps_numbered_backups() {
    let dir = temp_dir("rotate");
    let path = dir.join("pod_node_0.log");
    let mut writer = RotatingFile::open(&path, 10, 2).expect("open");
    writer.write_line("12345678").expect("first");
    writer.write_line("abcdefgh").expect("second");
    writer.write_line("ABCDEFGH").expect("third");
    assert_eq!(fs::read_to_string(&path).expect("current"), "ABCDEFGH\n");
    assert_eq!(
        fs::read_to_string(dir.join("pod_node_0.log.1")).expect("one"),
        "abcdefgh\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("pod_node_0.log.2")).expect("two"),
        "12345678\n"
    );
}

#[test]
fn monitor_config_resolves_the_session_directory() {
    let dir = temp_dir("monitor-config");
    let settings = LogSettings {
        name_space: "demo".to_string(),
        out_path: "./log/".to_string(),
        max_log_size: 1024,
        backup_count: 1,
    };
    let config = MonitorConfig::new(settings, &dir);
    let expected_base = lexical_normalize(&dir.join("log"));
    assert_eq!(config.target_log.parent(), Some(expected_base.as_path()));
}

#[cfg(unix)]
#[test]
fn pull_log_streams_through_a_fake_kubectl() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("fake-kubectl");
    let kubectl = dir.join("kubectl");
    fs::write(
        &kubectl,
        "#!/bin/sh\nprintf '\\033[32mline one\\033[0m\\nlast line\\n'\n",
    )
    .expect("write fake");
    let mut permissions = fs::metadata(&kubectl).expect("meta").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&kubectl, permissions).expect("chmod");

    let settings = LogSettings {
        name_space: "demo".to_string(),
        out_path: "./log/".to_string(),
        max_log_size: 1024,
        backup_count: 1,
    };
    let mut config = MonitorConfig::new(settings, &dir);
    config.kubectl = kubectl;
    let monitor = motor_deployer::tools::log_collect::LogMonitor::new(config);
    let target = dir.join("pod_node_0.log");
    let outcome = monitor.pull_log(
        "pod",
        &target,
        Duration::from_millis(20),
        Some("2026-01-01T00:00:00Z"),
    );
    assert_eq!(outcome, PullOutcome::Wrote);
    assert_eq!(
        fs::read_to_string(&target).expect("log"),
        "line one\nlast line\n"
    );

    // Immediate exit without output is FAILED, not QUIET.
    let silent = dir.join("kubectl-silent");
    fs::write(&silent, "#!/bin/sh\nexit 0\n").expect("write silent");
    let mut silent_permissions = fs::metadata(&silent).expect("meta").permissions();
    silent_permissions.set_mode(0o755);
    fs::set_permissions(&silent, silent_permissions).expect("chmod");
    let settings = LogSettings {
        name_space: "demo".to_string(),
        out_path: "./log/".to_string(),
        max_log_size: 1024,
        backup_count: 1,
    };
    let mut config = MonitorConfig::new(settings, &dir);
    config.kubectl = silent;
    let monitor = motor_deployer::tools::log_collect::LogMonitor::new(config);
    let outcome = monitor.pull_log(
        "pod",
        &dir.join("silent.log"),
        Duration::from_millis(20),
        None,
    );
    assert_eq!(outcome, PullOutcome::Failed);
}
