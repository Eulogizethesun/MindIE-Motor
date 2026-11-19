// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Minimal Kubernetes discovery and watch transport adapter (p9 fix-up).
//!
//! This module owns the surface that `motor/controller/fault_tolerance/k8s/k8s_client.py`
//! used to import lazily from the Controller (see
//! `capabilities/deps-allowlist.toml`'s `[[python_import_resolution]]` entry):
//!
//! * Pod discovery by namespace/label/name-prefix and Pod-IP → node hostname;
//! * request builders and an envelope parser for the Node / ConfigMap watch
//!   API (`watch=true`, resourceVersion, `allowWatchBookmarks`);
//! * line-oriented [`WatchFeed`] implementations that turn a newline-delimited
//!   watch response into typed [`WatchRecord`]s. Establishing the HTTP stream
//!   is left to the caller (in-cluster config/TLS material); the adapter is
//!   therefore replayable and gate-testable without a cluster.
//!
//! The controller consumes these types through the `k8s` feature; the crate
//! itself stays dependency-pure (no kube-rs).

use std::collections::BTreeMap;
use std::io::BufRead;

use motor_rt::http::HttpTransport;
use serde_json::Value;

use crate::{ApiError, ApiTransport};

/// Watch event type (`ADDED` / `MODIFIED` / `DELETED` / `BOOKMARK` / `ERROR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchChange {
    Added,
    Modified,
    Deleted,
    Bookmark,
    Error,
}

impl WatchChange {
    /// Parse the wire spelling.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ADDED" => Some(Self::Added),
            "MODIFIED" => Some(Self::Modified),
            "DELETED" => Some(Self::Deleted),
            "BOOKMARK" => Some(Self::Bookmark),
            "ERROR" => Some(Self::Error),
            _ => None,
        }
    }

    /// Live object events (`ADDED` / `MODIFIED`).
    #[must_use]
    pub const fn is_live(self) -> bool {
        matches!(self, Self::Added | Self::Modified)
    }
}

/// One decoded watch record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchRecord {
    Node {
        change: WatchChange,
        name: String,
        resource_version: Option<String>,
        /// `status.conditions[type=Ready].status == "True"`.
        ready: bool,
    },
    ConfigMap {
        change: WatchChange,
        name: String,
        resource_version: Option<String>,
        data: BTreeMap<String, String>,
    },
    Bookmark {
        resource_version: Option<String>,
    },
    /// `ERROR` envelope; `410 Gone` invalidates the resourceVersion.
    WatchError {
        code: Option<i64>,
        message: String,
    },
}

impl WatchRecord {
    /// Resource version carried by this record, when any.
    #[must_use]
    pub fn resource_version(&self) -> Option<&str> {
        match self {
            Self::Node {
                resource_version, ..
            }
            | Self::ConfigMap {
                resource_version, ..
            }
            | Self::Bookmark { resource_version } => resource_version.as_deref(),
            Self::WatchError { .. } => None,
        }
    }

    /// HTTP-like status used by the reconnect backoff (`410` for expired).
    #[must_use]
    pub fn http_status(&self) -> Option<u16> {
        match self {
            Self::WatchError { code, .. } => code.map(|code| u16::try_from(code).unwrap_or(0)),
            _ => None,
        }
    }
}

/// Watch / LIST request for the Kubernetes API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchRequest {
    pub path: String,
    pub params: Vec<(String, String)>,
}

impl WatchRequest {
    /// `path?query` suffix (no host), for tests and logs.
    #[must_use]
    pub fn url_suffix(&self) -> String {
        if self.params.is_empty() {
            return self.path.clone();
        }
        let query: Vec<String> = self
            .params
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        format!("{}?{}", self.path, query.join("&"))
    }
}

/// LIST all Nodes (initial resourceVersion).
#[must_use]
pub fn node_list_request() -> WatchRequest {
    WatchRequest {
        path: "/api/v1/nodes".to_string(),
        params: Vec::new(),
    }
}

/// Watch Nodes from `resource_version` (or from the list snapshot).
#[must_use]
pub fn node_watch_request(resource_version: Option<&str>) -> WatchRequest {
    let mut params = vec![
        ("watch".to_string(), "true".to_string()),
        ("allowWatchBookmarks".to_string(), "true".to_string()),
    ];
    if let Some(version) = resource_version {
        params.push(("resourceVersion".to_string(), version.to_string()));
    }
    WatchRequest {
        path: "/api/v1/nodes".to_string(),
        params,
    }
}

/// LIST one ConfigMap by name in a namespace.
#[must_use]
pub fn configmap_list_request(namespace: &str, name: &str) -> WatchRequest {
    WatchRequest {
        path: format!("/api/v1/namespaces/{namespace}/configmaps"),
        params: vec![("fieldSelector".to_string(), format!("metadata.name={name}"))],
    }
}

