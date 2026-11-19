// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Startup port probe / allocation, ported from
//! `motor/common/utils/port_allocator.py`.
//!
//! * `probe_tcp` binds an exclusive listening socket with `SO_REUSEADDR` set
//!   before `bind`, then closes it;
//! * `allocate_strict` keeps the preferred port or raises
//!   `[Port] <name> port <port> is in use on <host>; this port must be
//!   exclusive.`;
//! * `allocate_auto` scans `[port, port + scan_range)` and skips the reserved
//!   set, raising `[Port] <name>: no free port in [<lo>, <hi>] on <host>.`;
//! * the three component entry points (`apply_coordinator_ports`,
//!   `apply_controller_ports`, `apply_node_manager_ports`) mutate the
//!   typed config and return the rendered `[Port Matrix]` rows.

use std::collections::BTreeSet;
use std::fmt;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde_json::Value;
use socket2::{Domain, Protocol, Socket, Type};

use motor_config::controller::ControllerConfig;
use motor_config::coordinator::CoordinatorConfig;
use motor_config::node_manager::NodeManagerConfig;
use motor_config::port_allocator_config::PortAllocatorConfig;
use motor_config::resolver::{normalize_keys, ConfigResolver};

use crate::net::{detect_family, format_address, split_address, AddressFamily};

/// Logger prefix used by every matrix line.
pub const MATRIX_PREFIX: &str = "[Port Matrix]";

/// One rendered port row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortRow {
    /// Component label.
    pub component: String,
    /// Bind host.
    pub bind_host: String,
    /// Port.
    pub port: i64,
    /// Protocol (`TCP`).
    pub proto: String,
    /// Strategy (`strict` / `auto` / `config` / `remote`).
    pub strategy: String,
    /// Human-readable purpose.
    pub purpose: String,
}

/// Raised when a port cannot be allocated under the chosen strategy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortConflictError(pub String);

impl fmt::Display for PortConflictError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for PortConflictError {}

fn socket_host(host: &str) -> &str {
    if host.len() >= 2 && host.starts_with('[') && host.ends_with(']') {
        &host[1..host.len() - 1]
    } else {
        host
    }
}

fn domain_for(host: &str) -> Domain {
    match detect_family(host) {
        AddressFamily::V6 => Domain::IPV6,
        AddressFamily::V4 => Domain::IPV4,
    }
}

/// Python `PortAllocator`.
pub struct PortAllocator;

impl PortAllocator {
    /// Probe a TCP port by binding and listening once.
    #[must_use]
    pub fn probe_tcp(host: &str, port: i64, timeout: Duration) -> bool {
        let bind_host = socket_host(host);
        let domain = domain_for(bind_host);
        let Ok(socket) = Socket::new(domain, Type::STREAM, Some(Protocol::TCP)) else {
            return false;
        };
        #[cfg(unix)]
        {
            let _ = motor_sys::set_reuse_address(&socket, true);
        }
        let address = format_address(bind_host, port);
        let Ok(addresses) = address.to_socket_addrs() else {
            return false;
        };
        let Some(address) = addresses.into_iter().next() else {
            return false;
        };
        if socket.bind(&address.into()).is_err() {
            return false;
        }
        let _ = socket.listen(1);
        let _ = timeout;
        true
    }

    /// Keep `port` when it is free, otherwise raise [`PortConflictError`].
    ///
    /// # Errors
    /// Returns the Python `must be exclusive` message.
    pub fn allocate_strict(
        host: &str,
        port: i64,
        name: &str,
        timeout: Duration,
    ) -> Result<i64, PortConflictError> {
        if Self::probe_tcp(host, port, timeout) {
            Ok(port)
        } else {
            Err(PortConflictError(format!(
                "[Port] {name} port {port} is in use on {host}; this port must be exclusive."
            )))
        }
    }

