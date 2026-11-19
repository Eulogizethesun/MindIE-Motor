// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-rt` — the shared runtime layer (PLAN.md p4).
//!
//! Batch A owns:
//!
//! * [`app`] — `Application` module lifecycle, daemon loop and signal flags;
//! * [`config_watch`] — debounced config hot-reload;
//! * [`log_collector`] — the ZMQ log transport (PULL collector + PUSH handler);
//! * [`net`] — IPv4/IPv6 helpers;
//! * [`tracing`] — protocol selection, `TraceObj` timing, W3C propagation;
//! * [`standby`] — the master/standby state machine behind a lease port.
//!
//! Batch B adds:
//!
//! * [`etcd`] — CPython-repr checksum, `PersistentState`, lease locks and
//!   prefix persistence over an `EtcdTransport` (JSON-gateway implementation
//!   in [`etcd::HttpEtcdTransport`]);
//! * [`http`] — HTTP/1.1 client, error-body extraction and the TLS transport;
//! * [`tls`] — strict X.509 / RSA / CRL validation (`cert_util.py`);
//! * [`key_encryption`] — PBKDF2-SHA256 API-key hashing;
//! * [`port_allocator`] — startup port probing and the three component entry;
//! * [`alarm`] — `Record` payloads and the `AlarmSink` implementation side.
//!
//! # Dependencies (PLAN.md A2/A3)
//!
//! `motor-types`, `motor-protocol`, `motor-config`, `motor-log` and
//! `motor-sys` are the exact allowed edges.

#![forbid(unsafe_code)]

pub mod alarm;
pub mod app;
pub mod config_watch;
#[cfg(feature = "etcd")]
pub mod etcd;
pub mod http;
pub mod key_encryption;
pub mod log_collector;
pub mod net;
pub mod port_allocator;
pub mod standby;
pub mod tls;
pub mod tracing;

pub use alarm::{
    build_precision_issue_alarm, build_precision_issue_clear_alarm, build_precision_moi,
    deserialize_incoming_record, get_utc_time_in_millisec, server_exception_event, Alarm, Category,
    ClearCategory, Cleared, Event, EventType, InstanceExceptionAlarm, InstanceExceptionReason,
    PrecisionIssueParams, Record, RecordAlarmSink, RecordKind, RecordReporter,
    ServerExceptionReason, ServiceAffectedType, Severity,
};
pub use app::{
    AppCore, Application, LineSource, Module, ReadOutcome, StartWatch, StdinLines,
    DEFAULT_CHECK_INTERVAL,
};
pub use config_watch::{
    limit_error_messages, start_config_watcher, ConfigWatcher, DebounceState, ReloadFn, UpdatedFn,
    WatchStart, DEFAULT_DEBOUNCE, INOTIFY_MAX_USER_INSTANCES_PATH, INOTIFY_MAX_USER_WATCHES_PATH,
};
#[cfg(feature = "etcd")]
pub use etcd::{
    calculate_checksum, key_with_namespace_and_job_name, prefix_range_end, EtcdClient,
    EtcdTransport, HttpEtcdTransport, Json, JsonError, PersistentState,
};
pub use http::{
    extract_error_message, ConnectionMode, HttpError, HttpRequest, HttpResponse, HttpStatusError,
    HttpTransport, SafeHttpsClient, StreamTransport, DEFAULT_TIMEOUT, USER_AGENT,
};
pub use key_encryption::{
    encrypt_api_key, encrypt_key, generate_salt, get_salt, verify_api_key,
    verify_key_against_valid_keys, KeyEncryptionError,
};
pub use log_collector::{
    default_ipc_address, CollectorError, FileLineSink, LineSink, LogCollector, LogPusher,
    MemoryLineSink, COLLECTOR_ADDRESS_ENV, HWM_WARN_INTERVAL, POLL_TIMEOUT_MS, RECONNECT_INTERVAL,
    SHUTDOWN_SENTINEL, SOCKET_HWM,
};
pub use net::{
    detect_family, format_address, format_host, is_ipv6_literal, is_unspecified_host,
    normalize_ip_address, split_address, AddressFamily, NetError,
};
pub use port_allocator::{
    apply_controller_ports, apply_coordinator_ports, apply_node_manager_ports, render_matrix,
    render_row, PortAllocator, PortConflictError, PortRow, MATRIX_PREFIX,
};
pub use standby::{
    LeaseClient, StandbyCallbacks, StandbyHandle, StandbyManager, StandbyRole, StandbySettings,
    CONTROLLER_REPORT_EVENT_KEY, COORDINATOR_REPORT_EVENT_KEY, RENEW_RETRY_DELAY,
};
pub use tls::{
    build_tls_material, check_ssl_file_sizes, check_ssl_paths, validate_ca_cert_at,
    validate_ca_crl_at, validate_cert_and_key_at, validate_revoke_list_at,
    validate_server_certs_at, CertError, TlsMaterial, MIN_RSA_LENGTH,
};
pub use tracing::{
    contains_trace_headers, extract_trace_context, format_traceparent, inject_trace_context,
    parse_traceparent, python_float_repr, resolve_mode, ParentBasedSampler, ParentKind, SpanSink,
    TraceContext, TraceIdRatioBased, TraceObj, TracerConfig, TracerManager, TracerProtocol,
    TracingMode, INSTRUMENTING_MODULE_NAME, PROTOCOL_ENV, PROTOCOL_GRPC, PROTOCOL_HTTP,
    TRACE_HEADERS,
};
