// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p8 gate: `observability` — alarm-store semantics frozen from
//! `controller/observability/**`.

use motor_controller::observability::{
    AlarmRecord, AlarmStore, Observability, CATEGORY_ALARM, CATEGORY_CLEAR, CLEARED_NO,
    CLEARED_YES, COORDINATOR_EXCEPTION_ALARM_ID, INSTANCE_EXCEPTION_ALARM_ID,
    PRECISION_ISSUE_ALARM_ID,
};
use serde_json::json;

fn generic(alarm_id: &str) -> AlarmRecord {
    AlarmRecord {
        alarm_id: alarm_id.to_string(),
        ..AlarmRecord::default()
    }
}

fn precision(moi: &str, p: i64, d: i64, cleared: i64) -> AlarmRecord {
    AlarmRecord {
        alarm_id: PRECISION_ISSUE_ALARM_ID.to_string(),
        category: if cleared == CLEARED_YES {
            CATEGORY_CLEAR
        } else {
            CATEGORY_ALARM
        },
        cleared,
        moi: moi.to_string(),
        instance_id: d.to_string(),
        p_instance_id: p.to_string(),
        ..AlarmRecord::default()
    }
}

#[test]
fn generic_alarms_append_and_fetch_drains_the_bucket() {
    let mut store = AlarmStore::with_sources(vec![String::new()]);
    assert!(store.add_alarms(vec![generic("0x1"), generic("0x2")]));
    let first = store.get_alarms("");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].len(), 2);
    assert_eq!(first[0][0]["alarmId"], json!("0x1"));
    // The second call returns nothing: `get_alarms` clears the bucket.
    assert!(store.get_alarms("").is_empty());
    // Unknown sources have no bucket.
    assert!(store.get_alarms("missing").is_empty());
}

#[test]
fn formatted_record_matches_the_python_camel_case_shape() {
    let record = AlarmRecord {
        category: CATEGORY_ALARM,
        cleared: CLEARED_NO,
        occur_utc: 1,
        occur_time: 2,
        native_me_dn: "pod-1".to_string(),
        origin_system: "vllm".to_string(),
        origin_system_name: "vllm".to_string(),
        origin_system_type: "vllm".to_string(),
        location: "loc".to_string(),
        moi: "moi".to_string(),
        alarm_id: "0xFC001009".to_string(),
        alarm_name: "precision".to_string(),
        additional_information: "detail".to_string(),
        instance_id: "4".to_string(),
        p_instance_id: "5".to_string(),
        ..AlarmRecord::default()
    };
    let formatted = record.format();
    assert_eq!(formatted["category"], json!(1));
    assert_eq!(formatted["cleared"], json!(0));
    assert_eq!(
        formatted["additionalInformation"],
        json!("detail, pod id=pod-1")
    );
    assert_eq!(formatted["instanceId"], json!("4"));
    assert_eq!(formatted["pInstanceId"], json!("5"));
    assert!(formatted.get("alarmId").is_some());
    assert!(formatted.get("clearCategory").is_some());
}

#[test]
fn precision_raise_is_deduplicated_and_clear_is_forwarded() {
    let mut store = AlarmStore::with_sources(vec![String::new()]);
    let raise = precision("moi-a", 1, 2, CLEARED_NO);
    store.add_alarm(raise.clone());
    store.add_alarm(raise.clone());
    let active = store
        .find_active_precision_alarm(Some(1), 2)
        .cloned()
        .expect("active precision alarm");
    assert_eq!(active.moi, "moi-a");
    let fetched = store.get_alarms("");
    assert_eq!(fetched[0].len(), 1, "the raise is appended exactly once");

    let mut clear = raise.clone();
    clear.clear();
    store.add_alarm(clear);
    assert!(store.find_active_precision_alarm(Some(1), 2).is_none());
    let fetched = store.get_alarms("");
    assert_eq!(fetched[0].len(), 1, "the CLEAR record is forwarded");
    assert_eq!(fetched[0][0]["category"], json!(CATEGORY_CLEAR));
    assert_eq!(fetched[0][0]["cleared"], json!(CLEARED_YES));
}

#[test]
fn precision_lookup_normalizes_p_instance_ids() {
    let mut store = AlarmStore::with_sources(vec![String::new()]);
    store.add_alarm(precision("moi-b", 0, 7, CLEARED_NO));
    // `p_instance_id=0` is normalized to None by the caller; lookup accepts
    // both forms for an unknown/absent P side.
    assert!(store.find_active_precision_alarm(None, 7).is_some());
    assert!(store.find_active_precision_alarm(Some(0), 7).is_some());
    assert!(store.find_active_precision_alarm(Some(7), 7).is_none());
}

#[test]
fn instance_exception_alarms_dedupe_per_alarm_and_instance() {
    let mut store = AlarmStore::with_sources(vec![String::new()]);
    let mut raise = generic(INSTANCE_EXCEPTION_ALARM_ID);
    raise.instance_id = "3".to_string();
    store.add_alarm(raise.clone());
    store.add_alarm(raise.clone());
    assert_eq!(store.get_alarms("")[0].len(), 1);

    let mut clear = raise.clone();
    clear.clear();
    store.add_alarm(clear);
    assert_eq!(store.get_alarms("")[0].len(), 1);

    // A second CLEAR without an active raise is dropped.
    let mut clear_again = raise;
    clear_again.clear();
    store.add_alarm(clear_again);
    assert!(store.get_alarms("").is_empty());

    // The coordinator exception uses the same dedupe family.
    let mut coordinator = generic(COORDINATOR_EXCEPTION_ALARM_ID);
    coordinator.instance_id = "9".to_string();
    store.add_alarm(coordinator);
    assert_eq!(store.get_alarms("")[0].len(), 1);
}

#[test]
fn observability_facade_proxies_metrics_and_alarms() {
    let mut observability = Observability::default();
    assert_eq!(observability.get_metrics("full", None), "");
    assert!(observability.add_alarm(generic("0x9")));
    assert_eq!(observability.get_alarms("").len(), 1);
}
