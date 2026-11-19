// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of `examples/deployer/lib/nodeport_allocator.py`.
//!
//! Detects cluster-wide NodePort conflicts before `kubectl apply` and rewrites
//! the accepted remaps in the generated YAML. The reference queries the
//! cluster with `kubectl get svc -A -o json` and prompts on stdin; the port
//! takes the parsed cluster JSON and leaves prompting to the caller, so the
//! detection and rewrite logic stay testable.

use std::collections::BTreeMap;

use regex::RegexBuilder;

use crate::deploy_utils::{is_truthy, python_int};
use crate::json::JsonValue;
use crate::manifest::ManifestError;
use crate::yaml::YamlValue;

pub const NODEPORT_MIN: i64 = 30000;
pub const NODEPORT_MAX: i64 = 32767;
const KIND_SERVICE: &str = "Service";
const KIND_INFER_SERVICE_SET: &str = "InferServiceSet";
const CONTAINER_PORT_COORD_INFER: i64 = 1025;
const CONTAINER_PORT_COORD_METRICS: i64 = 1027;
const SHOWLOG_ROLE_COORDINATOR: &str = "coordinator";
const SHOWLOG_ROLE_CONTROLLER: &str = "controller";
const METADATA: &str = "metadata";
const NAME: &str = "name";
const NAMESPACE: &str = "namespace";
const SPEC: &str = "spec";
const PORTS: &str = "ports";
const PORT: &str = "port";
const NODE_PORT: &str = "nodePort";
const KIND: &str = "kind";

/// Python `PlannedNodePort`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedNodePort {
    pub port: i64,
    pub yaml_path: String,
    pub service_name: String,
    pub service_namespace: String,
    pub purpose: String,
    pub container_port: Option<i64>,
    pub infer_set_name: Option<String>,
    pub role_name: Option<String>,
}

/// Python `ClusterNodePort`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClusterNodePort {
    pub port: i64,
    pub namespace: String,
    pub service_name: String,
}

fn is_observability_service_name(service_name: &str) -> bool {
    crate::generator::k8s_utils::is_observability_service_name(service_name)
}

/// Python `_purpose_for`.
pub fn purpose_for(service_name: &str, container_port: Option<i64>) -> String {
    let name = service_name.to_lowercase();
    if name.contains("infer") || container_port == Some(CONTAINER_PORT_COORD_INFER) {
        return "Coordinator infer".to_string();
    }
    let obs_name = is_observability_service_name(&name);
    if name.contains("controller") && obs_name {
        return "Controller observability".to_string();
    }
    if obs_name
        && !name.contains("coordinator")
        && container_port == Some(CONTAINER_PORT_COORD_METRICS)
    {
        return "Controller observability".to_string();
    }
    if name.contains("observability") && !name.contains("coordinator") {
        return "Controller observability".to_string();
    }
    if obs_name || container_port == Some(CONTAINER_PORT_COORD_METRICS) {
        return "Coordinator metrics".to_string();
    }
    let label = if service_name.is_empty() {
        "unknown"
    } else {
        service_name
    };
    format!("Service {label}")
}

/// Python `_showlog_role_for`.
pub fn showlog_role_for(purpose: &str) -> &'static str {
    if purpose.starts_with("Controller") {
        SHOWLOG_ROLE_CONTROLLER
    } else {
        SHOWLOG_ROLE_COORDINATOR
    }
}

/// Python `_config_key_for`.
pub fn config_key_for(purpose: &str) -> &'static str {
    match purpose {
        "Coordinator infer" => crate::generator::k8s_utils::COORDINATOR_INFER_NODE_PORT,
        "Coordinator metrics" => crate::generator::k8s_utils::COORDINATOR_OBS_NODE_PORT,
        "Controller observability" => {
            crate::generator::k8s_utils::CONTROLLER_OBSERVABILITY_NODE_PORT
        }
        _ => "nodePort",
    }
}

fn truthy_node_port(value: Option<&JsonValue>) -> Option<&JsonValue> {
    value.filter(|value| is_truthy(value))
}