    /// Scan `[port, port + scan_range)` skipping `skip_ports`.
    ///
    /// # Errors
    /// Returns the Python `no free port` message when every candidate is busy.
    pub fn allocate_auto(
        host: &str,
        port: i64,
        name: &str,
        scan_range: i64,
        timeout: Duration,
        skip_ports: Option<&BTreeSet<i64>>,
    ) -> Result<i64, PortConflictError> {
        let blocked = skip_ports.cloned().unwrap_or_default();
        let end = port.saturating_add(scan_range.max(0));
        let mut candidate = port;
        while candidate < end {
            if !blocked.contains(&candidate) && Self::probe_tcp(host, candidate, timeout) {
                return Ok(candidate);
            }
            candidate += 1;
        }
        Err(PortConflictError(format!(
            "[Port] {name}: no free port in [{port}, {}] on {host}.",
            port.saturating_add(scan_range.max(0) - 1)
        )))
    }

    /// Allocate then broadcast, wrapping a broadcast failure.
    ///
    /// # Errors
    /// Returns the allocation error or `allocated <p> but broadcast failed: ...`.
    pub fn allocate_auto_broadcast<F>(
        host: &str,
        port: i64,
        name: &str,
        mut broadcast: F,
        scan_range: i64,
        timeout: Duration,
    ) -> Result<i64, PortConflictError>
    where
        F: FnMut(i64) -> Result<(), String>,
    {
        let chosen = Self::allocate_auto(host, port, name, scan_range, timeout, None)?;
        broadcast(chosen).map_err(|error| {
            PortConflictError(format!(
                "[Port] {name}: allocated {chosen} but broadcast failed: {error}"
            ))
        })?;
        Ok(chosen)
    }

    /// Check that a remote port accepts a TCP connection.
    #[must_use]
    pub fn check_remote_reachable(host: &str, port: i64, timeout: Duration) -> bool {
        let connect_host = socket_host(host);
        let address = format_address(connect_host, port);
        let Ok(mut addresses) = address.to_socket_addrs() else {
            return false;
        };
        addresses.any(|candidate| TcpStream::connect_timeout(&candidate, timeout).is_ok())
    }
}

fn row(component: &str, bind_host: &str, port: i64, strategy: &str, purpose: &str) -> PortRow {
    PortRow {
        component: component.to_string(),
        bind_host: bind_host.to_string(),
        port,
        proto: "TCP".to_string(),
        strategy: strategy.to_string(),
        purpose: purpose.to_string(),
    }
}

/// Render one row exactly like the Python `%s %-13s %-15s %-7d %-7s %-11s %s`.
#[must_use]
pub fn render_row(item: &PortRow) -> String {
    format!(
        "{MATRIX_PREFIX} {:<13} {:<15} {:<7} {:<7} {:<11} {}",
        item.component, item.bind_host, item.port, item.proto, item.strategy, item.purpose
    )
}

/// Render the full matrix block (empty rows render nothing).
#[must_use]
pub fn render_matrix(rows: &[PortRow]) -> Vec<String> {
    if rows.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        format!("{MATRIX_PREFIX} ================================================================"),
        format!(
            "{MATRIX_PREFIX} Component     Bind Host       Port    Proto   Strategy    Purpose"
        ),
        format!("{MATRIX_PREFIX} ----------------------------------------------------------------"),
    ];
    lines.extend(rows.iter().map(render_row));
    lines.push(format!(
        "{MATRIX_PREFIX} ================================================================"
    ));
    lines
}

fn log_matrix(rows: &[PortRow]) {
    for line in render_matrix(rows) {
        tracing::info!("{line}");
    }
}

fn alloc_strategy(config: &PortAllocatorConfig, kind: &str) -> String {
    if config.enable {
        kind.to_string()
    } else {
        "config".to_string()
    }
}

fn maybe_strict(
    config: &PortAllocatorConfig,
    host: &str,
    port: i64,
    name: &str,
    timeout: Duration,
) -> Result<i64, PortConflictError> {
    if !config.enable {
        return Ok(port);
    }
    PortAllocator::allocate_strict(host, port, name, timeout)
}

