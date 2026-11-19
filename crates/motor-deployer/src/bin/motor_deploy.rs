// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-deploy` — deployer entry point (PLAN.md p19).
//!
//! This batch implements `--mode general_config` (the `vllm_to_motor.py`
//! conversion). The manifest/deploy modes land with the batch-1 generator port.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use motor_deployer::config_tool::convert::{
    convert_vllm_hybrid_script_to_user_config, convert_vllm_scripts_to_user_config,
    normalize_hardware_type, resolve_hybrid_script, resolve_pd_scripts, SeparateConversion,
    Variables,
};
use motor_deployer::config_tool::{
    format_user_config, DEPLOY_SCENARIO_HYBRID, DEPLOY_SCENARIO_SEPARATE, MANUAL_FILL_IMAGE_NAME,
};
use motor_deployer::json::JsonValue;

#[derive(Default)]
struct Arguments {
    mode: String,
    deploy_scenario: Option<String>,
    hardware_type: Option<String>,
    weight_path: Option<String>,
    image_name: Option<String>,
    script_dir: Option<String>,
    out_dir: Option<String>,
}

fn usage() -> &'static str {
    "usage: motor-deploy --mode general_config --deploy-scenario <hybrid|separate> \
--hardware-type <A2|A3|A5> [--weight-path PATH] [--image-name NAME] \
[--script-dir DIR] [--out-dir DIR]"
}

fn parse_arguments(arguments: impl Iterator<Item = String>) -> Result<Arguments, String> {
    let mut parsed = Arguments {
        mode: "deploy".to_string(),
        ..Arguments::default()
    };
    let mut items = arguments.peekable();
    while let Some(item) = items.next() {
        let mut take = |name: &str| -> Result<String, String> {
            items
                .next()
                .ok_or_else(|| format!("{} requires a value", name))
        };
        match item.as_str() {
            "--mode" => parsed.mode = take("--mode")?,
            "--deploy-scenario" => parsed.deploy_scenario = Some(take("--deploy-scenario")?),
            "--hardware-type" => parsed.hardware_type = Some(take("--hardware-type")?),
            "--weight-path" => parsed.weight_path = Some(take("--weight-path")?),
            "--image-name" => parsed.image_name = Some(take("--image-name")?),
            "--script-dir" => parsed.script_dir = Some(take("--script-dir")?),
            "--out-dir" => parsed.out_dir = Some(take("--out-dir")?),
            "-h" | "--help" => return Err(usage().to_string()),
            other => return Err(format!("unknown argument: {}\n{}", other, usage())),
        }
    }
    Ok(parsed)
}

fn write_json_file(path: &Path, value: &JsonValue) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut text = value.to_pretty();
    text.push('\n');
    std::fs::write(path, text).map_err(|error| error.to_string())
}

fn run_general_config(arguments: &Arguments) -> Result<(), String> {
    let scenario = arguments
        .deploy_scenario
        .as_deref()
        .ok_or_else(|| "--deploy-scenario is required for general_config".to_string())?;
    if scenario != DEPLOY_SCENARIO_HYBRID && scenario != DEPLOY_SCENARIO_SEPARATE {
        return Err(format!(
            "invalid --deploy-scenario {:?}: expected {} or {}",
            scenario, DEPLOY_SCENARIO_HYBRID, DEPLOY_SCENARIO_SEPARATE
        ));
    }
    let hardware = arguments
        .hardware_type
        .as_deref()
        .ok_or_else(|| "--hardware-type is required for general_config".to_string())?;
    let normalized = normalize_hardware_type(hardware)?;

    let script_dir = PathBuf::from(arguments.script_dir.as_deref().unwrap_or("."));
    let out_dir = PathBuf::from(arguments.out_dir.as_deref().unwrap_or("output_config"));

    let mut deploy_overrides = JsonValue::object();
    if let Some(image) = arguments.image_name.as_deref() {
        deploy_overrides.set("image_name", JsonValue::Str(image.to_string()));
    }
    let deploy_override = if deploy_overrides
        .as_object()
        .map(|items| items.is_empty())
        .unwrap_or(true)
    {
        None
    } else {
        Some(&deploy_overrides)
    };

    let variables = Variables::new();
    let (mut user_config, env_config) = if scenario == DEPLOY_SCENARIO_HYBRID {
        let script_path = resolve_hybrid_script(&script_dir)?;
        let script = std::fs::read_to_string(&script_path).map_err(|error| error.to_string())?;
        eprintln!(
            "已读取: {} (scenario=hybrid, hardware={})",
            script_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            normalized
        );
        convert_vllm_hybrid_script_to_user_config(
            &script,
            &variables,
            arguments.weight_path.as_deref(),
            Some(hardware),
            deploy_override,
            None,
        )?
    } else {
        let (prefill_path, decode_path) = resolve_pd_scripts(&script_dir)?;
        let prefill = std::fs::read_to_string(&prefill_path).map_err(|error| error.to_string())?;
        let decode = std::fs::read_to_string(&decode_path).map_err(|error| error.to_string())?;
        eprintln!(
            "已读取: {}, {} (scenario=separate, hardware={})",
            prefill_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            decode_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            normalized
        );
        convert_vllm_scripts_to_user_config(SeparateConversion {
            prefill_script: &prefill,
            decode_script: &decode,
            variables: &variables,
            weight_mount_path: arguments.weight_path.as_deref(),
            hardware_type: Some(hardware),
            deploy_config: deploy_override,
            prefill_overrides: None,
            decode_overrides: None,
        })?
    };

    if arguments.image_name.is_none() {
        if let Some(deploy) = user_config.get_mut("motor_deploy_config") {
            deploy.set(
                "image_name",
                JsonValue::Str(MANUAL_FILL_IMAGE_NAME.to_string()),
            );
        }
    }

    let env_path = out_dir.join("env.json");
    let user_path = out_dir.join("user_config.json");
    write_json_file(&env_path, &env_config)?;
    eprintln!("已生成: {}", env_path.display());
    write_json_file(&user_path, &format_user_config(&user_config))?;
    println!("已生成: {}", user_path.display());
    Ok(())
}

fn main() -> ExitCode {
    // p21 `P21_VENV_BINS`: every installed motor-* ELF answers --version rc0.
    if std::env::args().skip(1).any(|arg| arg == "--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let arguments = match parse_arguments(std::env::args().skip(1)) {
        Ok(arguments) => arguments,
        Err(message) => {
            eprintln!("{}", message);
            return ExitCode::from(2);
        }
    };
    let result = match arguments.mode.as_str() {
        "general_config" => run_general_config(&arguments),
        "deploy" => Err(
            "deploy mode is not implemented in this batch: use --mode general_config (the manifest \
             generators land in the next p19 batch)"
                .to_string(),
        ),
        other => Err(format!("invalid --mode {}: expected deploy or general_config", other)),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{}", message);
            ExitCode::from(1)
        }
    }
}
