// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of the Kubernetes side of `examples/deployer/lib/generator/render.py`.
//!
//! The Render sidecar is reconciled into any Coordinator-bearing pod
//! (`coordinator`, `infer_service` and `single_container` templates). The
//! Docker-only helpers (`build_docker_render_run_argv`, `exec_render_in_place`)
//! land with the docker tooling batch.

use std::collections::BTreeSet;

use crate::deploy_utils::{is_truthy, json_to_yaml, python_str};
use crate::generator::engine::{is_hybrid_deploy, set_weight_mount};
use crate::json::JsonValue;
use crate::manifest::ManifestError;
use crate::yaml::YamlValue;

const RENDER_CONTAINER_NAME: &str = "vllm-render";
const ASCEND_DRIVER_VOLUME_NAME: &str = "ascend-driver-lib64";
const ASCEND_DRIVER_PATH: &str = "/usr/local/Ascend/driver/lib64";
const DEFAULT_RENDERER_NUM_WORKERS: i64 = 4;
const RENDER_CACHE_ROOT: &str = "/tmp/vllm-render-cache";
const CPU_RENDER_LAUNCHER: &str = "from vllm.entrypoints.cli.main import main; main()";
const CPU_RENDER_SITECUSTOMIZE: &str = r#"import importlib.util

_find_spec = importlib.util.find_spec
importlib.util.find_spec = lambda name, *args, **kwargs: (
    None if name in {"triton", "pytorch-triton-xpu"} else _find_spec(name, *args, **kwargs)
)
import vllm.triton_utils
importlib.util.find_spec = _find_spec

from vllm import platforms
from vllm.platforms.cpu import CpuPlatform

platforms.current_platform = CpuPlatform()
"#;
const RENDER_STARTUP_SCRIPT: &str = r#"source /usr/local/Ascend/ascend-toolkit/set_env.sh 2>/dev/null || true
source /usr/local/Ascend/nnal/atb/set_env.sh 2>/dev/null || true
export LD_LIBRARY_PATH="/usr/local/Ascend/driver/lib64/driver:/usr/local/Ascend/driver/lib64/common:${LD_LIBRARY_PATH:-}"
bootstrap_root="${VLLM_CACHE_ROOT}/bootstrap"
mkdir -p "${bootstrap_root}"
printf '%s' "$2" > "${bootstrap_root}/sitecustomize.py"
export PYTHONPATH="${bootstrap_root}:${PYTHONPATH:-}"
exec python3 -c "$1" "${@:3}"
"#;

const MANAGED_RENDER_LAUNCH_ARGS: &[&str] = &[
    "disable_access_log_for_endpoints",
    "host",
    "model",
    "model_tag",
    "port",
    "served_model_name",
];

const MOTOR_COORDINATOR_CONFIG: &str = "motor_coordinator_config";
const RENDER_CONFIG: &str = "render_config";
const MOTOR_ENGINE_PREFILL_CONFIG: &str = "motor_engine_prefill_config";
const MOTOR_ENGINE_DECODE_CONFIG: &str = "motor_engine_decode_config";
const MOTOR_ENGINE_UNION_CONFIG: &str = "motor_engine_union_config";
const ENGINE_TYPE_VLLM: &str = "vllm";
const MOTOR_DEPLOY_CONFIG: &str = "motor_deploy_config";
const DEFAULT_WEIGHT_MOUNT_PATH: &str = "/mnt/weight";

fn is_local_render_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn string_entry(value: &JsonValue, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(JsonValue::as_str)
        .map(str::to_string)
}

fn render_config_section(user_config: &JsonValue) -> Option<&JsonValue> {
    let section = user_config
        .get(MOTOR_COORDINATOR_CONFIG)
        .and_then(|config| config.get(RENDER_CONFIG))?;
    if section.is_object() {
        Some(section)
    } else {
        None
    }
}

/// True when `render_config.enable` is set (same gate as upstream).
pub fn is_render_enabled(user_config: &JsonValue) -> bool {
    render_config_section(user_config)
        .and_then(|section| section.get("enable"))
        .map(is_truthy)
        .unwrap_or(false)
}