fn maybe_auto(
    config: &PortAllocatorConfig,
    host: &str,
    port: i64,
    name: &str,
    scan_range: i64,
    timeout: Duration,
    skip_ports: Option<&BTreeSet<i64>>,
) -> Result<i64, PortConflictError> {
    if !config.enable {
        return Ok(port);
    }
    PortAllocator::allocate_auto(host, port, name, scan_range, timeout, skip_ports)
}

fn parse_host_port(address: &str, default_port: i64) -> (String, i64) {
    if address.is_empty() {
        return (String::new(), default_port);
    }
    let (host, port_text) = split_address(address);
    if port_text.is_empty() {
        let host = if host.is_empty() {
            "127.0.0.1".to_string()
        } else {
            host
        };
        return (host, default_port);
    }
    match port_text.parse::<i64>() {
        Ok(port) => {
            let host = if host.is_empty() {
                "127.0.0.1".to_string()
            } else {
                host
            };
            (host, port)
        }
        Err(_) => (address.to_string(), default_port),
    }
}

fn strip_endpoint_host(endpoint: &str) -> String {
    let rest = endpoint
        .split_once("://")
        .map(|(_, tail)| tail)
        .unwrap_or(endpoint);
    rest.split('/').next().unwrap_or("").to_string()
}

fn as_port(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if value.is_null() {
        return None;
    }
    let port = match value {
        Value::String(text) => text.parse::<i64>().ok()?,
        Value::Number(number) => number.as_i64()?,
        Value::Bool(flag) if *flag => 1,
        _ => return None,
    };
    (1..=65535).contains(&port).then_some(port)
}

fn as_port_value(value: Option<i64>) -> Option<i64> {
    value.filter(|port| (1..=65535).contains(port))
}

fn role_name(role: &str) -> &'static str {
    match role.to_ascii_lowercase().as_str() {
        "encode" => "Encode",
        "prefill" => "Prefill",
        "decode" => "Decode",
        "union" | "both" => "Union",
        _ => "Engine",
    }
}

fn engine_section_key(role: &str) -> Option<&'static str> {
    match role.to_ascii_lowercase().as_str() {
        "encode" => Some("motor_engine_encode_config"),
        "prefill" => Some("motor_engine_prefill_config"),
        "decode" => Some("motor_engine_decode_config"),
        "union" | "both" => Some("motor_engine_union_config"),
        _ => None,
    }
}

fn load_user_config(path: Option<&str>) -> Value {
    let Some(path) = path else {
        return Value::Object(serde_json::Map::new());
    };
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or(Value::Object(serde_json::Map::new())),
        Err(_) => Value::Object(serde_json::Map::new()),
    }
}

fn kv_transfer_listen_ports(engine: &Value) -> Vec<(i64, &'static str)> {
    let Some(kv) = engine
        .get("kv_transfer_config")
        .filter(|value| value.is_object())
    else {
        return Vec::new();
    };
    if kv.as_object().is_none_or(|object| object.is_empty()) {
        return Vec::new();
    }
    let mut ports = Vec::new();
    let extra = kv
        .get("kv_connector_extra_config")
        .filter(|value| value.is_object());
    let connector = kv.get("kv_connector").and_then(Value::as_str);
    if connector == Some("MultiConnector") {
        let connectors = extra
            .and_then(|value| value.get("connectors"))
            .and_then(Value::as_array);
        if let Some(connectors) = connectors.filter(|items| !items.is_empty()) {
            if let Some(port) = as_port(connectors[0].get("kv_port")) {
                ports.push((port, "KV transfer"));
            }
            if connectors.len() > 1 {
                let store = &connectors[1];
                if store.get("kv_connector").and_then(Value::as_str) != Some("UCMConnector") {
                    let lookup = store.get("lookup_rpc_port").or_else(|| {
                        store
                            .get("kv_connector_extra_config")
                            .and_then(|value| value.get("lookup_rpc_port"))
                    });
                    if let Some(port) = as_port(lookup) {
                        ports.push((port, "KV lookup RPC"));
                    }
                }
            }
        }
        return ports;
    }
    if let Some(port) = as_port(kv.get("kv_port")) {
        ports.push((port, "KV transfer"));
    }
    if let Some(port) = extra.and_then(|value| as_port(value.get("lookup_rpc_port"))) {
        ports.push((port, "KV lookup RPC"));
    }
    ports
}

