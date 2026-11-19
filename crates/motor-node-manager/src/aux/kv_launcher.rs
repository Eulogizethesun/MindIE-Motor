// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! KV third-party payload launcher (PLAN A36: no importable Python shim).
//!
//! The Python reference launches three different payloads through `-m` module
//! entry points.  A cutover image must not ship any importable Motor module,
//! so every Motor-side decision (kind, config file, argv/env) lives here and
//! the payload itself is started through a frozen `python3 -c` literal that
//! only calls third-party APIs.  The literal text is frozen by the p7 golden
//! fixture (sha256), so a drift in either side fails the gate.
//!
//! Reference implementations:
//! * `motor/node_manager/core/services/memcache/lifecycle.py` (+ `worker.py`)
//! * `motor/node_manager/core/services/mooncake/lifecycle.py` (+ bootstraps)

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use motor_config::node_manager::KVCacheStoreConfig;

use crate::native_engine::OrderedJson;

/// Grace window that turns an immediate payload exit into a start failure
/// (`mooncake/lifecycle.py::_STARTUP_GRACE_SEC`).
pub const STARTUP_GRACE_SEC: f64 = 2.0;
/// Payload kind names of `bin/motor-kv-shim --kind`.
pub const KINDS: [&str; 4] = [
    "memcache-ls",
    "mooncake-ascend-850",
    "mooncake-ascend-800i",
    "mooncake-tcp",
];
/// Environment variable selecting the payload interpreter.
pub const PYTHON_ENV: &str = "MOTOR_KV_STORE_PYTHON";
/// Default interpreter used when [`PYTHON_ENV`] is unset.
pub const DEFAULT_PYTHON: &str = "python3";
/// HIXL listen-port key inside `ASCEND_GLOBAL_RESOURCE_CONFIG`.
pub const HIXL_LISTEN_CONFIG_KEY: &str = "comm_resource_config.listen_port";
/// Default HIXL listen port (`_STORE_HIXL_LISTEN_PORT`).
pub const DEFAULT_HIXL_LISTEN_PORT: &str = "26666";
/// Store config filename (`_STORE_CONFIG_FILENAME`).
pub const STORE_CONFIG_FILENAME: &str = "mooncake_store_config.json";
/// Default store config directory (`_DEFAULT_CONF_DIR`).
pub const DEFAULT_CONF_DIR: &str = "/usr/local/Ascend/Motor/conf";

/// Memcache LocalService payload: third-party API only.
pub const MEMCACHE_LS_LITERAL: &str = "import threading;from memcache_hybrid import DistributedObjectStore;DistributedObjectStore().init(0);threading.Event().wait()";

/// Mooncake bootstrap payload: ACL context, then the official store module.
pub const MOONCAKE_BOOTSTRAP_LITERAL: &str = "import logging,sys,runpy\n\
logging.basicConfig(stream=sys.stderr,level=logging.INFO,format=\"[mooncake store bootstrap] %(asctime)s %(levelname)s %(message)s\")\n\
try:\n    import acl\n    acl.init()\n    acl.rt.set_device(0)\nexcept Exception as exc:\n    logging.getLogger(\"motor.mooncake.store_bootstrap\").warning(\"ACL context init failed (non-fatal): %s\",exc)\n\
runpy.run_module(\"mooncake.mooncake_store_service\",run_name=\"__main__\")";

/// Mooncake TCP payload: the official store module without a device context.
pub const MOONCAKE_TCP_LITERAL: &str =
    "import runpy;runpy.run_module(\"mooncake.mooncake_store_service\",run_name=\"__main__\")";

/// KV payload kind resolved from the store configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KvShimKind {
    /// Memcache standalone LocalService.
    MemcacheLs,
    /// Mooncake store with the 850 (A5) device bootstrap.
    MooncakeAscend850,
    /// Mooncake store with the 800I device bootstrap.
    MooncakeAscend800i,
    /// Mooncake store speaking plain TCP (no device bootstrap).
    MooncakeTcp,
}

impl KvShimKind {
    /// Wire name accepted by `--kind`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MemcacheLs => "memcache-ls",
            Self::MooncakeAscend850 => "mooncake-ascend-850",
            Self::MooncakeAscend800i => "mooncake-ascend-800i",
            Self::MooncakeTcp => "mooncake-tcp",
        }
    }

    /// Frozen `python3 -c` literal for this kind.
    #[must_use]
    pub const fn literal(self) -> &'static str {
        match self {
            Self::MemcacheLs => MEMCACHE_LS_LITERAL,
            Self::MooncakeAscend850 | Self::MooncakeAscend800i => MOONCAKE_BOOTSTRAP_LITERAL,
            Self::MooncakeTcp => MOONCAKE_TCP_LITERAL,
        }
    }
}