fn resolve_render_endpoint(
    render_config: Option<&JsonValue>,
) -> Result<(String, i64), ManifestError> {
    let endpoint = render_config
        .and_then(|section| section.get("endpoint"))
        .filter(|value| value.is_object());
    let host = endpoint
        .and_then(|value| value.get("host"))
        .map(python_str)
        .unwrap_or_else(|| "127.0.0.1".to_string());
    if !is_local_render_host(&host) {
        return Err(ManifestError::new(
            "Render sidecar endpoint.host must be localhost, 127.0.0.1, or ::1",
        ));
    }
    let port = match endpoint.and_then(|value| value.get("port")) {
        None => 8100,
        Some(JsonValue::Int(number)) => *number,
        Some(_) => {
            return Err(ManifestError::new(
                "Render sidecar endpoint.port must be an integer between 1 and 65535",
            ))
        }
    };
    if !(1..=65535).contains(&port) {
        return Err(ManifestError::new(
            "Render sidecar endpoint.port must be an integer between 1 and 65535",
        ));
    }
    Ok((host, port))
}

/// Return `(image, use_cpu_image)` using the same rules as the K8s sidecar.
pub fn resolve_render_image(user_config: &JsonValue) -> Result<(String, bool), ManifestError> {
    let render_config = render_config_section(user_config);
    let deploy_config = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .ok_or_else(|| ManifestError::new("motor_deploy_config is required in user config"))?;
    let image_name = match render_config.and_then(|section| section.get("image_name")) {
        None => String::new(),
        Some(JsonValue::Str(text)) => text.clone(),
        Some(_) => return Err(ManifestError::new("Render image_name must be a string")),
    };
    if !image_name.is_empty() && image_name.trim().is_empty() {
        return Err(ManifestError::new(
            "Render image_name cannot contain only whitespace",
        ));
    }
    let use_cpu_image = !image_name.is_empty();
    let image = if use_cpu_image {
        image_name
    } else {
        string_entry(deploy_config, "image_name").unwrap_or_default()
    };
    if image.trim().is_empty() {
        return Err(ManifestError::new(
            "Render image is empty; set render_config.image_name or motor_deploy_config.image_name",
        ));
    }
    Ok((image, use_cpu_image))
}

fn normalize_served_model_names(value: Option<&JsonValue>) -> Result<Vec<String>, ManifestError> {
    match value {
        Some(JsonValue::Str(text)) if !text.is_empty() => Ok(vec![text.clone()]),
        Some(JsonValue::Array(items))
            if !items.is_empty()
                && items
                    .iter()
                    .all(|item| matches!(item, JsonValue::Str(text) if !text.is_empty())) =>
        {
            Ok(items
                .iter()
                .map(|item| item.as_str().expect("checked above").to_string())
                .collect())
        }
        _ => Err(ManifestError::new(
            "vLLM engine_config.served_model_name must be a non-empty string or list of strings",
        )),
    }
}

fn resolve_model_config(
    engine_section: Option<&JsonValue>,
    section_name: &str,
) -> Result<(String, Vec<String>), ManifestError> {
    let empty = JsonValue::object();
    let section = engine_section.unwrap_or(&empty);
    let engine_type = section
        .get("engine_type")
        .and_then(JsonValue::as_str)
        .unwrap_or(ENGINE_TYPE_VLLM);
    if engine_type != ENGINE_TYPE_VLLM {
        return Err(ManifestError::new(format!(
            "Render sidecar requires engine_type='vllm' in {section_name}"
        )));
    }
    let engine_config = section.get("engine_config");
    let legacy_model_config = section.get("model_config");
    let model = engine_config
        .and_then(|config| config.get("model"))
        .filter(|value| is_truthy(value))
        .or_else(|| {
            legacy_model_config
                .and_then(|config| config.get("model_path"))
                .filter(|value| is_truthy(value))
        });
    let served_model_name = if engine_config
        .map(|config| config.get("served_model_name").is_some())
        .unwrap_or(false)
    {
        engine_config
            .and_then(|config| config.get("served_model_name"))
            .filter(|value| is_truthy(value))
            .or(model)
    } else {
        legacy_model_config
            .and_then(|config| config.get("model_name"))
            .filter(|value| is_truthy(value))
            .or(model)
    };
    let model = match model {
        Some(JsonValue::Str(text)) if !text.is_empty() => text.clone(),
        _ => {
            return Err(ManifestError::new(format!(
                "{section_name}.engine_config.model is required when Render is enabled"
            )))
        }
    };
    Ok((model, normalize_served_model_names(served_model_name)?))
}

