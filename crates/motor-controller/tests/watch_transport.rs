// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p9 fix-up acceptance: minimal Kubernetes watch transport adapter.
//!
//! Covers the request shapes, the Node / ConfigMap record parsers, the
//! line-oriented feeds and the pod-discovery HTTP surface that replaced the
//! Controller's lazy `k8s_client` import.

use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_api_client::k8s::{
    configmap_list_request, configmap_watch_request, node_list_request, node_watch_request,
    parse_configmap_record, parse_node_record, parse_pod_list, ConfigMapWatchFeed,
    HttpPodDiscovery, NodeWatchFeed, PodDiscovery, WatchChange, WatchFeed, WatchRecord,
};
use motor_api_client::{ApiError, ApiTransport};
use motor_rt::http::{
    ConnectionMode, HttpError, HttpRequest, HttpResponse, HttpTransport, SafeHttpsClient,
};
use serde_json::json;

struct FakeTransport {
    requests: Arc<Mutex<Vec<HttpRequest>>>,
    body: Vec<u8>,
}

impl FakeTransport {
    fn new(body: serde_json::Value) -> Self {
        Self {
            requests: Arc::new(Mutex::new(Vec::new())),
            body: serde_json::to_vec(&body).expect("json body"),
        }
    }
}

impl HttpTransport for FakeTransport {
    fn execute(
        &self,
        request: &HttpRequest,
        _timeout: Duration,
    ) -> Result<HttpResponse, HttpError> {
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.clone());
        Ok(HttpResponse {
            status: 200,
            headers: vec![("Content-Type".to_string(), "application/json".to_string())],
            body: self.body.clone(),
        })
    }
}

fn discovery(body: serde_json::Value) -> (HttpPodDiscovery<FakeTransport>, Arc<FakeRequests>) {
    let transport = FakeTransport::new(body);
    let requests = Arc::new(FakeRequests {
        inner: Arc::clone(&transport.requests),
    });
    let client = SafeHttpsClient::with_transport(
        "kubernetes.default.svc:443",
        "https",
        None,
        ConnectionMode::Short,
        Duration::from_secs(5),
        Vec::new(),
        transport,
    )
    .expect("client");
    (HttpPodDiscovery::new(ApiTransport::new(client)), requests)
}

struct FakeRequests {
    inner: Arc<Mutex<Vec<HttpRequest>>>,
}

impl FakeRequests {
    fn targets(&self) -> Vec<String> {
        self.inner
            .lock()
            .expect("requests lock")
            .iter()
            .map(|request| request.target.clone())
            .collect()
    }
}

#[test]
fn watch_requests_carry_the_kubernetes_parameters() {
    assert_eq!(node_list_request().url_suffix(), "/api/v1/nodes");
    assert_eq!(
        node_watch_request(Some("42")).url_suffix(),
        "/api/v1/nodes?watch=true&allowWatchBookmarks=true&resourceVersion=42"
    );
    assert_eq!(
        configmap_list_request("kube-system", "mindx-dl-deviceinfo-node-1").url_suffix(),
        "/api/v1/namespaces/kube-system/configmaps?fieldSelector=metadata.name=mindx-dl-deviceinfo-node-1"
    );
    let watch = configmap_watch_request("kube-system", "cm", None).url_suffix();
    assert!(watch.contains("watch=true"));
    assert!(watch.contains("allowWatchBookmarks=true"));
    assert!(watch.contains("fieldSelector=metadata.name=cm"));
    assert!(!watch.contains("resourceVersion"));
}

#[test]
fn node_records_decode_readiness_and_resource_version() {
    let added = parse_node_record(
        &json!({
            "type": "ADDED",
            "object": {
                "metadata": {"name": "node-1", "resourceVersion": "10"},
                "status": {"conditions": [{"type": "Ready", "status": "True"}]}
            }
        })
        .to_string(),
    )
    .expect("node added");
    assert_eq!(
        added,
        WatchRecord::Node {
            change: WatchChange::Added,
            name: "node-1".to_string(),
            resource_version: Some("10".to_string()),
            ready: true,
        }
    );

    let not_ready = parse_node_record(
        &json!({
            "type": "MODIFIED",
            "object": {
                "metadata": {"name": "node-1", "resourceVersion": "11"},
                "status": {"conditions": [{"type": "Ready", "status": "False"}]}
            }
        })
        .to_string(),
    )
    .expect("node modified");
    assert_eq!(not_ready.resource_version(), Some("11"));
    assert!(matches!(not_ready, WatchRecord::Node { ready: false, .. }));

    let deleted = parse_node_record(
        &json!({
            "type": "DELETED",
            "object": {"metadata": {"name": "node-1", "resourceVersion": "12"}}
        })
        .to_string(),
    )
    .expect("node deleted");
    assert!(matches!(
        deleted,
        WatchRecord::Node {
            change: WatchChange::Deleted,
            ready: false,
            ..
        }
    ));
}