fn append_pd_engine_ports(
    rows: &mut Vec<PortRow>,
    config: &NodeManagerConfig,
    host: &str,
    seen: &mut BTreeSet<(i64, String)>,
) {
    let role = config.basic_config.role.as_str().to_ascii_lowercase();
    let component = role_name(&role);
    let Some(section_key) = engine_section_key(&role) else {
        return;
    };
    let raw = load_user_config(config.config_path.as_deref());
    let Some(section) = raw.get(section_key).filter(|value| value.is_object()) else {
        return;
    };

    let mut emit = |port: Option<i64>, purpose: &str| {
        let Some(port) = port else {
            return;
        };
        let key = (port, purpose.to_string());
        if seen.insert(key) {
            rows.push(row(component, host, port, "config", purpose));
        }
    };

    let resolver = ConfigResolver::new(section, None);
    let parallel = resolver.get_parallel_config();
    emit(as_port(parallel.get("dp_rpc_port")), "DP RPC");
    let engine_cfg = section
        .get("engine_config")
        .cloned()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    let engine = normalize_keys(&engine_cfg);
    if !engine.is_object() {
        return;
    }
    for (port, purpose) in kv_transfer_listen_ports(&engine) {
        emit(Some(port), purpose);
    }
    emit(
        as_port(
            engine
                .get("master_port")
                .or_else(|| engine.get("master-port")),
        ),
        "PCP master",
    );
    emit(
        as_port(
            engine
                .get("disaggregation_bootstrap_port")
                .or_else(|| engine.get("disaggregation-bootstrap-port")),
        ),
        "PD bootstrap",
    );
    let model_loader = engine.get("model_loader_extra_config");
    let model_loader = match model_loader {
        Some(Value::String(text)) => serde_json::from_str::<Value>(text).ok(),
        Some(value) => Some(value.clone()),
        None => None,
    };
    if let Some(loader) = model_loader.filter(|value| value.is_object()) {
        emit(
            as_port(
                loader
                    .get("listen_port")
                    .or_else(|| loader.get("LISTEN_PORT")),
            ),
            "D2D listen",
        );
    }
}

fn append_etcd(rows: &mut Vec<PortRow>, etcd: &motor_config::etcd_config::EtcdConfig) {
    if etcd.enable_etcd_persistence {
        rows.push(row(
            "etcd",
            &etcd.etcd_host,
            etcd.etcd_port,
            "remote",
            "etcd persistence",
        ));
    }
}