/// Resolve and validate the model consumed by the Render sidecar.
pub fn resolve_render_model(
    user_config: &JsonValue,
) -> Result<(String, Vec<String>), ManifestError> {
    let deploy_config = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .ok_or_else(|| ManifestError::new("motor_deploy_config is required in user config"))?;
    if is_hybrid_deploy(deploy_config) {
        let section = user_config.get(MOTOR_ENGINE_UNION_CONFIG);
        return resolve_model_config(section, MOTOR_ENGINE_UNION_CONFIG);
    }
    let prefill = resolve_model_config(
        user_config.get(MOTOR_ENGINE_PREFILL_CONFIG),
        MOTOR_ENGINE_PREFILL_CONFIG,
    )?;
    if let Some(decode_section) = user_config
        .get(MOTOR_ENGINE_DECODE_CONFIG)
        .filter(|value| !value.is_null())
    {
        let decode = resolve_model_config(Some(decode_section), MOTOR_ENGINE_DECODE_CONFIG)?;
        if decode != prefill {
            return Err(ManifestError::new(
                "Prefill and decode model/served_model_name must match when Render is enabled",
            ));
        }
    }
    Ok(prefill)
}

fn resolve_launch_args(render_config: Option<&JsonValue>) -> Result<JsonValue, ManifestError> {
    let configured = render_config.and_then(|section| section.get("launch_args"));
    let mut launch_args: Vec<(String, JsonValue)> = vec![(
        "renderer_num_workers".to_string(),
        JsonValue::Int(DEFAULT_RENDERER_NUM_WORKERS),
    )];
    match configured {
        None => {}
        Some(JsonValue::Object(items)) => {
            for (key, value) in items {
                if let Some((_, slot)) = launch_args.iter_mut().find(|(name, _)| name == key) {
                    *slot = value.clone();
                } else {
                    launch_args.push((key.clone(), value.clone()));
                }
            }
        }
        Some(_) => {
            return Err(ManifestError::new(
                "render_config.launch_args must be an object",
            ))
        }
    }
    let launch_args = JsonValue::Object(launch_args);
    let workers = launch_args
        .get("renderer_num_workers")
        .expect("default inserted");
    match workers {
        JsonValue::Int(number) if *number > 0 => Ok(launch_args),
        _ => Err(ManifestError::new(
            "render_config.launch_args.renderer_num_workers must be a positive integer",
        )),
    }
}

fn serialize_launch_args(launch_args: &JsonValue) -> Result<Vec<String>, ManifestError> {
    let items = launch_args
        .as_object()
        .ok_or_else(|| ManifestError::new("render_config.launch_args must be an object"))?;
    let mut args: Vec<String> = Vec::new();
    let mut normalized_names: BTreeSet<String> = BTreeSet::new();
    for (name, value) in items {
        if name.trim().is_empty() {
            return Err(ManifestError::new(
                "render_config.launch_args keys must be non-empty strings",
            ));
        }
        let normalized = name
            .trim()
            .trim_start_matches('-')
            .replace('-', "_")
            .to_lowercase();
        if normalized.is_empty() || MANAGED_RENDER_LAUNCH_ARGS.contains(&normalized.as_str()) {
            return Err(ManifestError::new(format!(
                "render_config.launch_args.{name} is managed by Motor"
            )));
        }
        if normalized_names.contains(&normalized) {
            return Err(ManifestError::new(format!(
                "render_config.launch_args contains duplicate argument: {name}"
            )));
        }
        normalized_names.insert(normalized.clone());

        match value {
            JsonValue::Null => continue,
            JsonValue::Bool(false) => continue,
            _ => {}
        }
        args.push(format!("--{}", normalized.replace('_', "-")));
        if matches!(value, JsonValue::Bool(true)) {
            continue;
        }
        match value {
            JsonValue::Object(_) => args.push(value.to_compact()),
            JsonValue::Array(items) => {
                for item in items {
                    match item {
                        JsonValue::Object(_) | JsonValue::Array(_) => args.push(item.to_compact()),
                        JsonValue::Str(_) | JsonValue::Int(_) | JsonValue::Float(_) => {
                            args.push(python_str(item))
                        }
                        _ => {
                            return Err(ManifestError::new(format!(
                                "render_config.launch_args.{name} contains an unsupported value"
                            )))
                        }
                    }
                }
            }
            JsonValue::Str(_) | JsonValue::Int(_) | JsonValue::Float(_) => {
                args.push(python_str(value))
            }
            _ => {
                return Err(ManifestError::new(format!(
                    "render_config.launch_args.{name} must be null, bool, string, number, object, or array"
                )))
            }
        }
    }
    Ok(args)
}