#[test]
fn configmap_records_decode_data_and_bookmarks() {
    let record = parse_configmap_record(
        &json!({
            "type": "ADDED",
            "object": {
                "metadata": {"name": "cm-1", "resourceVersion": "7"},
                "data": {"DeviceInfoCfg": "[]", "SwitchInfoCfg": "{}"}
            }
        })
        .to_string(),
    )
    .expect("configmap added");
    let WatchRecord::ConfigMap {
        change, name, data, ..
    } = record
    else {
        panic!("expected ConfigMap record");
    };
    assert_eq!(change, WatchChange::Added);
    assert_eq!(name, "cm-1");
    assert_eq!(data["DeviceInfoCfg"], "[]");

    let bookmark = parse_configmap_record(
        &json!({
            "type": "BOOKMARK",
            "object": {"metadata": {"resourceVersion": "8"}}
        })
        .to_string(),
    )
    .expect("bookmark");
    assert_eq!(bookmark.resource_version(), Some("8"));

    let expired = parse_node_record(
        &json!({
            "type": "ERROR",
            "object": {"code": 410, "message": "too old resource version"}
        })
        .to_string(),
    )
    .expect("watch error");
    assert_eq!(
        expired,
        WatchRecord::WatchError {
            code: Some(410),
            message: "too old resource version".to_string(),
        }
    );
    assert_eq!(expired.http_status(), Some(410));
}

#[test]
fn malformed_records_are_rejected() {
    assert!(matches!(
        parse_node_record("not json"),
        Err(ApiError::Payload(_))
    ));
    assert!(matches!(
        parse_node_record(&json!({"object": {}}).to_string()),
        Err(ApiError::Payload(_))
    ));
    assert!(matches!(
        parse_node_record(&json!({"type": "WHAT", "object": {}}).to_string()),
        Err(ApiError::Payload(_))
    ));
    assert!(matches!(
        parse_configmap_record(
            &json!({
                "type": "ADDED",
                "object": {"metadata": {"name": "cm"}, "data": {"k": 1}}
            })
            .to_string()
        ),
        Err(ApiError::Payload(_))
    ));
}

#[test]
fn feeds_skip_blank_lines_and_decode_each_record() {
    let body = format!(
        "{}\n\n{}\n",
        json!({
            "type": "ADDED",
            "object": {
                "metadata": {"name": "node-1", "resourceVersion": "1"},
                "status": {"conditions": [{"type": "Ready", "status": "True"}]}
            }
        }),
        json!({"type": "BOOKMARK", "object": {"metadata": {"resourceVersion": "2"}}})
    );
    let mut feed = NodeWatchFeed::new(Cursor::new(body));
    let first = feed.next_record().expect("first").expect("decoded");
    assert_eq!(first.resource_version(), Some("1"));
    let second = feed.next_record().expect("second").expect("decoded");
    assert_eq!(second.resource_version(), Some("2"));
    assert!(feed.next_record().is_none());

    let mut configmap = ConfigMapWatchFeed::new(Cursor::new(
        json!({
            "type": "DELETED",
            "object": {"metadata": {"name": "cm", "resourceVersion": "3"}}
        })
        .to_string(),
    ));
    let record = configmap.next_record().expect("record").expect("decoded");
    assert!(matches!(
        record,
        WatchRecord::ConfigMap {
            change: WatchChange::Deleted,
            ..
        }
    ));
}

#[test]
fn pod_discovery_lists_running_ips_with_prefix_and_maps_node_hostname() {
    let body = json!({
        "items": [
            {"metadata": {"name": "motor-1", "namespace": "default"},
             "spec": {"nodeName": "node-a"},
             "status": {"phase": "Running", "podIP": "10.0.0.1"}},
            {"metadata": {"name": "motor-2", "namespace": "default"},
             "spec": {"nodeName": "node-b"},
             "status": {"phase": "Pending", "podIP": "10.0.0.2"}},
            {"metadata": {"name": "other", "namespace": "default"},
             "spec": {"nodeName": "node-c"},
             "status": {"phase": "Running", "podIP": "10.0.0.3"}}
        ]
    });
    let (discovery, requests) = discovery(body);

    let ips = discovery
        .list_pod_ips("default", Some("app=motor"), Some("motor-"))
        .expect("list pods");
    assert_eq!(ips, vec!["10.0.0.1"]);
    assert!(discovery
        .list_pod_ips("", None, None)
        .expect("empty namespace")
        .is_empty());

    let node = discovery
        .node_hostname_by_pod_ip("10.0.0.1")
        .expect("hostname");
    assert_eq!(node.as_deref(), Some("node-a"));
    assert!(discovery.is_available());

    let targets = requests.targets();
    assert!(targets[0].starts_with("/api/v1/namespaces/default/pods"));
    assert!(targets[0].contains("labelSelector=app%3Dmotor"));
    assert!(targets[1].starts_with("/api/v1/pods"));
    assert!(targets[1].contains("fieldSelector=status.podIP%3D10.0.0.1"));
}

#[test]
fn pod_list_parser_rejects_a_body_without_items() {
    assert!(matches!(
        parse_pod_list(&json!({"kind": "PodList"})),
        Err(ApiError::Payload(_))
    ));
}