/// Python `_planned_from_service_spec`.
#[allow(clippy::too_many_arguments)]
pub fn planned_from_service_spec(
    yaml_path: &str,
    service_name: &str,
    service_namespace: &str,
    service_spec: Option<&YamlValue>,
    infer_set_name: Option<&str>,
    role_name: Option<&str>,
) -> Vec<PlannedNodePort> {
    let mut planned = Vec::new();
    let Some(entries) = service_spec
        .and_then(|spec| spec.get(PORTS))
        .and_then(YamlValue::as_seq)
    else {
        return planned;
    };
    for entry in entries {
        if entry.as_map().is_none() {
            continue;
        }
        let node_port = entry.get(NODE_PORT).filter(|value| value_truthy(value));
        let Some(node_port) = node_port else {
            continue;
        };
        let Some(port) = yaml_int(node_port) else {
            continue;
        };
        let container_port = entry.get(PORT).and_then(yaml_int);
        planned.push(PlannedNodePort {
            port,
            yaml_path: yaml_path.to_string(),
            service_name: service_name.to_string(),
            service_namespace: service_namespace.to_string(),
            purpose: purpose_for(service_name, container_port),
            container_port,
            infer_set_name: infer_set_name.map(str::to_string),
            role_name: role_name.map(str::to_string),
        });
    }
    planned
}

fn value_truthy(value: &YamlValue) -> bool {
    match value {
        YamlValue::Null => false,
        YamlValue::Bool(flag) => *flag,
        YamlValue::Int(number) => *number != 0,
        YamlValue::Float(number) => *number != 0.0,
        YamlValue::Str(text) => !text.is_empty(),
        YamlValue::Seq(items) => !items.is_empty(),
        YamlValue::Map(items) => !items.is_empty(),
    }
}

