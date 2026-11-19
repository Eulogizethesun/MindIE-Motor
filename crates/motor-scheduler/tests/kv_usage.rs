// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 2: the kv-usage shared snapshot, cache and extraction.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use motor_scheduler::runtime::kv_usage::{
    extract_kv_usage_from_collects, kv_usage_shm_total_size, EndpointCollect, InstanceCollect,
    KvUsageCache, KvUsageEntry, KvUsageShmPublisher, KvUsageShmReader, KvUsageShmWriter,
    MetricSample, SnapshotReader, KV_USAGE_CACHE_TTL_SECONDS, KV_USAGE_ENTRY_SIZE,
    KV_USAGE_HEADER_SIZE, KV_USAGE_MAGIC, KV_USAGE_METRIC_NAME, KV_USAGE_SCHEMA_VERSION,
    SEQLOCK_READ_ATTEMPTS,
};
use serde_json::Value;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn fixture() -> Value {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p12/kv_usage_golden.json");
    let text = std::fs::read_to_string(&path).expect("read kv usage golden");
    serde_json::from_str(&text).expect("parse kv usage golden")
}

fn from_hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("valid hex"))
        .collect()
}

fn unique_name() -> String {
    format!(
        "r48_kv_usage_test_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn create_block(name: &str, total: usize) -> io::Result<PathBuf> {
    let path = Path::new("/dev/shm").join(name);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    file.set_len(total as u64)?;
    Ok(path)
}

fn golden_entries(golden: &Value) -> Vec<KvUsageEntry> {
    golden["usages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            KvUsageEntry::new(
                entry["instance_id"].as_i64().unwrap() as i32,
                entry["endpoint_id"].as_i64().unwrap() as i32,
                entry["usage"].as_f64().unwrap(),
            )
        })
        .collect()
}

fn collect_fixture() -> Vec<InstanceCollect> {
    vec![
        InstanceCollect {
            instance_id: 3,
            endpoints: vec![
                EndpointCollect {
                    endpoint_id: 30,
                    metrics: vec![
                        MetricSample {
                            name: "other".to_string(),
                            values: vec![1.0],
                        },
                        MetricSample {
                            name: KV_USAGE_METRIC_NAME.to_string(),
                            values: vec![0.2, 0.4],
                        },
                    ],
                },
                EndpointCollect {
                    endpoint_id: 31,
                    metrics: vec![MetricSample {
                        name: KV_USAGE_METRIC_NAME.to_string(),
                        values: vec![0.6],
                    }],
                },
            ],
        },
        InstanceCollect {
            instance_id: 9,
            endpoints: vec![EndpointCollect {
                endpoint_id: 90,
                metrics: vec![MetricSample {
                    name: KV_USAGE_METRIC_NAME.to_string(),
                    values: Vec::new(),
                }],
            }],
        },
    ]
}

#[test]
fn layout_matches_the_frozen_reference() {
    let golden = fixture();
    let layout = &golden["layout"];
    assert_eq!(
        KV_USAGE_HEADER_SIZE,
        layout["header_size"].as_u64().unwrap() as usize
    );
    assert_eq!(
        KV_USAGE_ENTRY_SIZE,
        layout["entry_size"].as_u64().unwrap() as usize
    );
    assert_eq!(
        KV_USAGE_HEADER_SIZE,
        layout["header_fmt_size"].as_u64().unwrap() as usize
    );
    assert_eq!(
        KV_USAGE_ENTRY_SIZE,
        layout["entry_fmt_size"].as_u64().unwrap() as usize
    );
    assert_eq!(KV_USAGE_MAGIC, layout["magic"].as_u64().unwrap() as u32);
    assert_eq!(
        KV_USAGE_SCHEMA_VERSION,
        layout["schema_version"].as_u64().unwrap() as u16
    );
    assert_eq!(
        kv_usage_shm_total_size(16),
        layout["total_size"].as_u64().unwrap() as usize
    );
    assert_eq!(
        KV_USAGE_CACHE_TTL_SECONDS,
        layout["cache_ttl_seconds"].as_f64().unwrap()
    );
    assert_eq!(
        KV_USAGE_METRIC_NAME,
        layout["metric_name"].as_str().unwrap()
    );
    assert_eq!(SEQLOCK_READ_ATTEMPTS, 4);
}

