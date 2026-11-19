// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test etcd_lease_lock`: the lease-lock state machine over an in-memory
//! transport, prefix persistence, `_data_version`, and the etcd JSON-gateway
//! request shapes against a local HTTP server.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use motor_rt::etcd::{EtcdClient, EtcdTransport, HttpEtcdTransport, Json};
use motor_rt::standby::LeaseClient;

#[derive(Default)]
struct FakeTransport {
    kv: BTreeMap<Vec<u8>, Vec<u8>>,
    leases: BTreeMap<i64, i64>,
    next_lease: i64,
    held: BTreeSet<Vec<u8>>,
    puts: Vec<(String, String, Option<i64>)>,
    grants: usize,
    revokes: Vec<i64>,
    keepalive_ttl: i64,
    fail_keepalive: bool,
    fail_txn: bool,
}

impl FakeTransport {
    fn new() -> Self {
        Self {
            next_lease: 100,
            keepalive_ttl: 30,
            ..Self::default()
        }
    }
}

impl EtcdTransport for FakeTransport {
    fn put(&mut self, key: &[u8], value: &[u8], lease: Option<i64>) -> Result<(), String> {
        self.puts.push((
            String::from_utf8_lossy(key).into_owned(),
            String::from_utf8_lossy(value).into_owned(),
            lease,
        ));
        self.kv.insert(key.to_vec(), value.to_vec());
        Ok(())
    }