impl FromStr for KvShimKind {
    type Err = KvLauncherError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "memcache-ls" => Ok(Self::MemcacheLs),
            "mooncake-ascend-850" => Ok(Self::MooncakeAscend850),
            "mooncake-ascend-800i" => Ok(Self::MooncakeAscend800i),
            "mooncake-tcp" => Ok(Self::MooncakeTcp),
            other => Err(KvLauncherError(format!(
                "unknown KV payload kind: {other} (expected one of {})",
                KINDS.join(", ")
            ))),
        }
    }
}

impl fmt::Display for KvShimKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Launcher configuration/validation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KvLauncherError(pub String);

impl fmt::Display for KvLauncherError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for KvLauncherError {}

/// One fully resolved payload launch.
#[derive(Debug, Clone, PartialEq)]
pub struct KvShimSpec {
    /// Payload kind.
    pub kind: KvShimKind,
    /// Full argv; `argv[0]` is the interpreter.
    pub argv: Vec<String>,
    /// Complete child environment (parent snapshot plus payload overrides).
    pub env: BTreeMap<String, String>,
    /// Process title override (`argv[0]` for the payload process).
    pub argv0: Option<String>,
    /// Mooncake store config path (written before the spawn).
    pub config_path: Option<String>,
    /// Mooncake store config file contents.
    pub config_contents: Option<String>,
    /// Immediate-exit grace window.
    pub startup_grace_sec: f64,
}

impl KvShimSpec {
    /// Apply the spec's filesystem side effect (store config file).
    ///
    /// # Errors
    /// Propagates directory/file creation failures.
    pub fn write_config(&self) -> std::io::Result<()> {
        let Some(path) = &self.config_path else {
            return Ok(());
        };
        if let Some(parent) = Path::new(path).parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, self.config_contents.as_deref().unwrap_or(""))
    }
}

/// `True` for the A5 hardware class that uses the 850 bootstrap (`HardwareType.is_a5`).
#[must_use]
pub fn is_a5(hardware_type: &str) -> bool {
    hardware_type == "Ascend950"
}

/// Resolve the payload kind from the store configuration.
///
/// # Errors
/// Returns [`KvLauncherError`] when the backend is not launchable as a
/// standalone payload.
pub fn kind_for(
    kv: &KVCacheStoreConfig,
    hardware_type: &str,
) -> Result<KvShimKind, KvLauncherError> {
    if !kv.enable {
        return Err(KvLauncherError(
            "kv_cache_store_config.enable is false".to_string(),
        ));
    }
    match kv.backend.as_str() {
        "memcache" => Ok(KvShimKind::MemcacheLs),
        "mooncake" => {
            if kv.protocol != "ascend" {
                Ok(KvShimKind::MooncakeTcp)
            } else if is_a5(hardware_type) {
                Ok(KvShimKind::MooncakeAscend850)
            } else {
                Ok(KvShimKind::MooncakeAscend800i)
            }
        }
        other => Err(KvLauncherError(format!(
            "backend {other:?} has no KV payload launcher"
        ))),
    }
}

/// Resolve the payload interpreter, failing closed when it is missing.
///
/// # Errors
/// Returns [`KvLauncherError`] when the configured interpreter does not exist
/// (or is not on `PATH` for a relative name).
pub fn resolve_python(env: &BTreeMap<String, String>) -> Result<String, KvLauncherError> {
    let configured = env
        .get(PYTHON_ENV)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_PYTHON);
    let exists = if configured.contains('/') || configured.contains('\\') {
        Path::new(configured).is_file()
    } else {
        env.get("PATH").is_some_and(|path| {
            path.split(':')
                .filter(|entry| !entry.is_empty())
                .any(|entry| Path::new(entry).join(configured).is_file())
        })
    };
    if !exists {
        return Err(KvLauncherError(format!(
            "KV payload interpreter not found: {configured} (set {PYTHON_ENV})"
        )));
    }
    Ok(configured.to_string())
}

/// Build one payload launch spec.
///
/// `env` is the parent environment snapshot; the returned [`KvShimSpec::env`]
/// is that snapshot plus the payload overrides (never a filtered copy).
///
/// # Errors
/// Returns [`KvLauncherError`] for a disabled/unsupported configuration, a
/// missing interpreter or an unsatisfiable standalone precondition.
pub fn build_spec(
    kind: KvShimKind,
    kv: &KVCacheStoreConfig,
    hardware_type: &str,
    env: &BTreeMap<String, String>,
) -> Result<KvShimSpec, KvLauncherError> {
    let python = resolve_python(env)?;
    match kind {
        KvShimKind::MemcacheLs => build_memcache_spec(python, kv, env),
        KvShimKind::MooncakeAscend850
        | KvShimKind::MooncakeAscend800i
        | KvShimKind::MooncakeTcp => build_mooncake_spec(kind, python, kv, hardware_type, env),
    }
}

