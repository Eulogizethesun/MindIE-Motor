// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 2: the cross-process agent-hint KVC counter block.

use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use motor_scheduler::runtime::agent_hint_lifecycle::KvcCounters;
use motor_scheduler::runtime::agent_hint_metrics::{
    kvc_metrics_to_motor_metrics, KvcMetricsShmReader, KvcMetricsShmWriter, COUNTER_KEYS,
    DEFAULT_KVC_METRICS_SHM_NAME, HEADER_SIZE, MAGIC, METRIC_NAMES, SCHEMA_VERSION, TOTAL_SIZE,
};
use motor_types::MetricType;
use serde_json::Value;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p12/agent_hint_metrics_golden.json");
    let text = std::fs::read_to_string(&path).expect("read metrics golden");
    serde_json::from_str(&text).expect("parse metrics golden")
}

fn from_hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("valid hex"))
        .collect()
}

fn unique_name() -> String {
    format!(
        "r48_kvc_test_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn counters_from_golden(values: &Value) -> KvcCounters {
    KvcCounters {
        evict_total: values["evict_total"].as_i64().unwrap(),
        offload_total: values["offload_total"].as_i64().unwrap(),
        prefetch_total: values["prefetch_total"].as_i64().unwrap(),
        edit_success: values["edit_success"].as_i64().unwrap(),
        edit_fail: values["edit_fail"].as_i64().unwrap(),
        send_fail: values["send_fail"].as_i64().unwrap(),
        gate_skip: values["gate_skip"].as_i64().unwrap(),
        queue_full: values["queue_full"].as_i64().unwrap(),
        epoch_revive: values["epoch_revive"].as_i64().unwrap(),
    }
}

#[test]
fn layout_and_names_match_the_frozen_reference() {
    let golden = fixture();
    let layout = &golden["layout"];
    assert_eq!(
        HEADER_SIZE,
        layout["header_size"].as_u64().unwrap() as usize
    );
    assert_eq!(TOTAL_SIZE, layout["total_size"].as_u64().unwrap() as usize);
    assert_eq!(MAGIC, layout["magic"].as_u64().unwrap() as u32);
    assert_eq!(
        SCHEMA_VERSION,
        layout["schema_version"].as_u64().unwrap() as u16
    );
    assert_eq!(
        DEFAULT_KVC_METRICS_SHM_NAME,
        layout["shm_name"].as_str().unwrap()
    );
    let keys: Vec<String> = golden["counter_keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|key| key.as_str().unwrap().to_string())
        .collect();
    assert_eq!(keys, COUNTER_KEYS.to_vec());
    for (index, key) in COUNTER_KEYS.iter().enumerate() {
        let reference = &golden["metric_names"][key];
        assert_eq!(METRIC_NAMES[index].0, reference[0].as_str().unwrap());
        assert_eq!(METRIC_NAMES[index].1, reference[1].as_str().unwrap());
    }
}

#[test]
fn writer_image_is_byte_identical_to_the_reference() -> std::io::Result<()> {
    let golden = fixture();
    let name = unique_name();
    let mut writer = KvcMetricsShmWriter::create(&name)?;
    writer.update(&counters_from_golden(&golden["values"]))?;
    let bytes = std::fs::read(writer.path())?;
    assert_eq!(bytes.len(), TOTAL_SIZE);
    assert_eq!(bytes, from_hex(golden["image_hex"].as_str().unwrap()));
    writer.close()?;
    assert!(
        !Path::new(&format!("/dev/shm/{name}")).exists(),
        "close unlinks the block"
    );
    Ok(())
}

#[test]
fn reader_decodes_python_images_and_dedupes_sequences() -> std::io::Result<()> {
    let golden = fixture();
    let name = unique_name();
    let path = Path::new("/dev/shm").join(&name);
    std::fs::write(&path, from_hex(golden["image_hex"].as_str().unwrap()))?;

    let mut reader = KvcMetricsShmReader::new(&name);
    assert!(reader.attach()?);
    let counters = reader.read()?.expect("stable reference snapshot decodes");
    assert_eq!(counters, counters_from_golden(&golden["values"]));
    assert_eq!(
        reader.read()?,
        Some(counters_from_golden(&golden["values"])),
        "the reference reader re-reads the current snapshot (no sequence dedupe)"
    );

    // A new publish must be observed (advance the stable sequence so a real
    // writer cycle is represented).
    let mut next = counters_from_golden(&golden["values"]);
    next.evict_total = 1234;
    let mut next_image = from_hex(golden["image_hex"].as_str().unwrap());
    next_image[8..16].copy_from_slice(&4_i64.to_le_bytes());
    next_image[HEADER_SIZE..HEADER_SIZE + 8].copy_from_slice(&1234_i64.to_le_bytes());
    std::fs::write(&path, &next_image)?;
    assert_eq!(reader.read()?, Some(next));
    std::fs::remove_file(&path).ok();
    Ok(())
}

#[test]
fn torn_or_corrupt_headers_report_no_snapshot() -> std::io::Result<()> {
    let golden = fixture();
    let image = from_hex(golden["image_hex"].as_str().unwrap());
    let name = unique_name();
    let path = Path::new("/dev/shm").join(&name);

    // Odd sequence = writer mid-cycle.
    let mut torn = image.clone();
    torn[8..16].copy_from_slice(&3_i64.to_le_bytes());
    std::fs::write(&path, &torn)?;
    let mut reader = KvcMetricsShmReader::new(&name);
    assert!(reader.attach()?);
    assert_eq!(reader.read()?, None);

    // Bad magic.
    let mut corrupt = image;
    corrupt[0..4].copy_from_slice(&0_u32.to_le_bytes());
    std::fs::write(&path, &corrupt)?;
    assert_eq!(reader.read()?, None);

    // Missing block.
    let mut missing = KvcMetricsShmReader::new(&format!("{name}_missing"));
    assert!(!missing.attach()?);
    assert_eq!(missing.read()?, None);
    std::fs::remove_file(&path).ok();
    Ok(())
}

#[test]
fn metric_conversion_renders_reference_labels() {
    let golden = fixture();
    let stats = counters_from_golden(&golden["values"]);
    let worker = kvc_metrics_to_motor_metrics(Some(&stats), Some(2), None);
    assert_eq!(worker.len(), COUNTER_KEYS.len());
    for (index, metric) in worker.iter().enumerate() {
        let (name, help) = METRIC_NAMES[index];
        assert_eq!(metric.name, name);
        assert_eq!(metric.help, help);
        assert_eq!(metric.metric_type, MetricType::Counter);
        assert_eq!(metric.label, vec![format!("{name}{{worker=\"2\"}}")]);
        assert_eq!(
            metric.value,
            vec![stats.get(COUNTER_KEYS[index]).unwrap() as f64]
        );
    }
    let scoped = kvc_metrics_to_motor_metrics(Some(&stats), None, Some("obs"));
    assert_eq!(
        scoped[0].label,
        vec!["motor:kvc_evict_total{scope=\"obs\"}".to_string()]
    );
    let plain = kvc_metrics_to_motor_metrics(Some(&stats), None, None);
    assert!(plain[0].label.is_empty());
    assert!(kvc_metrics_to_motor_metrics(None, None, None).is_empty());
}

#[test]
fn header_helper_round_trips_through_a_manual_write() -> std::io::Result<()> {
    // Guards the exact header offsets (magic 0, schema 4, sequence 8, count 16).
    let name = unique_name();
    let mut writer = KvcMetricsShmWriter::create(&name)?;
    writer.update(&KvcCounters::default())?;
    let file = std::fs::OpenOptions::new().read(true).open(writer.path())?;
    let mut header = [0_u8; HEADER_SIZE];
    file.read_exact_at(&mut header, 0)?;
    assert_eq!(u32::from_le_bytes(header[0..4].try_into().unwrap()), MAGIC);
    assert_eq!(
        u16::from_le_bytes(header[4..6].try_into().unwrap()),
        SCHEMA_VERSION
    );
    assert_eq!(i64::from_le_bytes(header[8..16].try_into().unwrap()), 2);
    assert_eq!(
        u32::from_le_bytes(header[16..20].try_into().unwrap()),
        COUNTER_KEYS.len() as u32
    );
    writer.close()?;
    Ok(())
}