/// `apply_coordinator_ports` — mutate the coordinator API ports and render.
///
/// # Errors
/// Returns [`PortConflictError`] when a strict/auto port cannot be allocated.
pub fn apply_coordinator_ports(
    config: &mut CoordinatorConfig,
) -> Result<Vec<PortRow>, PortConflictError> {
    let allocator =
        crate::port_allocator::PortAllocatorConfigView::from(&config.port_allocator_config);
    let host = allocator.bind_host.clone();
    let probe_timeout = allocator.probe_timeout;
    let remote_timeout = allocator.remote_timeout;
    let scan_range = allocator.scan_range;
    let mut rows: Vec<PortRow> = Vec::new();

    let strict_kind = alloc_strategy(&config.port_allocator_config, "strict");
    let api_infer_port = maybe_strict(
        &config.port_allocator_config,
        &host,
        config.api_config.coordinator_api_infer_port,
        "coordinator_api_infer_port",
        probe_timeout,
    )?;
    config.api_config.coordinator_api_infer_port = api_infer_port;
    rows.push(row(
        "Coordinator",
        &host,
        api_infer_port,
        &strict_kind,
        "infer API (external)",
    ));

    let auto_kind = alloc_strategy(&config.port_allocator_config, "auto");
    let mgmt_port = maybe_auto(
        &config.port_allocator_config,
        &host,
        config.api_config.coordinator_api_mgmt_port,
        "coordinator_api_mgmt_port",
        scan_range,
        probe_timeout,
        None,
    )?;
    config.api_config.coordinator_api_mgmt_port = mgmt_port;
    rows.push(row("Coordinator", &host, mgmt_port, &auto_kind, "mgmt API"));

    let obs_port = maybe_auto(
        &config.port_allocator_config,
        &host,
        config.api_config.coordinator_obs_port,
        "coordinator_obs_port",
        scan_range,
        probe_timeout,
        None,
    )?;
    config.api_config.coordinator_obs_port = obs_port;
    rows.push(row(
        "Coordinator",
        &host,
        obs_port,
        &auto_kind,
        "observability API",
    ));

    let workers = &config.inference_workers_config;
    if workers.worker_metaserver_base_port > 0 {
        for index in 0..workers.num_workers {
            rows.push(row(
                "Coordinator",
                &host,
                workers.worker_metaserver_base_port + index,
                "config",
                &format!("worker metaserver #{index}"),
            ));
        }
    }

    let kv = &mut config.scheduler_config.kv_conductor_config;
    if !kv.conductor_service.is_empty() {
        let (conductor_host, conductor_port) =
            parse_host_port(&kv.conductor_service, kv.http_server_port);
        if !conductor_host.is_empty() {
            let reachable = if config.port_allocator_config.enable {
                PortAllocator::check_remote_reachable(
                    &conductor_host,
                    conductor_port,
                    remote_timeout,
                )
            } else {
                true
            };
            rows.push(row(
                "Conductor",
                &conductor_host,
                conductor_port,
                "remote",
                &format!("KV pool conductor (reachable={reachable})"),
            ));
            if !reachable {
                tracing::warn!(
                    "[Port] Mooncake Conductor {} not reachable at startup",
                    format_address(&conductor_host, conductor_port)
                );
            }
        }
        let http_port = maybe_auto(
            &config.port_allocator_config,
            &host,
            kv.http_server_port,
            "http_server_port",
            scan_range,
            probe_timeout,
            None,
        )?;
        kv.http_server_port = http_port;
        rows.push(row(
            "Coordinator",
            &host,
            http_port,
            &auto_kind,
            "Conductor callback HTTP",
        ));
    }

    if config.render_config.enable {
        rows.push(row(
            "Render",
            &config.render_config.endpoint.host,
            config.render_config.endpoint.port,
            "config",
            "vLLM Render sidecar",
        ));
    }

    let metrics = &config.prometheus_metrics_config;
    if metrics.enable_kv_store_metrics {
        let mut metrics_port = metrics.kv_store_metrics_port;
        if metrics_port == 0 {
            metrics_port = if metrics.kv_store_backend.eq_ignore_ascii_case("mooncake") {
                50088
            } else {
                50090
            };
        }
        let mut metrics_host = if metrics.kv_store_service.is_empty() {
            "remote".to_string()
        } else {
            metrics.kv_store_service.clone()
        };
        if !metrics.kv_store_metrics_endpoint.is_empty() {
            let stripped = strip_endpoint_host(&metrics.kv_store_metrics_endpoint);
            let (parsed_host, parsed_port) = parse_host_port(&stripped, metrics_port);
            if !parsed_host.is_empty() {
                metrics_host = parsed_host;
            }
            if parsed_port != 0 {
                metrics_port = parsed_port;
            }
        }
        rows.push(row(
            "KVMetrics",
            &metrics_host,
            metrics_port,
            "remote",
            "KV store Prometheus scrape",
        ));
    }

    append_etcd(&mut rows, &config.etcd_config);
    log_matrix(&rows);
    Ok(rows)
}

