// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! PLAN §p20 细节 `pod_hooks`: the shipped Kubernetes hook argv is exactly the
//! argv kubelet will execute, and no role script or template emits a direct
//! Python Motor entry.

#![cfg(feature = "tools")]

use std::path::Path;

use motor_deployer::tools::pod_hooks::{self, PRESTOP_SH, PROBE_SH};

#[test]
fn probe_hook_argv_is_frozen() {
    assert_eq!(
        pod_hooks::probe_hook("startup"),
        vec![
            "bash".to_string(),
            "-c".to_string(),
            format!("{PROBE_SH} startup")
        ]
    );
    assert_eq!(
        pod_hooks::probe_hook("readiness"),
        vec![
            "bash".to_string(),
            "-c".to_string(),
            format!("{PROBE_SH} readiness")
        ]
    );
    assert_eq!(
        pod_hooks::probe_hook("liveness"),
        vec![
            "bash".to_string(),
            "-c".to_string(),
            format!("{PROBE_SH} liveness")
        ]
    );
}

#[test]
fn prestop_hook_argv_is_frozen() {
    assert_eq!(
        pod_hooks::prestop_hook(),
        vec!["bash".to_string(), "-c".to_string(), PRESTOP_SH.to_string()]
    );
}

#[test]
fn templates_match_the_hook_builders() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let audit = pod_hooks::audit(
        &root.join("examples/deployer/startup"),
        &root.join("examples/deployer/yaml_template"),
    )
    .expect("hook audit");
    assert!(
        audit.probe_hooks >= 12,
        "expected at least 12 probe hooks, found {}",
        audit.probe_hooks
    );
    assert!(
        audit.prestop_hooks >= 3,
        "expected at least 3 prestop hooks, found {}",
        audit.prestop_hooks
    );
    assert_eq!(audit.python_motor_refs, 0);
    assert_eq!(audit.python_probe_refs, 0);
    assert_eq!(audit.unguarded_ccae, 0);
}

#[test]
fn audit_rejects_an_unguarded_ccae_reporter() {
    let temp = std::env::temp_dir().join(format!("p20-ccae-{}", std::process::id()));
    let startup = temp.join("startup");
    let templates = temp.join("yaml_template");
    std::fs::create_dir_all(startup.join("roles")).expect("startup dir");
    std::fs::create_dir_all(&templates).expect("template dir");
    std::fs::write(
        startup.join("roles/coordinator.sh"),
        "python3 -m ccae_reporter.run Coordinator &\n",
    )
    .expect("write role");
    let error = pod_hooks::audit(&startup, &templates).expect_err("unguarded ccae must fail");
    assert!(error.contains("unguarded ccae_reporter"), "{error}");
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn audit_rejects_a_python_motor_entry() {
    let temp = std::env::temp_dir().join(format!("p20-pod-hooks-{}", std::process::id()));
    let startup = temp.join("startup");
    let templates = temp.join("yaml_template");
    std::fs::create_dir_all(startup.join("roles")).expect("startup dir");
    std::fs::create_dir_all(&templates).expect("template dir");
    std::fs::write(
        startup.join("roles/controller.sh"),
        "python3 -m motor.controller.main --config \"$USER_CONFIG_PATH\"\n",
    )
    .expect("write role");
    std::fs::write(
        templates.join("controller_template.yaml"),
        "command: [\"bash\", \"-c\", \"$CONFIGMAP_PATH/probe.sh startup\"]\n",
    )
    .expect("write template");
    let error = pod_hooks::audit(&startup, &templates).expect_err("direct python must fail");
    assert!(error.contains("direct Python Motor entry"), "{error}");
    let _ = std::fs::remove_dir_all(&temp);
}
