// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FITNESS FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test alarm_sink`: `Record.format()` key order and suffix, the
//! instance/precision/server builders, the wire deserializer and the
//! `AlarmSink` -> reporter path.

use std::sync::{Arc, Mutex};

use motor_rt::alarm::{
    build_precision_issue_alarm, build_precision_issue_clear_alarm, build_precision_moi,
    deserialize_incoming_record, server_exception_event, Alarm, Category, Cleared,
    InstanceExceptionAlarm, InstanceExceptionReason, PrecisionIssueParams, Record, RecordAlarmSink,
    RecordKind, RecordReporter, ServerExceptionReason, Severity,
};
use motor_types::{AlarmEvent, AlarmSink};

#[derive(Clone, Default)]
struct Collect(Arc<Mutex<Vec<Record>>>);

impl RecordReporter for Collect {
    fn report(&self, record: &Record) {
        self.0.lock().expect("lock").push(record.clone());
    }
}

#[test]
fn format_json_preserves_key_order_and_appends_the_pod_id() {
    let record = Record {
        native_me_dn: "pod-1".to_string(),
        instance_id: "inst-7".to_string(),
        additional_information: "detail".to_string(),
        ..Record::default()
    };
    let pairs = record.format_pairs();
    let keys: Vec<&str> = pairs.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(
        keys,
        vec![
            "category",
            "cleared",
            "clearCategory",
            "occurUtc",
            "occurTime",
            "nativeMeDn",
            "originSystem",
            "originSystemName",
            "originSystemType",
            "location",
            "moi",
            "eventType",
            "alarmId",
            "alarmName",
            "severity",
            "probableCause",
            "reasonId",
            "serviceAffectedType",
            "additionalInformation",
            "instanceId",
            "pInstanceId",
        ]
    );
    let rendered = record.format_json();
    assert!(rendered.contains(r#""additionalInformation":"detail, pod id=pod-1""#));
    assert!(rendered.starts_with(r#"{"category":1,"cleared":0,"clearCategory":1,"#));
}

#[test]
fn instance_exception_alarm_matches_the_python_builder() {
    let mut alarm = InstanceExceptionAlarm::build(
        "inst-1",
        InstanceExceptionReason::InstanceException,
        false,
        "10.0.0.8",
    );
    let record = &alarm.record;
    assert_eq!(record.alarm_id, "0xFC001002");
    assert_eq!(record.alarm_name, "Model Instance Exception Alarm");
    assert_eq!(record.severity, Severity::Critical);
    assert_eq!(record.reason_id, 1);
    assert_eq!(record.instance_id, "inst-1");
    assert_eq!(record.category, Category::Alarm);
    assert_eq!(record.cleared, Cleared::No);
    let expected_location = "servicename = controller,inst_type=p_inst_type or d_inst_type,inst_id=inst-1, service ip=10.0.0.8";
    assert_eq!(record.location, expected_location);
    assert_eq!(record.moi, expected_location);
    assert_eq!(record.additional_information, expected_location);

    alarm.clear();
    assert_eq!(alarm.record.category, Category::Clear);
    assert_eq!(alarm.record.cleared, Cleared::Yes);
}

#[test]
fn precision_alarm_moi_is_identical_for_raise_and_clear() {
    let mut params = PrecisionIssueParams::new(Some(11), 22, 5, 2);
    params.pod_ip = Some("10.0.0.9".to_string());
    params.model_id = "model-a".to_string();
    let raise = build_precision_issue_alarm(&params);
    assert_eq!(
        raise.record.moi,
        "service name=Coordinator, service ip=10.0.0.9, pId=11, instanceId=22"
    );
    assert_eq!(raise.record.instance_id, "22");
    assert_eq!(raise.record.p_instance_id, "11");
    assert_eq!(
        raise.record.additional_information,
        "precision_issue_count=5, probe_failure_count=2, p_instance_id=11, d_instance_id=22"
    );

    let mut clear_params = params.clone();
    clear_params.alarm_moi = Some(raise.record.moi.clone());
    let clear = build_precision_issue_clear_alarm(&clear_params);
    assert_eq!(clear.record.moi, raise.record.moi);
    assert_eq!(clear.record.category, Category::Clear);
    assert_eq!(clear.record.cleared, Cleared::Yes);

    assert_eq!(
        build_precision_moi(None, 22, "10.0.0.9"),
        "service name=Coordinator, service ip=10.0.0.9, instanceId=22"
    );
}

#[test]
fn server_exception_event_is_an_event_with_a_formatted_location() {
    let event =
        server_exception_event(ServerExceptionReason::HeartbeatTimeout, "10.0.0.7", &[3, 4]);
    assert_eq!(event.record.category, Category::Event);
    assert_eq!(event.record.cleared, Cleared::Yes);
    assert_eq!(event.record.alarm_id, "0xFC001003");
    assert_eq!(event.record.severity, Severity::Major);
    assert_eq!(event.record.reason_id, 1);
    assert_eq!(
        event.record.location,
        "service name=Controller, endpoint ip=10.0.0.7, endpoint ids=[3,4]"
    );
}

#[test]
fn deserializer_dispatches_on_category_and_applies_payload_fields() {
    let alarm_payload = serde_json::json!({
        "category": 2,
        "cleared": 1,
        "alarm_id": "0xFC001002",
        "instance_id": "inst-9",
        "reason_id": 1,
        "severity": 2,
        "event_type": 15,
    });
    let (record, kind) = deserialize_incoming_record(&alarm_payload);
    assert_eq!(kind, RecordKind::Alarm);
    assert_eq!(record.category, Category::Clear);
    assert_eq!(record.cleared, Cleared::Yes);
    assert_eq!(record.alarm_id, "0xFC001002");
    assert_eq!(record.instance_id, "inst-9");
    assert_eq!(record.severity, Severity::Major);
    assert_eq!(record.event_type.as_i64(), 15);

    let event_payload = serde_json::json!({"category": 3, "alarm_name": "Server Exception Alarm"});
    let (record, kind) = deserialize_incoming_record(&event_payload);
    assert_eq!(kind, RecordKind::Event);
    assert_eq!(record.category, Category::Event);
    assert_eq!(record.cleared, Cleared::Yes);
    assert_eq!(record.alarm_name, "Server Exception Alarm");

    let plain = serde_json::json!({"category": 99, "location": "x"});
    let (record, kind) = deserialize_incoming_record(&plain);
    assert_eq!(kind, RecordKind::Record);
    assert_eq!(record.location, "x");
}

#[test]
fn alarm_sink_converts_events_and_forwards_them() {
    let collect = Collect::default();
    let sink = RecordAlarmSink::new(collect.clone());
    sink.emit(AlarmEvent {
        name: "0xFC001003".to_string(),
        level: "MAJOR".to_string(),
        detail: "heartbeat timeout".to_string(),
    });
    sink.emit(AlarmEvent {
        name: "0xFC001009".to_string(),
        level: "unknown-label".to_string(),
        detail: "precision".to_string(),
    });
    let records = collect.0.lock().expect("lock");
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].alarm_id, "0xFC001003");
    assert_eq!(records[0].severity, Severity::Major);
    assert_eq!(records[0].additional_information, "heartbeat timeout");
    assert_eq!(records[1].severity, Severity::Critical);
    assert!(records[1].occur_utc > 0);
}

#[test]
fn alarm_clear_flips_category_and_cleared() {
    let mut alarm = Alarm::default();
    assert_eq!(alarm.record.category, Category::Alarm);
    alarm.clear();
    assert_eq!(alarm.record.category, Category::Clear);
    assert_eq!(alarm.record.cleared, Cleared::Yes);
}