/// Watch one ConfigMap from `resource_version`.
#[must_use]
pub fn configmap_watch_request(
    namespace: &str,
    name: &str,
    resource_version: Option<&str>,
) -> WatchRequest {
    let mut params = vec![
        ("watch".to_string(), "true".to_string()),
        ("allowWatchBookmarks".to_string(), "true".to_string()),
        ("fieldSelector".to_string(), format!("metadata.name={name}")),
    ];
    if let Some(version) = resource_version {
        params.push(("resourceVersion".to_string(), version.to_string()));
    }
    WatchRequest {
        path: format!("/api/v1/namespaces/{namespace}/configmaps"),
        params,
    }
}

/// A minimal Pod record used by coordinator pod discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodRecord {
    pub name: String,
    pub namespace: String,
    pub pod_ip: Option<String>,
    pub phase: String,
    pub node_name: Option<String>,
}

/// Pod discovery port (the Controller's lazy `K8sClient` import becomes this).
pub trait PodDiscovery {
    /// Running Pod IPs matching a label or name prefix; empty namespace is a
    /// configuration error and yields no results (Python logs and returns `[]`).
    fn list_pod_ips(
        &self,
        namespace: &str,
        label_selector: Option<&str>,
        name_prefix: Option<&str>,
    ) -> Result<Vec<String>, ApiError>;

    /// Node hostname (`spec.nodeName`) for a Pod IP.
    fn node_hostname_by_pod_ip(&self, pod_ip: &str) -> Result<Option<String>, ApiError>;

    /// Whether discovery is configured (Python `is_available`).
    fn is_available(&self) -> bool;
}

/// HTTP implementation of [`PodDiscovery`] over [`ApiTransport`].
pub struct HttpPodDiscovery<T: HttpTransport> {
    transport: ApiTransport<T>,
}

impl<T: HttpTransport> HttpPodDiscovery<T> {
    /// Wrap a transport pointed at the Kubernetes API.
    #[must_use]
    pub fn new(transport: ApiTransport<T>) -> Self {
        Self { transport }
    }
}

impl<T: HttpTransport> PodDiscovery for HttpPodDiscovery<T> {
    fn list_pod_ips(
        &self,
        namespace: &str,
        label_selector: Option<&str>,
        name_prefix: Option<&str>,
    ) -> Result<Vec<String>, ApiError> {
        if namespace.is_empty() {
            return Ok(Vec::new());
        }
        let mut params = Vec::new();
        if let Some(selector) = label_selector {
            params.push(("labelSelector".to_string(), selector.to_string()));
        }
        let body = self
            .transport
            .get_json(&format!("/api/v1/namespaces/{namespace}/pods"), &params)?;
        let pods = parse_pod_list(&body)?;
        Ok(pods
            .into_iter()
            .filter(|pod| {
                name_prefix.is_none_or(|prefix| pod.name.starts_with(prefix))
                    && (pod.phase.is_empty() || pod.phase == "Running")
            })
            .filter_map(|pod| pod.pod_ip)
            .collect())
    }

    fn node_hostname_by_pod_ip(&self, pod_ip: &str) -> Result<Option<String>, ApiError> {
        let params = vec![(
            "fieldSelector".to_string(),
            format!("status.podIP={pod_ip}"),
        )];
        let body = self.transport.get_json("/api/v1/pods", &params)?;
        let pods = parse_pod_list(&body)?;
        Ok(pods.into_iter().find_map(|pod| pod.node_name))
    }

    fn is_available(&self) -> bool {
        true
    }
}