#[test]
fn writer_image_is_byte_identical_to_the_reference() -> io::Result<()> {
    let golden = fixture();
    let total = golden["layout"]["total_size"].as_u64().unwrap() as usize;
    let name = unique_name();
    let path = create_block(&name, total)?;
    let mut writer = KvUsageShmWriter::open(&name, 16)?;
    writer.write_snapshot(&golden_entries(&golden))?;
    let expected = from_hex(golden["image_hex"].as_str().unwrap());
    let bytes = std::fs::read(&path)?;
    assert_eq!(&bytes[..expected.len()], expected.as_slice());
    assert!(
        bytes[expected.len()..].iter().all(|byte| *byte == 0),
        "the remainder of the region stays zeroed"
    );
    std::fs::remove_file(&path).ok();
    Ok(())
}

#[test]
fn reader_decodes_the_reference_image_and_dedupes() -> io::Result<()> {
    let golden = fixture();
    let name = unique_name();
    let path = Path::new("/dev/shm").join(&name);
    std::fs::write(&path, from_hex(golden["image_hex"].as_str().unwrap()))?;
    let mut reader = KvUsageShmReader::new(&name);
    reader.attach()?;
    let (changed, entries) = reader.read_snapshot_ex()?;
    assert!(changed);
    assert_eq!(entries, golden_entries(&golden));
    assert_eq!(
        reader.read_snapshot_ex()?,
        (false, Vec::new()),
        "the same stable sequence is not re-emitted"
    );
    assert_eq!(reader.last_sequence(), Some(2));
    assert!(reader.read_snapshot()?.is_empty());
    std::fs::remove_file(&path).ok();
    Ok(())
}

#[test]
fn torn_and_corrupt_images_report_no_snapshot() -> io::Result<()> {
    let golden = fixture();
    let image = from_hex(golden["image_hex"].as_str().unwrap());
    let name = unique_name();
    let path = Path::new("/dev/shm").join(&name);

    let mut torn = image.clone();
    torn[8..16].copy_from_slice(&3_i64.to_le_bytes());
    std::fs::write(&path, &torn)?;
    let mut reader = KvUsageShmReader::new(&name);
    reader.attach()?;
    assert_eq!(reader.read_snapshot_ex()?, (false, Vec::new()));

    let mut corrupt = image;
    corrupt[0..4].copy_from_slice(&0_u32.to_le_bytes());
    std::fs::write(&path, &corrupt)?;
    assert_eq!(reader.read_snapshot_ex()?, (false, Vec::new()));

    let mut missing = KvUsageShmReader::new(&format!("{name}_missing"));
    assert!(missing.attach().is_err());
    assert_eq!(missing.read_snapshot_ex()?, (false, Vec::new()));
    std::fs::remove_file(&path).ok();
    Ok(())
}

#[test]
fn reader_clamps_and_drops_non_finite_values() -> io::Result<()> {
    let name = unique_name();
    let max_entries = 4;
    let path = create_block(&name, kv_usage_shm_total_size(max_entries))?;
    let mut image = vec![0_u8; kv_usage_shm_total_size(max_entries)];
    image[0..4].copy_from_slice(&KV_USAGE_MAGIC.to_le_bytes());
    image[4..6].copy_from_slice(&KV_USAGE_SCHEMA_VERSION.to_le_bytes());
    image[8..16].copy_from_slice(&2_i64.to_le_bytes());
    image[16..20].copy_from_slice(&3_u32.to_le_bytes());
    image[20..24].copy_from_slice(&(max_entries as u32).to_le_bytes());
    let entries = [(1_i32, 10_i32, 2.0_f64), (1, 11, -1.0), (1, 12, f64::NAN)];
    for (slot, (instance, endpoint, usage)) in entries.iter().enumerate() {
        let offset = KV_USAGE_HEADER_SIZE + slot * KV_USAGE_ENTRY_SIZE;
        image[offset..offset + 4].copy_from_slice(&instance.to_le_bytes());
        image[offset + 4..offset + 8].copy_from_slice(&endpoint.to_le_bytes());
        image[offset + 8..offset + 16].copy_from_slice(&usage.to_bits().to_le_bytes());
    }
    std::fs::write(&path, &image)?;
    let mut reader = KvUsageShmReader::new(&name);
    reader.attach()?;
    let (changed, read) = reader.read_snapshot_ex()?;
    assert!(changed);
    assert_eq!(
        read,
        vec![KvUsageEntry::new(1, 10, 1.0), KvUsageEntry::new(1, 11, 0.0)]
    );
    std::fs::remove_file(&path).ok();
    Ok(())
}