fn build_render_command(
    use_cpu_image: bool,
    model: &str,
    served_model_names: &[String],
    port: i64,
    launch_args: &JsonValue,
) -> Result<(Vec<String>, Vec<String>), ManifestError> {
    let mut render_args: Vec<String> = vec![
        "vllm".to_string(),
        "launch".to_string(),
        "render".to_string(),
        model.to_string(),
        "--served-model-name".to_string(),
    ];
    render_args.extend(served_model_names.iter().cloned());
    let port_text = port.to_string();
    for value in [
        "--host",
        "0.0.0.0",
        "--port",
        port_text.as_str(),
        "--disable-access-log-for-endpoints",
        "/health,/v1/chat/completions/derender,/v1/completions/derender",
    ] {
        render_args.push(value.to_string());
    }
    render_args.extend(serialize_launch_args(launch_args)?);
    if use_cpu_image {
        return Ok((vec!["vllm".to_string()], render_args[1..].to_vec()));
    }
    let mut args = vec![
        RENDER_STARTUP_SCRIPT.to_string(),
        "render-entrypoint".to_string(),
        CPU_RENDER_LAUNCHER.to_string(),
        CPU_RENDER_SITECUSTOMIZE.to_string(),
    ];
    args.extend(render_args[1..].iter().cloned());
    Ok((vec!["/bin/bash".to_string(), "-c".to_string()], args))
}

fn env_item(name: &str, value: &str) -> YamlValue {
    YamlValue::Map(vec![
        ("name".to_string(), YamlValue::Str(name.to_string())),
        ("value".to_string(), YamlValue::Str(value.to_string())),
    ])
}

fn http_get_probe(path: &str, probe: &str, period: i64, timeout: i64, failures: i64) -> YamlValue {
    YamlValue::Map(vec![
        (
            "httpGet".to_string(),
            YamlValue::Map(vec![
                ("path".to_string(), YamlValue::Str(path.to_string())),
                ("port".to_string(), YamlValue::Str(probe.to_string())),
            ]),
        ),
        ("periodSeconds".to_string(), YamlValue::Int(period)),
        ("timeoutSeconds".to_string(), YamlValue::Int(timeout)),
        ("failureThreshold".to_string(), YamlValue::Int(failures)),
    ])
}