/// `apply_controller_ports`.
///
/// # Errors
/// Returns [`PortConflictError`] when a port cannot be allocated.
pub fn apply_controller_ports(
    config: &mut ControllerConfig,
) -> Result<Vec<PortRow>, PortConflictError> {
    let view = crate::port_allocator::PortAllocatorConfigView::from(&config.port_allocator_config);
    let host = view.bind_host.clone();
    let mut rows = Vec::new();
    let strict = maybe_strict(
        &config.port_allocator_config,
        &host,
        config.api_config.controller_api_port,
        "controller_api_port",
        view.probe_timeout,
    )?;
    config.api_config.controller_api_port = strict;
    rows.push(row(
        "Controller",
        &host,
        strict,
        &alloc_strategy(&config.port_allocator_config, "strict"),
        "mgmt API (external)",
    ));
    let obs = maybe_auto(
        &config.port_allocator_config,
        &host,
        config.api_config.observability_api_port,
        "observability_api_port",
        view.scan_range,
        view.probe_timeout,
        None,
    )?;
    config.api_config.observability_api_port = obs;
    rows.push(row(
        "Controller",
        &host,
        obs,
        &alloc_strategy(&config.port_allocator_config, "auto"),
        "observability API",
    ));
    append_etcd(&mut rows, &config.etcd_config);
    log_matrix(&rows);
    Ok(rows)
}