    fn range(
        &mut self,
        key: &[u8],
        range_end: Option<&[u8]>,
        limit: i64,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, String> {
        let mut out = Vec::new();
        match range_end {
            None => {
                if let Some(value) = self.kv.get(key) {
                    out.push((key.to_vec(), value.clone()));
                }
            }
            Some(end) => {
                for (stored_key, value) in &self.kv {
                    if stored_key.as_slice() >= key && stored_key.as_slice() < end {
                        out.push((stored_key.clone(), value.clone()));
                    }
                }
            }
        }
        if limit > 0 {
            out.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        }
        Ok(out)
    }

    fn delete_range(&mut self, key: &[u8], range_end: Option<&[u8]>) -> Result<i64, String> {
        let keys: Vec<Vec<u8>> = match range_end {
            None => self
                .kv
                .contains_key(key)
                .then(|| key.to_vec())
                .into_iter()
                .collect(),
            Some(end) => self
                .kv
                .keys()
                .filter(|stored| stored.as_slice() >= key && stored.as_slice() < end)
                .cloned()
                .collect(),
        };
        for key in &keys {
            self.kv.remove(key);
        }
        Ok(i64::try_from(keys.len()).unwrap_or(0))
    }

    fn txn_create(&mut self, key: &[u8], value: &[u8], lease: i64) -> Result<bool, String> {
        if self.fail_txn || self.held.contains(key) {
            return Ok(false);
        }
        self.held.insert(key.to_vec());
        self.kv.insert(key.to_vec(), value.to_vec());
        self.leases.insert(lease, 30);
        Ok(true)
    }

    fn lease_grant(&mut self, ttl: i64) -> Result<i64, String> {
        self.grants += 1;
        let lease = self.next_lease;
        self.next_lease += 1;
        self.leases.insert(lease, ttl);
        Ok(lease)
    }

    fn lease_keep_alive(&mut self, lease: i64) -> Result<i64, String> {
        if self.fail_keepalive {
            return Err("keepalive failed".to_string());
        }
        if self.leases.contains_key(&lease) {
            Ok(self.keepalive_ttl)
        } else {
            Err("lease not found".to_string())
        }
    }

    fn lease_revoke(&mut self, lease: i64) -> Result<(), String> {
        self.revokes.push(lease);
        self.leases.remove(&lease);
        Ok(())
    }
}

fn new_client() -> EtcdClient<FakeTransport> {
    EtcdClient::new(FakeTransport::new(), "ns", "job", 5)
}

#[test]
fn acquire_grants_a_lease_and_creates_the_lock_key() {
    let mut client = new_client();
    let owner = client.acquire_lock("/controller/leader", 30);
    assert!(owner.is_some());
    assert_eq!(client.transport().grants, 1);
    let stored = client
        .transport()
        .kv
        .get(&b"/locks/ns/job/controller/leader"[..])
        .expect("lock key stored");
    assert_eq!(stored.len(), 16);
}

#[test]
fn a_second_acquire_in_the_same_client_returns_none_without_a_new_lease() {
    let mut client = new_client();
    assert!(client.acquire_lock("/lock", 30).is_some());
    assert!(client.acquire_lock("/lock", 30).is_none());
    assert_eq!(client.transport().grants, 1);
}

#[test]
fn a_failed_compare_revokes_the_new_lease() {
    let mut client = new_client();
    client.transport_mut().fail_txn = true;
    assert!(client.acquire_lock("/lock", 30).is_none());
    assert_eq!(client.transport().revokes.len(), 1);
    assert_eq!(client.transport().revokes[0], 100);
}

#[test]
fn renew_uses_keepalive_and_drops_the_local_lease_on_failure() {
    let mut client = new_client();
    assert!(client.acquire_lock("/lock", 30).is_some());
    assert!(client.renew_lease("/lock"));
    client.transport_mut().keepalive_ttl = 0;
    assert!(!client.renew_lease("/lock"));
    // The local tracking is dropped; a second renew is a no-op failure.
    assert!(!client.renew_lease("/lock"));

    let mut renewed = new_client();
    assert!(renewed.acquire_lock("/lock", 30).is_some());
    renewed.transport_mut().fail_keepalive = true;
    assert!(!renewed.renew_lease("/lock"));
    // No revoke: the lease is left to expire naturally.
    assert!(renewed.transport().revokes.is_empty());
}

#[test]
fn release_revokes_once_and_second_release_fails() {
    let mut client = new_client();
    assert!(client.acquire_lock("/lock", 30).is_some());
    assert!(client.release_lock("/lock"));
    assert_eq!(client.transport().revokes, vec![100]);
    assert!(!client.release_lock("/lock"));
}

#[test]
fn booleans_accept_true_one_false_zero_and_fall_back_on_garbage() {
    let mut client = new_client();
    assert_eq!(client.get_bool("/flag", Some(false)), Some(false));
    assert!(client.set_bool("/flag", true, None));
    let stored = client
        .transport()
        .kv
        .get(&b"ns/job/flag"[..])
        .expect("stored");
    assert_eq!(stored, b"true");
    assert_eq!(client.get_bool("/flag", None), Some(true));

    client
        .transport_mut()
        .kv
        .insert(b"ns/job/one".to_vec(), b" 1 \n".to_vec());
    assert_eq!(client.get_bool("/one", None), Some(true));

    client
        .transport_mut()
        .kv
        .insert(b"ns/job/no".to_vec(), b"FALSE".to_vec());
    assert_eq!(client.get_bool("/no", None), Some(false));

    client
        .transport_mut()
        .kv
        .insert(b"ns/job/bogus".to_vec(), b"maybe".to_vec());
    assert_eq!(client.get_bool("/bogus", Some(true)), Some(true));
}

#[test]
fn put_json_uses_python_json_spacing_and_unicode() {
    let mut client = new_client();
    let data = Json::parse(r#"{"a": 1, "b": "中文", "c": true}"#).expect("json");
    assert!(client.put_json("/state", &data, None));
    let (key, value, lease) = &client.transport().puts[0];
    assert_eq!(key, "ns/job/state");
    assert_eq!(value, r#"{"a": 1, "b": "中文", "c": true}"#);
    assert_eq!(*lease, None);
}

#[test]
fn persist_data_deletes_then_writes_each_entry_under_the_lock() {
    let mut client = new_client();
    let data = Json::parse(r#"{"one": 1, "two": "x"}"#).expect("json");
    assert!(client.persist_data("/instances", &data));
    assert_eq!(client.transport().grants, 1);
    assert_eq!(client.transport().revokes.len(), 1);
    assert_eq!(
        client
            .transport()
            .kv
            .get(&b"ns/job/instances/one"[..])
            .map(Vec::as_slice),
        Some(b"1".as_slice())
    );
    assert_eq!(
        client
            .transport()
            .kv
            .get(&b"ns/job/instances/two"[..])
            .map(Vec::as_slice),
        Some(br#""x""#.as_slice())
    );
}

#[test]
fn restore_data_reads_relative_keys_and_returns_none_when_empty() {
    let mut client = new_client();
    assert!(client.restore_data("/missing").is_none());
    let data = Json::parse(r#"{"one": 1, "two": "x"}"#).expect("json");
    assert!(client.persist_data("/items", &data));
    let restored = client.restore_data("/items").expect("restored");
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].0, "one");
    assert_eq!(restored[1].0, "two");
}

#[test]
fn data_version_observes_the_max_and_bumps() {
    let mut client = new_client();
    assert_eq!(client.data_version(), 0);
    client.observe_version(7);
    assert_eq!(client.data_version(), 7);
    client.observe_version(3);
    assert_eq!(client.data_version(), 7);
    assert_eq!(client.bump_data_version(), 8);
    assert_eq!(client.data_version(), 8);
}

#[test]
fn lease_client_port_maps_failures_to_errors() {
    let mut client = new_client();
    let acquired = LeaseClient::acquire_lock(&mut client, "/lock", 30).expect("transport");
    assert!(acquired.is_some());
    assert!(LeaseClient::renew_lease(&mut client, "/lock").expect("renew"));
    LeaseClient::set_bool(&mut client, "/report", true).expect("set");
    assert!(LeaseClient::get_bool(&mut client, "/report").expect("get"));
    LeaseClient::release_lock(&mut client, "/lock").expect("release");
    assert!(LeaseClient::release_lock(&mut client, "/lock").is_err());
}

#[test]
fn http_gateway_shapes_match_etcd_v3() {
    let server = support::spawn(|mut context| {
        let target = context.request.target().to_string();
        let body = String::from_utf8_lossy(&context.request.body).into_owned();
        if target == "/v3/lease/grant" {
            assert!(body.contains("\"TTL\":\"30\""), "grant body: {body}");
            context.respond(
                200,
                "OK",
                &[("Content-Type", "application/json")],
                br#"{"ID":"7","TTL":"30"}"#,
            );
        } else if target == "/v3/kv/txn" {
            assert!(body.contains("\"target\":\"CREATE\""), "txn body: {body}");
            assert!(body.contains("\"lease\":\"7\""), "txn lease: {body}");
            context.respond(
                200,
                "OK",
                &[("Content-Type", "application/json")],
                br#"{"succeeded":true}"#,
            );
        } else if target == "/v3/lease/keepalive" {
            context.respond_chunked(200, "OK", &[b"{\"result\":{\"TTL\":\"9\"}}\n"]);
        } else if target == "/v3/lease/revoke" {
            context.respond(200, "OK", &[("Content-Type", "application/json")], br#"{}"#);
        } else {
            context.respond(
                404,
                "Not Found",
                &[("Content-Type", "application/json")],
                br#"{"error":"not found"}"#,
            );
        }
    });
    let transport = HttpEtcdTransport::new(
        "127.0.0.1",
        i64::from(server.addr.port()),
        None,
        Duration::from_secs(5),
    )
    .expect("transport");
    let mut client = EtcdClient::new(transport, "ns", "job", 5);
    assert!(client.acquire_lock("/lock", 30).is_some());
    assert!(client.renew_lease("/lock"));
    assert!(client.release_lock("/lock"));
}