fn build_render_container(
    image: &str,
    use_cpu_image: bool,
    model: &str,
    served_model_names: &[String],
    port: i64,
    launch_args: &JsonValue,
) -> Result<YamlValue, ManifestError> {
    let (command, args) =
        build_render_command(use_cpu_image, model, served_model_names, port, launch_args)?;
    let mut env = vec![
        env_item("HF_HUB_OFFLINE", "1"),
        env_item("TRANSFORMERS_OFFLINE", "1"),
        env_item("VLLM_LOGGING_LEVEL", "INFO"),
        env_item("VLLM_MLA_DISABLE", "1"),
        env_item("OMP_NUM_THREADS", "4"),
    ];
    if !use_cpu_image {
        env.extend([
            env_item("VLLM_PLUGINS", ""),
            env_item("TORCH_DEVICE_BACKEND_AUTOLOAD", "0"),
            env_item("VLLM_CACHE_ROOT", RENDER_CACHE_ROOT),
            env_item("TRITON_CACHE_DIR", &format!("{RENDER_CACHE_ROOT}/triton")),
        ]);
    }
    let map_of = |entries: Vec<(String, YamlValue)>| YamlValue::Map(entries);
    Ok(YamlValue::Map(vec![
        (
            "name".to_string(),
            YamlValue::Str(RENDER_CONTAINER_NAME.to_string()),
        ),
        ("image".to_string(), YamlValue::Str(image.to_string())),
        (
            "imagePullPolicy".to_string(),
            YamlValue::Str("IfNotPresent".to_string()),
        ),
        (
            "command".to_string(),
            YamlValue::Seq(command.into_iter().map(YamlValue::Str).collect()),
        ),
        (
            "args".to_string(),
            YamlValue::Seq(args.into_iter().map(YamlValue::Str).collect()),
        ),
        ("env".to_string(), YamlValue::Seq(env)),
        (
            "ports".to_string(),
            YamlValue::Seq(vec![YamlValue::Map(vec![
                ("name".to_string(), YamlValue::Str("render".to_string())),
                ("containerPort".to_string(), YamlValue::Int(port)),
                ("protocol".to_string(), YamlValue::Str("TCP".to_string())),
            ])]),
        ),
        (
            "startupProbe".to_string(),
            http_get_probe("/health", "render", 5, 3, 120),
        ),
        (
            "readinessProbe".to_string(),
            http_get_probe("/health", "render", 5, 3, 3),
        ),
        (
            "livenessProbe".to_string(),
            http_get_probe("/health", "render", 10, 3, 5),
        ),
        (
            "resources".to_string(),
            map_of(vec![
                (
                    "requests".to_string(),
                    map_of(vec![
                        ("cpu".to_string(), YamlValue::Str("4".to_string())),
                        ("memory".to_string(), YamlValue::Str("8Gi".to_string())),
                    ]),
                ),
                (
                    "limits".to_string(),
                    map_of(vec![
                        ("cpu".to_string(), YamlValue::Str("16".to_string())),
                        ("memory".to_string(), YamlValue::Str("32Gi".to_string())),
                    ]),
                ),
            ]),
        ),
        (
            "securityContext".to_string(),
            map_of(vec![
                (
                    "allowPrivilegeEscalation".to_string(),
                    YamlValue::Bool(false),
                ),
                (
                    "capabilities".to_string(),
                    map_of(vec![(
                        "drop".to_string(),
                        YamlValue::Seq(vec![YamlValue::Str("ALL".to_string())]),
                    )]),
                ),
                (
                    "seccompProfile".to_string(),
                    map_of(vec![(
                        "type".to_string(),
                        YamlValue::Str("Unconfined".to_string()),
                    )]),
                ),
            ]),
        ),
    ]))
}

fn ensure_ascend_driver_mount(pod_spec: &mut YamlValue, container: &mut YamlValue) {
    let volume_list = pod_spec.seq_entry_mut("volumes").expect("volumes list");
    if !volume_list.iter().any(|volume| {
        volume.get("name").and_then(YamlValue::as_str) == Some(ASCEND_DRIVER_VOLUME_NAME)
    }) {
        volume_list.push(YamlValue::Map(vec![
            (
                "name".to_string(),
                YamlValue::Str(ASCEND_DRIVER_VOLUME_NAME.to_string()),
            ),
            (
                "hostPath".to_string(),
                YamlValue::Map(vec![
                    (
                        "path".to_string(),
                        YamlValue::Str(ASCEND_DRIVER_PATH.to_string()),
                    ),
                    ("type".to_string(), YamlValue::Str("Directory".to_string())),
                ]),
            ),
        ]));
    }

    let mount_list = container
        .seq_entry_mut("volumeMounts")
        .expect("volumeMounts list");
    if !mount_list.iter().any(|mount| {
        mount.get("name").and_then(YamlValue::as_str) == Some(ASCEND_DRIVER_VOLUME_NAME)
    }) {
        mount_list.push(YamlValue::Map(vec![
            (
                "name".to_string(),
                YamlValue::Str(ASCEND_DRIVER_VOLUME_NAME.to_string()),
            ),
            (
                "mountPath".to_string(),
                YamlValue::Str(ASCEND_DRIVER_PATH.to_string()),
            ),
            ("readOnly".to_string(), YamlValue::Bool(true)),
        ]));
    }
}