fn child_base_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut child = env.clone();
    // Launcher-only knob: the payload must inherit the reference environment,
    // not the selector that chose its interpreter.
    child.remove(PYTHON_ENV);
    child
}

fn build_memcache_spec(
    python: String,
    kv: &KVCacheStoreConfig,
    env: &BTreeMap<String, String>,
) -> Result<KvShimSpec, KvLauncherError> {
    if kv.backend != "memcache" {
        return Err(KvLauncherError(format!(
            "backend {:?} is not memcache",
            kv.backend
        )));
    }
    if kv.local_service_mode != "standalone" {
        return Err(KvLauncherError(format!(
            "memcache LocalService requires local_service_mode=standalone (got {:?})",
            kv.local_service_mode
        )));
    }
    if kv.local_config_path.is_empty() {
        return Err(KvLauncherError(
            "memcache LocalService requires local_config_path".to_string(),
        ));
    }
    let conf_dir = Path::new(&kv.local_config_path)
        .parent()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let standalone_path = join_posix(&conf_dir, "mmc-local-standalone.conf");
    if !Path::new(&standalone_path).is_file() {
        return Err(KvLauncherError(format!(
            "Standalone conf not found: {standalone_path}"
        )));
    }
    let mut child_env = child_base_env(env);
    child_env.insert("MMC_LOCAL_CONFIG_PATH".to_string(), standalone_path);
    Ok(KvShimSpec {
        kind: KvShimKind::MemcacheLs,
        argv: vec![python, "-c".to_string(), MEMCACHE_LS_LITERAL.to_string()],
        env: child_env,
        argv0: Some("LocalService".to_string()),
        config_path: None,
        config_contents: None,
        startup_grace_sec: STARTUP_GRACE_SEC,
    })
}

fn build_mooncake_spec(
    kind: KvShimKind,
    python: String,
    kv: &KVCacheStoreConfig,
    hardware_type: &str,
    env: &BTreeMap<String, String>,
) -> Result<KvShimSpec, KvLauncherError> {
    if kv.backend != "mooncake" {
        return Err(KvLauncherError(format!(
            "backend {:?} is not mooncake",
            kv.backend
        )));
    }
    if kv.store_mode != "standalone" {
        return Err(KvLauncherError(format!(
            "mooncake store requires store_mode=standalone (got {:?})",
            kv.store_mode
        )));
    }
    let config_path = store_config_path(env);
    let config_contents = store_config_contents(kv, env);
    let mut child_env = child_base_env(env);
    match kind {
        KvShimKind::MooncakeAscend850 => {
            if !is_a5(hardware_type) {
                return Err(KvLauncherError(format!(
                    "mooncake-ascend-850 requires hardware Ascend950 (got {hardware_type:?})"
                )));
            }
            apply_850_store_env(&mut child_env);
        }
        KvShimKind::MooncakeAscend800i => {
            if kv.protocol != "ascend" {
                return Err(KvLauncherError(format!(
                    "mooncake-ascend-800i requires protocol=ascend (got {:?})",
                    kv.protocol
                )));
            }
            apply_800i_store_env(&mut child_env);
        }
        KvShimKind::MooncakeTcp => {
            if kv.protocol == "ascend" {
                return Err(KvLauncherError(
                    "mooncake-tcp requires protocol != ascend".to_string(),
                ));
            }
        }
        KvShimKind::MemcacheLs => unreachable!("memcache is handled by build_memcache_spec"),
    }
    let mut argv = vec![
        python,
        "-c".to_string(),
        kind.literal().to_string(),
        "--config".to_string(),
        config_path.clone(),
        "--port".to_string(),
        kv.store_http_port.to_string(),
    ];
    if kind == KvShimKind::MooncakeAscend850 {
        // The bootstrap literal keeps `runpy`'s argv untouched; `-c` already
        // yields `sys.argv = ["-c", "--config", ...]`, matching `-m`.
        argv[2] = MOONCAKE_BOOTSTRAP_LITERAL.to_string();
    }
    Ok(KvShimSpec {
        kind,
        argv,
        env: child_env,
        argv0: None,
        config_path: Some(config_path),
        config_contents: Some(config_contents),
        startup_grace_sec: STARTUP_GRACE_SEC,
    })
}

