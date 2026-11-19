// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `bin/motor-tools` — startup-path helpers (PLAN §p20 细节 batch A).
//!
//! One binary, one subcommand per Python reference asset that used to live in
//! the ConfigMap. Keeping them off the ConfigMap is what makes the `.py` set
//! equal to the A17 exemption set.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use motor_deployer::tools::{
    env_render, hccl_tools, instance_config, log_collect, mooncake_config, patch, pod_hooks,
    startup_assets,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() -> &'static str {
    "usage: motor-tools <instance-config|hccl-tools|mooncake-config|set-env|startup-audit|log-collect|patch-apply> [args]"
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("motor-tools {VERSION}");
        return;
    }
    let Some(command) = args.first().map(String::as_str) else {
        eprintln!("{}", usage());
        std::process::exit(2);
    };
    let rest = &args[1..];
    let result = match command {
        "instance-config" => run_instance_config(rest),
        "hccl-tools" => run_hccl_tools(rest),
        "mooncake-config" => run_mooncake_config(rest),
        "hardware-type" => run_hardware_type(rest),
        "render" => run_render(rest),
        "set-env" => run_set_env(rest),
        "startup-audit" => run_startup_audit(rest),
        "log-collect" => run_log_collect(rest),
        "patch-apply" => run_patch_apply(rest),
        "-h" | "--help" => {
            println!("{}", usage());
            Ok(0)
        }
        other => Err(format!("unknown subcommand: {other}\n{}", usage())),
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(message) => {
            eprintln!("motor-tools: {message}");
            std::process::exit(1);
        }
    }
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Result<&'a str, String> {
    let index = args
        .iter()
        .position(|arg| arg == flag)
        .ok_or_else(|| format!("{flag} is required"))?;
    args.get(index + 1)
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn run_instance_config(args: &[String]) -> Result<i32, String> {
    let environment: BTreeMap<String, String> = std::env::vars().collect();
    match args.first().map(String::as_str) {
        Some("config") => {
            let role = flag_value(args, "--role")?;
            let index = flag_value(args, "--index")?;
            let source = flag_value(args, "--source")?;
            let dest = flag_value(args, "--dest")?;
            match instance_config::adapt_config(source, dest, role, index, &environment) {
                Ok(_) => Ok(0),
                Err(message) => {
                    eprintln!("adapt_instance: {message}");
                    Ok(2)
                }
            }
        }
        Some("env") => {
            let role = flag_value(args, "--role")?;
            let index = flag_value(args, "--index")?;
            match instance_config::adapt_env(role, index, &environment) {
                Ok(values) => {
                    for (name, value) in values {
                        println!("{name}={value}");
                    }
                    Ok(0)
                }
                Err(message) => {
                    eprintln!("adapt_instance: {message}");
                    Ok(2)
                }
            }
        }
        _ => Err("instance-config needs config|env".to_string()),
    }
}

fn run_hccl_tools(args: &[String]) -> Result<i32, String> {
    let hccl_path = flag_value(args, "--hccl-path")?;
    let environment: BTreeMap<String, String> = std::env::vars().collect();
    match hccl_tools::run(hccl_path, &environment, &hccl_tools::SystemRunner) {
        Ok(()) => Ok(0),
        Err(message) => {
            eprintln!("hccl_tools: {message}");
            Ok(1)
        }
    }
}

fn run_mooncake_config(args: &[String]) -> Result<i32, String> {
    let Some(config_type) = args.first().map(String::as_str) else {
        return Err(
            "usage: mooncake-config <pool|conductor> <output_config_path> <user_config_path>"
                .to_string(),
        );
    };
    let (Some(output), Some(user_config)) = (args.get(1), args.get(2)) else {
        return Err(
            "usage: mooncake-config <pool|conductor> <output_config_path> <user_config_path>"
                .to_string(),
        );
    };
    let environment: BTreeMap<String, String> = std::env::vars().collect();
    let result = match config_type {
        "pool" => {
            mooncake_config::generate_kv_cache_store_config(output, user_config, &environment)
        }
        "conductor" => {
            mooncake_config::generate_kv_conductor_config(output, user_config, &environment)
        }
        other => Err(format!(
            "Unknown config type: {other}. Expected 'pool' or 'conductor'"
        )),
    };
    match result {
        Ok(true) => Ok(0),
        Ok(false) => Ok(1),
        Err(message) => {
            eprintln!("mooncake_config: {message}");
            Ok(1)
        }
    }
}

fn run_set_env(args: &[String]) -> Result<i32, String> {
    let path = flag_value(args, "--configmap-path")?;
    env_render::set_env_docker(Path::new(path)).map(|()| 0)
}

fn run_hardware_type(args: &[String]) -> Result<i32, String> {
    let config = flag_value(args, "--config")?;
    let text = std::fs::read_to_string(config).map_err(|error| format!("{config}: {error}"))?;
    let value = motor_deployer::json::JsonValue::parse(&text)
        .map_err(|error| format!("{config}: {error}"))?;
    let hardware = value
        .get("motor_deploy_config")
        .and_then(|deploy| deploy.get("hardware_type"))
        .and_then(motor_deployer::json::JsonValue::as_str)
        .unwrap_or("");
    println!("{hardware}");
    Ok(0)
}