fn yaml_int(value: &YamlValue) -> Option<i64> {
    match value {
        YamlValue::Int(number) => Some(*number),
        YamlValue::Bool(flag) => Some(i64::from(*flag)),
        YamlValue::Float(number) if number.is_finite() => Some(*number as i64),
        YamlValue::Str(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn document_field<'a>(document: &'a YamlValue, key: &str) -> Option<&'a YamlValue> {
    document.get(key)
}

/// Python `_collect_from_service_doc`.
pub fn collect_from_service_doc(document: &YamlValue, yaml_path: &str) -> Vec<PlannedNodePort> {
    let metadata = document_field(document, METADATA);
    let service_name = metadata
        .and_then(|metadata| metadata.get(NAME))
        .and_then(YamlValue::as_str)
        .unwrap_or("");
    let service_namespace = metadata
        .and_then(|metadata| metadata.get(NAMESPACE))
        .and_then(YamlValue::as_str)
        .unwrap_or("");
    planned_from_service_spec(
        yaml_path,
        service_name,
        service_namespace,
        document_field(document, SPEC),
        None,
        None,
    )
}

/// Python `_collect_from_infer_service_set`.
pub fn collect_from_infer_service_set(
    document: &YamlValue,
    yaml_path: &str,
) -> Vec<PlannedNodePort> {
    let metadata = document_field(document, METADATA);
    let service_namespace = metadata
        .and_then(|metadata| metadata.get(NAMESPACE))
        .and_then(YamlValue::as_str)
        .unwrap_or("");
    let infer_set_name = metadata
        .and_then(|metadata| metadata.get(NAME))
        .and_then(YamlValue::as_str)
        .unwrap_or("");
    let mut planned = Vec::new();
    let Some(template) = document
        .get(SPEC)
        .and_then(|spec| spec.get("template"))
        .filter(|value| value.as_map().is_some())
    else {
        return planned;
    };
    let Some(roles) = template.get("roles").and_then(YamlValue::as_seq) else {
        return planned;
    };
    for role in roles {
        if role.as_map().is_none() {
            continue;
        }
        let role_name = role
            .get(NAME)
            .and_then(YamlValue::as_str)
            .unwrap_or("")
            .to_lowercase();
        let Some(services) = role.get("services").and_then(YamlValue::as_seq) else {
            continue;
        };
        for service in services {
            if service.as_map().is_none() {
                continue;
            }
            let service_name = service.get(NAME).and_then(YamlValue::as_str).unwrap_or("");
            if role_name == "controller" && is_observability_service_name(service_name) {
                let Some(entries) = service
                    .get(SPEC)
                    .and_then(|spec| spec.get(PORTS))
                    .and_then(YamlValue::as_seq)
                else {
                    continue;
                };
                for entry in entries {
                    if entry.as_map().is_none() {
                        continue;
                    }
                    let Some(node_port) = entry
                        .get(NODE_PORT)
                        .filter(|value| value_truthy(value))
                        .and_then(yaml_int)
                    else {
                        continue;
                    };
                    let container_port = entry.get(PORT).and_then(yaml_int);
                    planned.push(PlannedNodePort {
                        port: node_port,
                        yaml_path: yaml_path.to_string(),
                        service_name: service_name.to_string(),
                        service_namespace: service_namespace.to_string(),
                        purpose: "Controller observability".to_string(),
                        container_port,
                        infer_set_name: Some(infer_set_name.to_string()),
                        role_name: Some(role_name.clone()),
                    });
                }
                continue;
            }
            planned.extend(planned_from_service_spec(
                yaml_path,
                service_name,
                service_namespace,
                service.get(SPEC),
                Some(infer_set_name),
                Some(&role_name),
            ));
        }
    }
    planned
}

/// Python `collect_planned_nodeports` over `(yaml_path, documents)` pairs.
pub fn collect_planned_nodeports<'a, I>(files: I) -> Vec<PlannedNodePort>
where
    I: IntoIterator<Item = (&'a str, &'a [YamlValue])>,
{
    let mut planned = Vec::new();
    for (yaml_path, documents) in files {
        if yaml_path.is_empty() {
            continue;
        }
        for document in documents {
            if document.as_map().is_none() {
                continue;
            }
            match document.get(KIND).and_then(YamlValue::as_str) {
                Some(KIND_SERVICE) => planned.extend(collect_from_service_doc(document, yaml_path)),
                Some(KIND_INFER_SERVICE_SET) => {
                    planned.extend(collect_from_infer_service_set(document, yaml_path))
                }
                _ => {}
            }
        }
    }
    planned
}

/// Python `collect_cluster_nodeports` on the parsed `kubectl get svc -A -o json`
/// payload.
pub fn collect_cluster_nodeports(
    data: &JsonValue,
) -> Result<BTreeMap<i64, ClusterNodePort>, ManifestError> {
    let Some(object) = data.as_object() else {
        return Err(ManifestError::new(
            "[NodePort] invalid kubectl json output: expected object",
        ));
    };
    let mut used = BTreeMap::new();
    let items = object
        .iter()
        .find(|(key, _)| key == "items")
        .map(|(_, value)| value)
        .and_then(JsonValue::as_array);
    let Some(items) = items else {
        return Ok(used);
    };
    for item in items {
        if !item.is_object() {
            continue;
        }
        let metadata = item.get(METADATA);
        let namespace = metadata
            .and_then(|metadata| metadata.get(NAMESPACE))
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        let name = metadata
            .and_then(|metadata| metadata.get(NAME))
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        let Some(entries) = item
            .get(SPEC)
            .and_then(|spec| spec.get(PORTS))
            .and_then(JsonValue::as_array)
        else {
            continue;
        };
        for entry in entries {
            if !entry.is_object() {
                continue;
            }
            let Some(node_port) = truthy_node_port(entry.get(NODE_PORT)) else {
                continue;
            };
            let Some(port) = python_int(node_port) else {
                continue;
            };
            used.insert(
                port,
                ClusterNodePort {
                    port,
                    namespace: namespace.to_string(),
                    service_name: name.to_string(),
                },
            );
        }
    }
    Ok(used)
}

/// Python `_matches_crd_service_name`.
pub fn matches_crd_service_name(planned: &PlannedNodePort, owner_name: &str) -> bool {
    let (Some(infer_set_name), Some(role_name)) = (&planned.infer_set_name, &planned.role_name)
    else {
        return false;
    };
    if infer_set_name.is_empty() || role_name.is_empty() {
        return false;
    }
    let pattern = format!(
        "^{}-{}-\\d+-{}$",
        regex::escape(&planned.service_name),
        regex::escape(infer_set_name),
        regex::escape(role_name)
    );
    RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .build()
        .map(|regex| regex.is_match(owner_name))
        .unwrap_or(false)
}

/// Python `_is_self_owned`.
pub fn is_self_owned(planned: &PlannedNodePort, owner: &ClusterNodePort, job_id: &str) -> bool {
    let planned_ns = if planned.service_namespace.is_empty() {
        job_id
    } else {
        planned.service_namespace.as_str()
    };
    if owner.namespace != planned_ns {
        return false;
    }
    owner.service_name == planned.service_name
        || matches_crd_service_name(planned, &owner.service_name)
}

/// Python `find_conflicts`.
pub fn find_conflicts(
    planned: &[PlannedNodePort],
    cluster: &BTreeMap<i64, ClusterNodePort>,
    job_id: &str,
) -> Vec<(PlannedNodePort, ClusterNodePort)> {
    let mut conflicts = Vec::new();
    let mut seen_ports: Vec<i64> = Vec::new();
    for item in planned {
        let Some(owner) = cluster.get(&item.port) else {
            continue;
        };
        if is_self_owned(item, owner, job_id) {
            continue;
        }
        if seen_ports.contains(&item.port) {
            continue;
        }
        seen_ports.push(item.port);
        conflicts.push((item.clone(), owner.clone()));
    }
    conflicts
}

/// Python `allocate_free_port`.
pub fn allocate_free_port(
    old_port: i64,
    cluster: &BTreeMap<i64, ClusterNodePort>,
    planned: &[PlannedNodePort],
    reserved_extra: &[i64],
) -> Result<i64, ManifestError> {
    let mut reserved: Vec<i64> = cluster.keys().copied().collect();
    for item in planned {
        if !reserved.contains(&item.port) {
            reserved.push(item.port);
        }
    }
    for port in reserved_extra {
        if !reserved.contains(port) {
            reserved.push(*port);
        }
    }
    let span = NODEPORT_MAX - NODEPORT_MIN + 1;
    let mut candidate = if old_port + 1 > NODEPORT_MAX {
        NODEPORT_MIN
    } else {
        old_port + 1
    };
    for _ in 0..span {
        if !reserved.contains(&candidate) {
            return Ok(candidate);
        }
        candidate += 1;
        if candidate > NODEPORT_MAX {
            candidate = NODEPORT_MIN;
        }
    }
    Err(ManifestError::new(format!(
        "[NodePort] no free nodePort in [{NODEPORT_MIN}, {NODEPORT_MAX}] to replace {old_port}. \
         If the cluster uses a custom --service-node-port-range, align yaml ports with that range."
    )))
}

/// Python `allocate_free_ports`: old port -> new port for each conflict.
pub fn allocate_free_ports(
    conflicts: &[(PlannedNodePort, ClusterNodePort)],
    cluster: &BTreeMap<i64, ClusterNodePort>,
    planned: &[PlannedNodePort],
) -> Result<BTreeMap<i64, i64>, ManifestError> {
    let mut remapping = BTreeMap::new();
    let mut reserved_extra: Vec<i64> = Vec::new();
    for (item, _owner) in conflicts {
        if remapping.contains_key(&item.port) {
            continue;
        }
        let chosen = allocate_free_port(item.port, cluster, planned, &reserved_extra)?;
        remapping.insert(item.port, chosen);
        reserved_extra.push(chosen);
    }
    Ok(remapping)
}

/// Python `_format_conflict_guidance`.
pub fn format_conflict_guidance(item: &PlannedNodePort, owner: &ClusterNodePort) -> String {
    let config_key = config_key_for(&item.purpose);
    [
        "[NodePort] ERROR: NodePort conflict (same outcome as deploy without remap).".to_string(),
        format!("  Conflicting port: {} ({})", item.port, item.purpose),
        format!(
            "  Already allocated by: namespace={} service={}",
            owner.namespace, owner.service_name
        ),
        "  Kubernetes rejects Service create with: nodePort already allocated".to_string(),
        String::new(),
        "How to fix:".to_string(),
        format!(
            "  1) Manually set motor_deploy_config.{config_key} in user_config.json to a free NodePort"
        ),
        "     (remap does not rewrite user_config; keep config in sync before next generate/deploy)"
            .to_string(),
        "  2) Or edit nodePort in generated yaml under output_yamls/ (or yaml_template/), then redeploy"
            .to_string(),
        format!("  Suggested NodePort range: {NODEPORT_MIN}-{NODEPORT_MAX}"),
    ]
    .join("\n")
}

/// Python `_validate_user_port`.
pub fn validate_user_port(
    port: i64,
    old_port: i64,
    cluster: &BTreeMap<i64, ClusterNodePort>,
    planned: &[PlannedNodePort],
    remapping: &BTreeMap<i64, i64>,
    job_id: &str,
) -> Result<(), ManifestError> {
    if !(NODEPORT_MIN..=NODEPORT_MAX).contains(&port) {
        return Err(ManifestError::new(format!(
            "[NodePort] invalid port {port}: out of range. Suggested NodePort range: {NODEPORT_MIN}-{NODEPORT_MAX}"
        )));
    }
    if let Some(owner) = cluster.get(&port) {
        let matching = planned.iter().find(|item| item.port == old_port);
        let allowed = matching
            .map(|item| is_self_owned(item, owner, job_id))
            .unwrap_or(false);
        if !allowed {
            return Err(ManifestError::new(format!(
                "[NodePort] invalid port {port}: already allocated by namespace={} service={}. Suggested NodePort range: {NODEPORT_MIN}-{NODEPORT_MAX}",
                owner.namespace, owner.service_name
            )));
        }
    }
    let mut reserved_targets: Vec<i64> = remapping.values().copied().collect();
    for item in planned {
        if item.port == old_port {
            continue;
        }
        let effective = remapping.get(&item.port).copied().unwrap_or(item.port);
        if !reserved_targets.contains(&effective) {
            reserved_targets.push(effective);
        }
    }
    if reserved_targets.contains(&port) {
        return Err(ManifestError::new(format!(
            "[NodePort] invalid port {port}: already reserved by this deploy plan. Suggested NodePort range: {NODEPORT_MIN}-{NODEPORT_MAX}"
        )));
    }
    Ok(())
}

/// Python `_rewrite_ports_in_spec`.
pub fn rewrite_ports_in_spec(spec: &mut YamlValue, remapping: &BTreeMap<i64, i64>) -> bool {
    let mut changed = false;
    let Some(entries) = spec.get_mut(PORTS).and_then(YamlValue::as_seq_mut) else {
        return false;
    };
    for entry in entries {
        if entry.as_map().is_none() {
            continue;
        }
        let Some(node_port) = entry.get(NODE_PORT) else {
            continue;
        };
        let Some(old_port) = yaml_int(node_port) else {
            continue;
        };
        let Some(new_port) = remapping.get(&old_port) else {
            continue;
        };
        entry.set(NODE_PORT, YamlValue::Int(*new_port));
        changed = true;
    }
    changed
}

/// Python `_rewrite_service_doc`.
pub fn rewrite_service_doc(document: &mut YamlValue, remapping: &BTreeMap<i64, i64>) -> bool {
    document
        .get_mut(SPEC)
        .map(|spec| rewrite_ports_in_spec(spec, remapping))
        .unwrap_or(false)
}

/// Python `_rewrite_infer_service_set`.
pub fn rewrite_infer_service_set(document: &mut YamlValue, remapping: &BTreeMap<i64, i64>) -> bool {
    let mut changed = false;
    let Some(template) = document
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut("template"))
        .filter(|value| value.as_map().is_some())
    else {
        return false;
    };
    let Some(roles) = template.get_mut("roles").and_then(YamlValue::as_seq_mut) else {
        return false;
    };
    for role in roles {
        if role.as_map().is_none() {
            continue;
        }
        let Some(services) = role.get_mut("services").and_then(YamlValue::as_seq_mut) else {
            continue;
        };
        for service in services {
            if service.as_map().is_none() {
                continue;
            }
            if let Some(spec) = service.get_mut(SPEC) {
                if rewrite_ports_in_spec(spec, remapping) {
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Python `rewrite_yaml_nodeports` for one document list.
pub fn rewrite_documents(documents: &mut [YamlValue], remapping: &BTreeMap<i64, i64>) -> bool {
    if remapping.is_empty() {
        return false;
    }
    let mut changed = false;
    for document in documents {
        if document.as_map().is_none() {
            continue;
        }
        let kind = document
            .get(KIND)
            .and_then(YamlValue::as_str)
            .map(str::to_string);
        match kind.as_deref() {
            Some(KIND_SERVICE) => changed |= rewrite_service_doc(document, remapping),
            Some(KIND_INFER_SERVICE_SET) => {
                changed |= rewrite_infer_service_set(document, remapping)
            }
            _ => {}
        }
    }
    changed
}

/// Python `_log_final_port_summary` values: `(infer, coordinator_obs,
/// controller_obs)` where absent purposes render as `-`.
pub fn port_summary(
    planned: &[PlannedNodePort],
    remapping: &BTreeMap<i64, i64>,
) -> (String, String, String) {
    let mut by_purpose: Vec<(String, i64)> = Vec::new();
    for item in planned {
        let final_port = remapping.get(&item.port).copied().unwrap_or(item.port);
        if !by_purpose
            .iter()
            .any(|(purpose, _)| purpose == &item.purpose)
        {
            by_purpose.push((item.purpose.clone(), final_port));
        }
    }
    let lookup = |purpose: &str| {
        by_purpose
            .iter()
            .find(|(name, _)| name == purpose)
            .map(|(_, port)| port.to_string())
            .unwrap_or_else(|| "-".to_string())
    };
    (
        lookup("Coordinator infer"),
        lookup("Coordinator metrics"),
        lookup("Controller observability"),
    )
}

/// Convenience wrapper used by the CLI: parse a `kubectl get svc` payload from
/// text and collect the occupants.
pub fn collect_cluster_nodeports_text(
    text: &str,
) -> Result<BTreeMap<i64, ClusterNodePort>, ManifestError> {
    let data = JsonValue::parse(text).map_err(|error| {
        ManifestError::new(format!("[NodePort] invalid kubectl json output: {error}"))
    })?;
    collect_cluster_nodeports(&data)
}
