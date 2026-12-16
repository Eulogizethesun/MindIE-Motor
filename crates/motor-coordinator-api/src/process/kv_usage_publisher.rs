// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Mgmt-side KV-cache usage collector (the Obs `/metrics` role in Python).
//!
//! The reference `MetricsCollector` is the only engine-metrics querier: every
//! scrape publishes each endpoint's `vllm:kv_cache_usage_perc` into the
//! KV-usage shared-memory region that `SchedulerServer` advertises. The Rust
//! daemon keeps the same split: the mgmt process owns the region, scrapes the
//! registered endpoints (they live in the in-process instance manager) and the
//! infer workers attach it through `kv_usage_shm_name`.
//!
//! A failed scrape contributes no usage for that endpoint; a fully failed
//! cycle leaves the previous snapshot untouched. The publisher never creates or
//! unlinks the region.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use motor_scheduler::runtime::kv_usage::{
    kv_usage_shm_total_size, EndpointCollect, InstanceCollect, KvUsageShmPublisher, MetricSample,
    KV_USAGE_METRIC_NAME,
};

use super::scheduler_process::SchedulerProcess;

/// Capacity large enough for every endpoint of every served instance.
const MAX_ENTRIES: usize = 1024;

/// Scrape cadence; also the freshness budget the infer-side cache relies on.
const SCRAPE_INTERVAL: Duration = Duration::from_millis(300);

/// Per-endpoint HTTP timeout.
const SCRAPE_TIMEOUT: Duration = Duration::from_millis(800);

/// Create the backing `/dev/shm` file the writer attaches to.
///
/// # Errors
///
/// Returns the file creation or sizing failure.
pub fn prepare_kv_usage_shm(name: &str) -> Result<(), String> {
    let path = format!("/dev/shm/{name}");
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("create {path}: {error}"))?;
    file.set_len(kv_usage_shm_total_size(MAX_ENTRIES) as u64)
        .map_err(|error| format!("size {path}: {error}"))
}

/// Start the metrics scrape/publish thread.
pub fn spawn(process: Arc<SchedulerProcess>, shm_name: String) {
    let _ = thread::Builder::new()
        .name("motor-kv-usage-publisher".to_string())
        .spawn(move || publish_loop(&process, &shm_name));
}

fn publish_loop(process: &SchedulerProcess, shm_name: &str) {
    let name = shm_name.to_string();
    let mut publisher = KvUsageShmPublisher::new(Box::new(move || Some(name.clone())), MAX_ENTRIES);
    let mut published = false;
    loop {
        let instances = process.snapshot();
        let collects = scrape_instances(&instances);
        let scraped = collects
            .iter()
            .any(|instance| instance.endpoints.iter().any(|ep| !ep.metrics.is_empty()));
        if scraped {
            let _ = publisher.publish(&collects);
            if !published {
                eprintln!("motor-coordinator: kv usage shm {shm_name} published");
                published = true;
            }
        }
        thread::sleep(SCRAPE_INTERVAL);
    }
}

fn scrape_instances(instances: &[motor_types::Instance]) -> Vec<InstanceCollect> {
    let mut collects = Vec::new();
    for instance in instances {
        let Ok(instance_id) = i32::try_from(instance.id) else {
            continue;
        };
        let mut endpoints = Vec::new();
        for endpoint in instance.endpoints.values().flat_map(|by_id| by_id.values()) {
            let Ok(endpoint_id) = i32::try_from(endpoint.id) else {
                continue;
            };
            let metrics = scrape_kv_usage(&endpoint.ip, &endpoint.business_port).map_or_else(
                Vec::new,
                |usage| {
                    vec![MetricSample {
                        name: KV_USAGE_METRIC_NAME.to_string(),
                        values: vec![usage],
                    }]
                },
            );
            endpoints.push(EndpointCollect {
                endpoint_id,
                metrics,
            });
        }
        if !endpoints.is_empty() {
            collects.push(InstanceCollect {
                instance_id,
                endpoints,
            });
        }
    }
    collects
}

/// `GET /metrics` over a blocking connection; returns the max KV usage sample.
fn scrape_kv_usage(ip: &str, port: &str) -> Option<f64> {
    let address = format!("{ip}:{port}");
    let target = address.to_socket_addrs().ok()?.next()?;
    let mut stream = TcpStream::connect_timeout(&target, SCRAPE_TIMEOUT).ok()?;
    stream.set_read_timeout(Some(SCRAPE_TIMEOUT)).ok()?;
    stream
        .write_all(
            format!("GET /metrics HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .ok()?;
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw);
    let body = text.split("\r\n\r\n").nth(1)?;
    let mut usage: Option<f64> = None;
    for line in body.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix(KV_USAGE_METRIC_NAME) else {
            continue;
        };
        // Accept `name value` and `name{labels} value`, but not a sibling
        // metric such as `vllm:kv_cache_usage_perc_created`.
        if !(rest.starts_with('{') || rest.starts_with(|c: char| c.is_whitespace())) {
            continue;
        }
        if let Some(value) = rest
            .split_whitespace()
            .last()
            .and_then(|v| v.parse::<f64>().ok())
        {
            if value.is_finite() {
                usage = Some(usage.map_or(value, |current: f64| current.max(value)));
            }
        }
    }
    usage
}