/// Reconcile the Render sidecar in a Coordinator-bearing PodSpec.
pub fn configure_render_sidecar(
    pod_spec: &mut YamlValue,
    user_config: &JsonValue,
) -> Result<(), ManifestError> {
    let retained_volumes: Vec<YamlValue> = pod_spec
        .get("volumes")
        .and_then(YamlValue::as_seq)
        .map(|volumes| {
            volumes
                .iter()
                .filter(|volume| {
                    volume.get("name").and_then(YamlValue::as_str)
                        != Some(ASCEND_DRIVER_VOLUME_NAME)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    pod_spec.set("volumes", YamlValue::Seq(retained_volumes));

    let containers = pod_spec.map_entry("containers");
    let container_list = containers.as_seq_mut().expect("containers list");
    container_list.retain(|container| {
        container.get("name").and_then(YamlValue::as_str) != Some(RENDER_CONTAINER_NAME)
    });

    if !is_render_enabled(user_config) {
        return Ok(());
    }

    let render_config = render_config_section(user_config);
    let (_host, port) = resolve_render_endpoint(render_config)?;
    let (image, use_cpu_image) = resolve_render_image(user_config)?;
    let launch_args = resolve_launch_args(render_config)?;
    let (model, served_model_names) = resolve_render_model(user_config)?;
    let container = build_render_container(
        &image,
        use_cpu_image,
        &model,
        &served_model_names,
        port,
        &launch_args,
    )?;
    let deploy_config = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .ok_or_else(|| ManifestError::new("motor_deploy_config is required in user config"))?;
    let weight_mount_path = deploy_config
        .get("weight_mount_path")
        .cloned()
        .unwrap_or_else(|| JsonValue::Str(DEFAULT_WEIGHT_MOUNT_PATH.to_string()));

    let mut container_value = container;
    set_weight_mount(pod_spec, &mut container_value, &weight_mount_path, false)?;
    if !use_cpu_image {
        ensure_ascend_driver_mount(pod_spec, &mut container_value);
    }
    let containers = pod_spec.map_entry("containers");
    containers
        .as_seq_mut()
        .expect("containers list")
        .push(container_value);
    Ok(())
}

/// Runtime environment shared by the in-place and Docker Render paths.
pub fn render_runtime_env(use_cpu_image: bool) -> Vec<(String, String)> {
    let mut env = vec![
        ("HF_HUB_OFFLINE".to_string(), "1".to_string()),
        ("TRANSFORMERS_OFFLINE".to_string(), "1".to_string()),
        ("VLLM_LOGGING_LEVEL".to_string(), "INFO".to_string()),
        ("VLLM_MLA_DISABLE".to_string(), "1".to_string()),
        ("OMP_NUM_THREADS".to_string(), "4".to_string()),
    ];
    if !use_cpu_image {
        env.extend([
            ("VLLM_PLUGINS".to_string(), String::new()),
            ("TORCH_DEVICE_BACKEND_AUTOLOAD".to_string(), "0".to_string()),
            ("VLLM_CACHE_ROOT".to_string(), RENDER_CACHE_ROOT.to_string()),
            (
                "TRITON_CACHE_DIR".to_string(),
                format!("{RENDER_CACHE_ROOT}/triton"),
            ),
            (
                "LD_LIBRARY_PATH".to_string(),
                "/usr/local/Ascend/driver/lib64/common:/usr/local/Ascend/driver/lib64/driver"
                    .to_string(),
            ),
        ]);
    }
    env
}

/// Argv to exec `vllm launch render` inside an existing container.
pub fn build_render_exec_argv(user_config: &JsonValue) -> Result<Vec<String>, ManifestError> {
    if !is_render_enabled(user_config) {
        return Err(ManifestError::new(
            "render_config.enable is false; cannot start Render",
        ));
    }
    let render_config = render_config_section(user_config);
    let (_host, port) = resolve_render_endpoint(render_config)?;
    let launch_args = resolve_launch_args(render_config)?;
    let (model, served_model_names) = resolve_render_model(user_config)?;
    let (_image, use_cpu_image) = resolve_render_image(user_config)?;
    let (command, args) = build_render_command(
        use_cpu_image,
        &model,
        &served_model_names,
        port,
        &launch_args,
    )?;
    let mut argv = command;
    argv.extend(args);
    Ok(argv)
}

/// Sibling container name for Docker-only Render (mirrors the K8s sidecar).
pub fn docker_render_container_name(main_container_name: &str) -> String {
    format!("{main_container_name}-{RENDER_CONTAINER_NAME}")
}

/// True when this Docker role co-locates Coordinator (needs a Render sibling).
pub fn role_needs_docker_render(role: Option<&str>) -> bool {
    match role {
        None => true,
        Some(role) => matches!(role, "coordinator" | "coordinator_controller"),
    }
}

/// Convert a JSON value to the YAML container/volume tree (kept public for
/// callers assembling extra Render fields).
pub fn config_to_yaml(value: &JsonValue) -> YamlValue {
    json_to_yaml(value)
}