#[derive(Default)]
struct FakeReader {
    responses: Mutex<Vec<(bool, Vec<KvUsageEntry>)>>,
}

impl SnapshotReader for FakeReader {
    fn read_snapshot_ex(&mut self) -> io::Result<(bool, Vec<KvUsageEntry>)> {
        let mut responses = self
            .responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if responses.is_empty() {
            return Ok((false, Vec::new()));
        }
        Ok(responses.remove(0))
    }
}

#[test]
fn cache_reads_only_new_snapshots_and_expires_stale_entries() {
    let cache = KvUsageCache::new(Duration::from_secs(30));
    let reader = FakeReader {
        responses: Mutex::new(vec![
            (true, vec![KvUsageEntry::new(3, 30, 0.25)]),
            (false, Vec::new()),
        ]),
    };
    cache.set_reader(Some(Box::new(reader)));
    assert_eq!(
        cache.get_endpoint_kv_cache_usage(3, 30),
        Some(0.25),
        "the first read refreshes the cache"
    );
    assert_eq!(cache.get_endpoint_kv_cache_usage(3, 30), Some(0.25));
    assert_eq!(cache.get_endpoint_kv_cache_usage(3, 31), None);
    assert_eq!(cache.snapshot(), HashMap::from([((3_i64, 30_i64), 0.25)]));

    // Empty snapshots are ignored unless allow_clear is set.
    cache.update(&[], false);
    assert_eq!(cache.snapshot().len(), 1);
    cache.update(&[], true);
    assert!(cache.snapshot().is_empty());

    // TTL: an entry older than the TTL is reported as absent.
    let short = KvUsageCache::new(Duration::from_millis(20));
    short.update(&[KvUsageEntry::new(4, 40, 0.75)], true);
    assert_eq!(short.get_endpoint_kv_cache_usage(4, 40), Some(0.75));
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(short.get_endpoint_kv_cache_usage(4, 40), None);
    short.clear();
    assert!(short.snapshot().is_empty());
}

#[test]
fn extraction_matches_the_frozen_reference() {
    let golden = fixture();
    let extracted = extract_kv_usage_from_collects(&collect_fixture());
    let expected: Vec<KvUsageEntry> = golden["extracted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            KvUsageEntry::new(
                entry["instance_id"].as_i64().unwrap() as i32,
                entry["endpoint_id"].as_i64().unwrap() as i32,
                entry["usage"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(extracted, expected);
}

#[test]
fn publisher_attaches_lazily_and_writes_the_extraction() -> io::Result<()> {
    let name = unique_name();
    let total = kv_usage_shm_total_size(16);
    let path = create_block(&name, total)?;
    let name_for_closure = name.clone();
    let mut publisher =
        KvUsageShmPublisher::new(Box::new(move || Some(name_for_closure.clone())), 16);
    publisher.publish(&collect_fixture())?;

    let mut reader = KvUsageShmReader::new(&name);
    reader.attach()?;
    let (changed, entries) = reader.read_snapshot_ex()?;
    assert!(changed);
    assert_eq!(
        entries,
        vec![KvUsageEntry::new(3, 30, 0.4), KvUsageEntry::new(3, 31, 0.6)]
    );

    // A publisher whose region is missing stays quiet and retries later.
    let mut missing =
        KvUsageShmPublisher::new(Box::new(|| Some("r48_missing_kv_shm".to_string())), 16);
    missing.publish(&collect_fixture())?;
    // A provider that returns no name is a no-op.
    let mut nameless = KvUsageShmPublisher::new(Box::new(|| None), 16);
    nameless.publish(&collect_fixture())?;
    std::fs::remove_file(&path).ok();
    Ok(())
}