/// `apply_node_manager_ports`.
///
/// # Errors
/// Returns [`PortConflictError`] when a port cannot be allocated.
pub fn apply_node_manager_ports(
    config: &mut NodeManagerConfig,
) -> Result<Vec<PortRow>, PortConflictError> {
    let view = crate::port_allocator::PortAllocatorConfigView::from(&config.port_allocator_config);
    let host = view.bind_host.clone();
    let pac = config.port_allocator_config.clone();
    let auto_kind = alloc_strategy(&pac, "auto");
    let mut rows = Vec::new();
    let role = config.basic_config.role.as_str().to_ascii_lowercase();
    let engine = role_name(&role).to_string();
    let mut seen: BTreeSet<(i64, String)> = BTreeSet::new();

    let mut reserved: BTreeSet<i64> = BTreeSet::new();
    reserved.insert(config.api_config.node_manager_port);
    for port in &config.endpoint_config.service_ports {
        if let Ok(port) = port.parse::<i64>() {
            reserved.insert(port);
        }
    }
    let single = &config.single_container_config;
    if single.single_container_flag {
        for port in [single.kv_port, single.lookup_rpc_port, single.dp_rpc_port]
            .into_iter()
            .flatten()
        {
            reserved.insert(port);
        }
    }
    let mut allocated: BTreeSet<i64> = BTreeSet::new();
    let mut auto = |preferred: i64, name: &str| -> Result<i64, PortConflictError> {
        let mut skip = reserved.clone();
        skip.remove(&preferred);
        skip.extend(allocated.iter().copied());
        let port = maybe_auto(
            &pac,
            &host,
            preferred,
            name,
            view.scan_range,
            view.probe_timeout,
            Some(&skip),
        )?;
        allocated.insert(port);
        Ok(port)
    };
    let mut emit = |rows: &mut Vec<PortRow>, port: Option<i64>, strategy: &str, purpose: &str| {
        let Some(port) = port else {
            return;
        };
        let key = (port, purpose.to_string());
        if seen.insert(key) {
            rows.push(row(&engine, &host, port, strategy, purpose));
        }
    };

    let nm_port = auto(config.api_config.node_manager_port, "node_manager_port")?;
    config.api_config.node_manager_port = nm_port;
    rows.push(row("NodeManager", &host, nm_port, &auto_kind, "NM API"));

    if config.endpoint_config.service_ports.is_empty() {
        emit(
            &mut rows,
            as_port_value(Some(config.endpoint_config.base_port)),
            "config",
            "business base",
        );
    } else {
        let mut updated: Vec<String> =
            Vec::with_capacity(config.endpoint_config.service_ports.len());
        let preferred: Vec<i64> = config
            .endpoint_config
            .service_ports
            .iter()
            .filter_map(|port| port.parse::<i64>().ok())
            .collect();
        for (index, port) in preferred.into_iter().enumerate() {
            let allocated_port = auto(port, &format!("service_ports[{index}]"))?;
            updated.push(allocated_port.to_string());
            emit(
                &mut rows,
                Some(allocated_port),
                &auto_kind,
                &format!("DP{index} business"),
            );
        }
        config.endpoint_config.service_ports = updated;
    }

    if let Some(bootstrap) = config.endpoint_config.bootstrap_port {
        emit(&mut rows, Some(bootstrap), "config", "PD bootstrap");
    }

    if config.single_container_config.single_container_flag {
        if let Some(port) = config.single_container_config.kv_port {
            let allocated_port = auto(port, "kv_port")?;
            config.single_container_config.kv_port = Some(allocated_port);
            emit(&mut rows, Some(allocated_port), &auto_kind, "KV transfer");
        }
        if let Some(port) = config.single_container_config.lookup_rpc_port {
            let allocated_port = auto(port, "lookup_rpc_port")?;
            config.single_container_config.lookup_rpc_port = Some(allocated_port);
            emit(&mut rows, Some(allocated_port), &auto_kind, "KV lookup RPC");
        }
        if let Some(port) = config.single_container_config.dp_rpc_port {
            let allocated_port = auto(port, "dp_rpc_port")?;
            config.single_container_config.dp_rpc_port = Some(allocated_port);
            emit(&mut rows, Some(allocated_port), &auto_kind, "DP RPC");
        }
    }

    if config.kv_cache_store_config.enable {
        emit(
            &mut rows,
            Some(config.kv_cache_store_config.port),
            "config",
            "KV MetaService RPC",
        );
        if config.kv_cache_store_config.store_http_port > 0 {
            emit(
                &mut rows,
                Some(config.kv_cache_store_config.store_http_port),
                "config",
                "Mooncake store HTTP",
            );
        }
    }

    if !config.single_container_config.single_container_flag {
        append_pd_engine_ports(&mut rows, config, &host, &mut seen);
    }
    log_matrix(&rows);
    Ok(rows)
}

/// `run_port_setup_or_exit`: run an apply function and turn conflicts into an
/// error the caller can log before exiting.
///
/// # Errors
/// Returns the [`PortConflictError`] message with ` Aborting.` appended.
pub fn run_port_setup<F>(apply: F) -> Result<(), PortConflictError>
where
    F: FnOnce() -> Result<(), PortConflictError>,
{
    apply().map_err(|error| PortConflictError(format!("{error} Aborting.")))
}

/// Borrowed view of the allocator settings shared by the three entry points.
pub struct PortAllocatorConfigView {
    /// Bind host.
    pub bind_host: String,
    /// Scan range.
    pub scan_range: i64,
    /// Probe timeout.
    pub probe_timeout: Duration,
    /// Remote check timeout.
    pub remote_timeout: Duration,
}

impl From<&PortAllocatorConfig> for PortAllocatorConfigView {
    fn from(config: &PortAllocatorConfig) -> Self {
        Self {
            bind_host: config.bind_host.clone(),
            scan_range: config.scan_range,
            probe_timeout: Duration::from_secs_f64(config.probe_timeout_seconds.max(0.0)),
            remote_timeout: Duration::from_secs_f64(config.remote_check_timeout_seconds.max(0.0)),
        }
    }
}