fn run_render(args: &[String]) -> Result<i32, String> {
    let config = flag_value(args, "--config")?;
    let text = std::fs::read_to_string(config).map_err(|error| format!("{config}: {error}"))?;
    let value = motor_deployer::json::JsonValue::parse(&text)
        .map_err(|error| format!("{config}: {error}"))?;
    let (_, use_cpu_image) = motor_deployer::generator::render::resolve_render_image(&value)
        .map_err(|error| error.to_string())?;
    for (name, value) in motor_deployer::generator::render::render_runtime_env(use_cpu_image) {
        std::env::set_var(name, value);
    }
    let argv = motor_deployer::generator::render::build_render_exec_argv(&value)
        .map_err(|error| error.to_string())?;
    let Some(program) = argv.first() else {
        return Err("render argv is empty".to_string());
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let error = std::process::Command::new(program).args(&argv[1..]).exec();
        Err(format!("cannot exec {program}: {error}"))
    }
    #[cfg(not(unix))]
    {
        let _ = program;
        Err("render exec requires a POSIX platform".to_string())
    }
}

fn run_startup_audit(args: &[String]) -> Result<i32, String> {
    let inventory = startup_assets::load(Path::new(flag_value(args, "--inventory")?))?;
    let a17 = startup_assets::load_a17_table(Path::new(flag_value(args, "--a17")?))?;
    let configmap = startup_assets::read_path_set(Path::new(flag_value(args, "--configmap-py")?))?;
    let startup_dir = flag_value(args, "--startup-dir")?;
    let template_dir = flag_value(args, "--template-dir")?;
    let hooks = pod_hooks::audit(Path::new(startup_dir), Path::new(template_dir))?;
    // PLAN §p20 细节: the marker is the A17 table's data-row count, not the
    // inventory size; a short table would silently shrink the acceptance set.
    println!("P20_STARTUP_ASSETS={}", a17.len());
    println!("P20_ASSET_INVENTORY={}", inventory.len());
    let equal = startup_assets::configmap_set_equal(&configmap, &a17);
    let (extra, missing) = startup_assets::set_difference(&configmap, &a17);
    println!(
        "P20_CONFIGMAP_SET={}",
        if equal { "equal" } else { "mismatch" }
    );
    println!("P20_CONFIGMAP_EXTRA={}", extra.join(","));
    println!("P20_CONFIGMAP_MISSING={}", missing.join(","));
    let scripts_ok = hooks.python_motor_refs == 0 && hooks.python_probe_refs == 0;
    println!(
        "P20_ROLE_SCRIPTS={}",
        if scripts_ok { "ok" } else { "failed" }
    );
    println!("P20_PROBE_HOOKS={}", hooks.probe_hooks);
    println!("P20_PRESTOP_HOOKS={}", hooks.prestop_hooks);
    if equal && scripts_ok {
        Ok(0)
    } else {
        Ok(1)
    }
}

fn run_log_collect(args: &[String]) -> Result<i32, String> {
    let config = args
        .iter()
        .position(|arg| arg == "--config")
        .and_then(|index| args.get(index + 1))
        .map_or("log_config.ini", String::as_str);
    let script_dir = args
        .iter()
        .position(|arg| arg == "--script-dir")
        .and_then(|index| args.get(index + 1))
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let config_path = if log_collect::is_absolute(config) {
        PathBuf::from(config)
    } else {
        script_dir.join(config)
    };
    let settings = log_collect::read_config_file(&config_path)?;
    println!(
        "[LogSetting] name_space={:?} out_path={:?} max_log_size={} backup_count={}",
        settings.name_space, settings.out_path, settings.max_log_size, settings.backup_count
    );
    let namespace = settings.name_space.clone();
    let monitor_config = log_collect::MonitorConfig::new(settings, &script_dir);
    println!(
        "P20_LOG_COLLECT_DIR={}",
        monitor_config.target_log.display()
    );
    let pid_file = log_collect::write_pid_file(&script_dir, &namespace)
        .map_err(|error| format!("cannot write PID file: {error}"))?;
    println!("P20_LOG_COLLECT_PID_FILE={}", pid_file.display());
    println!(
        "Use the command [touch {}/{}] to stop the background process.",
        std::env::current_dir()
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        log_collect::stop_file_name(&namespace)
    );
    let mut monitor = log_collect::LogMonitor::new(monitor_config);
    monitor.run(std::time::Duration::from_secs(5));
    Ok(0)
}

fn run_patch_apply(args: &[String]) -> Result<i32, String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut patch_dir: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("{} needs a value", args[index]))?;
        match args[index].as_str() {
            "--site-packages" => roots.push(PathBuf::from(value)),
            "--patch-dir" => patch_dir = Some(PathBuf::from(value)),
            other => return Err(format!("unknown argument: {other}")),
        }
        index += 2;
    }
    let patch_dir = patch_dir
        .or_else(|| std::env::var_os("MOTOR_PATCH_ROOT").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    run_patch_apply_with(&roots, &patch_dir)
}

fn run_patch_apply_with(roots: &[PathBuf], patch_dir: &Path) -> Result<i32, String> {
    let mut roots = roots.to_vec();
    roots.extend(patch::site_packages_from_env());
    if roots.is_empty() {
        roots = patch::default_site_roots();
    }
    let (reports, code) = patch::cli_run(&roots, patch_dir);
    for report in &reports {
        println!(
            "P20_PATCH_APPLIER name={} applied={} patched={} failed={}",
            report.name,
            report.applied,
            report.patched.len(),
            report.failures.len()
        );
        for failure in &report.failures {
            eprintln!("{}: {failure}", report.name);
        }
    }
    Ok(code)
}