/// Parse a Kubernetes Pod LIST body.
///
/// # Errors
/// Returns [`ApiError::Payload`] when `items` is missing or malformed.
pub fn parse_pod_list(body: &Value) -> Result<Vec<PodRecord>, ApiError> {
    let items = body
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::Payload("pod list has no items array".to_string()))?;
    let mut pods = Vec::with_capacity(items.len());
    for item in items {
        let metadata = item.get("metadata");
        let name = metadata
            .and_then(|value| value.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let namespace = metadata
            .and_then(|value| value.get("namespace"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let pod_ip = item
            .get("status")
            .and_then(|value| value.get("podIP"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let phase = item
            .get("status")
            .and_then(|value| value.get("phase"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let node_name = item
            .get("spec")
            .and_then(|value| value.get("nodeName"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        pods.push(PodRecord {
            name,
            namespace,
            pod_ip,
            phase,
            node_name,
        });
    }
    Ok(pods)
}

/// Parse one Node watch line.
///
/// # Errors
/// Returns [`ApiError::Payload`] for malformed envelopes.
pub fn parse_node_record(line: &str) -> Result<WatchRecord, ApiError> {
    let value: Value = serde_json::from_str(line)
        .map_err(|error| ApiError::Payload(format!("invalid watch envelope: {error}")))?;
    let change = parse_change(&value)?;
    if change == WatchChange::Error {
        return Ok(watch_error(&value));
    }
    if change == WatchChange::Bookmark {
        return Ok(WatchRecord::Bookmark {
            resource_version: object_resource_version(&value["object"]),
        });
    }
    let object = &value["object"];
    let name = object
        .get("metadata")
        .and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::Payload("node event has no metadata.name".to_string()))?
        .to_string();
    Ok(WatchRecord::Node {
        change,
        name,
        resource_version: object_resource_version(object),
        ready: node_ready(object),
    })
}

/// Parse one ConfigMap watch line.
///
/// # Errors
/// Returns [`ApiError::Payload`] for malformed envelopes.
pub fn parse_configmap_record(line: &str) -> Result<WatchRecord, ApiError> {
    let value: Value = serde_json::from_str(line)
        .map_err(|error| ApiError::Payload(format!("invalid watch envelope: {error}")))?;
    let change = parse_change(&value)?;
    if change == WatchChange::Error {
        return Ok(watch_error(&value));
    }
    if change == WatchChange::Bookmark {
        return Ok(WatchRecord::Bookmark {
            resource_version: object_resource_version(&value["object"]),
        });
    }
    let object = &value["object"];
    let name = object
        .get("metadata")
        .and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::Payload("configmap event has no metadata.name".to_string()))?
        .to_string();
    let mut data = BTreeMap::new();
    if let Some(entries) = object.get("data").and_then(Value::as_object) {
        for (key, value) in entries {
            let text = value
                .as_str()
                .ok_or_else(|| ApiError::Payload(format!("configmap key {key} is not a string")))?;
            data.insert(key.clone(), text.to_string());
        }
    }
    Ok(WatchRecord::ConfigMap {
        change,
        name,
        resource_version: object_resource_version(object),
        data,
    })
}

fn parse_change(value: &Value) -> Result<WatchChange, ApiError> {
    let raw = value
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::Payload("watch envelope has no type".to_string()))?;
    WatchChange::parse(raw)
        .ok_or_else(|| ApiError::Payload(format!("unknown watch event type {raw}")))
}

fn watch_error(value: &Value) -> WatchRecord {
    let object = &value["object"];
    WatchRecord::WatchError {
        code: object.get("code").and_then(Value::as_i64),
        message: object
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    }
}

fn object_resource_version(object: &Value) -> Option<String> {
    object
        .get("metadata")
        .and_then(|value| value.get("resourceVersion"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

fn node_ready(node: &Value) -> bool {
    node.get("status")
        .and_then(|value| value.get("conditions"))
        .and_then(Value::as_array)
        .is_some_and(|conditions| {
            conditions.iter().any(|condition| {
                condition.get("type").and_then(Value::as_str) == Some("Ready")
                    && condition.get("status").and_then(Value::as_str) == Some("True")
            })
        })
}

/// Line-oriented watch feed (newline-delimited JSON).
pub trait WatchFeed {
    /// Next decoded record; `None` ends the stream.
    fn next_record(&mut self) -> Option<Result<WatchRecord, ApiError>>;
}

/// Node watch feed over any `BufRead` (a TLS/TCP response body in production).
pub struct NodeWatchFeed<R: BufRead> {
    reader: R,
}

impl<R: BufRead> NodeWatchFeed<R> {
    /// Wrap a newline-delimited Node watch body.
    #[must_use]
    pub fn new(reader: R) -> Self {
        Self { reader }
    }
}

impl<R: BufRead> WatchFeed for NodeWatchFeed<R> {
    fn next_record(&mut self) -> Option<Result<WatchRecord, ApiError>> {
        next_non_empty_line(&mut self.reader)
            .map(|line| line.and_then(|line| parse_node_record(&line)))
    }
}

/// ConfigMap watch feed over any `BufRead`.
pub struct ConfigMapWatchFeed<R: BufRead> {
    reader: R,
}

impl<R: BufRead> ConfigMapWatchFeed<R> {
    /// Wrap a newline-delimited ConfigMap watch body.
    #[must_use]
    pub fn new(reader: R) -> Self {
        Self { reader }
    }
}

impl<R: BufRead> WatchFeed for ConfigMapWatchFeed<R> {
    fn next_record(&mut self) -> Option<Result<WatchRecord, ApiError>> {
        next_non_empty_line(&mut self.reader)
            .map(|line| line.and_then(|line| parse_configmap_record(&line)))
    }
}

fn next_non_empty_line<R: BufRead>(reader: &mut R) -> Option<Result<String, ApiError>> {
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    return Some(Ok(trimmed.to_string()));
                }
            }
            Err(error) => {
                return Some(Err(ApiError::Payload(format!(
                    "watch stream read failed: {error}"
                ))));
            }
        }
    }
}