/// Store config directory (`MooncakeStoreService._conf_dir`).
#[must_use]
pub fn store_config_dir(env: &BTreeMap<String, String>) -> String {
    if let Some(path) = env
        .get("MOONCAKE_CONFIG_PATH")
        .filter(|path| !path.is_empty())
    {
        if let Some(parent) = Path::new(path).parent() {
            return parent.to_string_lossy().into_owned();
        }
    }
    if let Some(path) = env.get("CONFIG_PATH").filter(|path| !path.is_empty()) {
        return path.clone();
    }
    DEFAULT_CONF_DIR.to_string()
}

/// Store config file path (`MooncakeStoreService._store_config_path`).
#[must_use]
pub fn store_config_path(env: &BTreeMap<String, String>) -> String {
    join_posix(&store_config_dir(env), STORE_CONFIG_FILENAME)
}

/// POSIX path join: these config paths live in the Linux image, so the
/// separator must not follow the host convention (the golden is frozen on
/// linux-gate and replayed on Windows too).
fn join_posix(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        return name.to_string();
    }
    format!("{}/{name}", directory.trim_end_matches('/'))
}

/// Store config text (`_build_store_config` + `json.dump(indent=2)`).
#[must_use]
pub fn store_config_contents(kv: &KVCacheStoreConfig, env: &BTreeMap<String, String>) -> String {
    let local_hostname = env.get("POD_IP").cloned().unwrap_or_default();
    let entries = vec![
        (
            "local_hostname".to_string(),
            OrderedJson::String(local_hostname),
        ),
        (
            "metadata_server".to_string(),
            OrderedJson::String(kv.metadata_server.clone()),
        ),
        (
            "protocol".to_string(),
            OrderedJson::String(kv.protocol.clone()),
        ),
        (
            "device_name".to_string(),
            OrderedJson::String(kv.device_name.clone()),
        ),
        (
            "global_segment_size".to_string(),
            OrderedJson::String(kv.global_segment_size.clone()),
        ),
        (
            "local_buffer_size".to_string(),
            OrderedJson::Number(0.into()),
        ),
        (
            "master_server_address".to_string(),
            OrderedJson::String(format_address(&kv.service, kv.port)),
        ),
    ];
    OrderedJson::Object(entries).dumps_indent(2)
}

/// RFC 3986 `host:port` (`net.format_address`): IPv6 literals are bracketed.
#[must_use]
pub fn format_address(host: &str, port: i64) -> String {
    let formatted_host = if host.is_empty() || host.starts_with('[') {
        host.to_string()
    } else if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    format!("{formatted_host}:{port}")
}

/// Shift an `"A-B"` port range by `offset` (`_offset_port_range`).
#[must_use]
pub fn offset_port_range(port_range: &str, offset: i64) -> String {
    let (start, end) = port_range.split_once('-').unwrap_or((port_range, ""));
    match (start.parse::<i64>(), end.parse::<i64>()) {
        (Ok(start), Ok(end)) => format!("{}-{}", start + offset, end + offset),
        _ => format!("{}-{}", 60000 + offset, 60050 + offset),
    }
}

fn apply_850_store_env(env: &mut BTreeMap<String, String>) {
    if !env.contains_key("ASCEND_SLOG_PRINT_TO_STDOUT") {
        env.insert("ASCEND_SLOG_PRINT_TO_STDOUT".to_string(), "1".to_string());
    }
    let store_range = offset_port_range("60000-60050", 2000);
    env.entry("HCCL_HOST_SOCKET_PORT_RANGE".to_string())
        .or_insert_with(|| store_range.clone());
    env.entry("HCCL_SOCKET_PORT_RANGE".to_string())
        .or_insert(store_range);
    merge_hixl_listen_port(env);
}

fn apply_800i_store_env(env: &mut BTreeMap<String, String>) {
    env.entry("HCCL_NPU_SOCKET_PORT_RANGE".to_string())
        .or_insert_with(|| "16700-16800".to_string());
    merge_hixl_listen_port(env);
}

/// Merge (never replace) `comm_resource_config.listen_port` into the AGRC.
fn merge_hixl_listen_port(env: &mut BTreeMap<String, String>) {
    let listen_port = env
        .get("HIXL_LISTEN_PORT")
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_HIXL_LISTEN_PORT.to_string());
    let mut agrc = env
        .get("ASCEND_GLOBAL_RESOURCE_CONFIG")
        .and_then(|value| serde_json::from_str::<OrderedJson>(value).ok())
        .filter(|value| value.as_object().is_some())
        .unwrap_or_else(OrderedJson::empty_object);
    agrc.insert(
        HIXL_LISTEN_CONFIG_KEY.to_string(),
        OrderedJson::String(listen_port),
    );
    env.insert("ASCEND_GLOBAL_RESOURCE_CONFIG".to_string(), agrc.dumps());
}
