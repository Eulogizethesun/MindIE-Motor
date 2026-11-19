// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Alarm records and the `AlarmSink` implementation side, ported from
//! `motor/common/alarm/**`.
//!
//! `motor-types` owns the [`motor_types::AlarmSink`] exit port; this module
//! supplies the OM payload model (`Record`), the subtype defaults
//! (`Alarm` / `Event` / `InstanceExceptionAlarm` / `PrecisionIssueAlarm` /
//! `ServerExceptionEvent`), the wire deserializer and a sink that converts an
//! [`motor_types::AlarmEvent`] into a `Record` for a reporter.
//!
//! `Record::format_json` reproduces `Record.format()` key order and the
//! `additionalInformation` suffix (`, pod id=<nativeMeDn>`); the JSON text is
//! built in insertion order because object order is part of the frozen
//! contract.

use std::env;

use motor_types::{AlarmEvent, AlarmSink};

/// `Category` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// 1
    Alarm,
    /// 2
    Clear,
    /// 3
    Event,
    /// 4
    LevelChange,
    /// 5
    Confirm,
    /// 6
    Unconfirm,
    /// 7
    OtherChange,
}

impl Category {
    /// Integer value on the wire.
    #[must_use]
    pub fn as_i64(self) -> i64 {
        match self {
            Self::Alarm => 1,
            Self::Clear => 2,
            Self::Event => 3,
            Self::LevelChange => 4,
            Self::Confirm => 5,
            Self::Unconfirm => 6,
            Self::OtherChange => 7,
        }
    }

    /// Parse an integer value.
    #[must_use]
    pub fn from_i64(value: i64) -> Option<Self> {
        Some(match value {
            1 => Self::Alarm,
            2 => Self::Clear,
            3 => Self::Event,
            4 => Self::LevelChange,
            5 => Self::Confirm,
            6 => Self::Unconfirm,
            7 => Self::OtherChange,
            _ => return None,
        })
    }
}

/// `Cleared` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cleared {
    /// 0
    No,
    /// 1
    Yes,
}

impl Cleared {
    /// Integer value on the wire.
    #[must_use]
    pub fn as_i64(self) -> i64 {
        match self {
            Self::No => 0,
            Self::Yes => 1,
        }
    }

    /// Parse an integer value.
    #[must_use]
    pub fn from_i64(value: i64) -> Option<Self> {
        match value {
            0 => Some(Self::No),
            1 => Some(Self::Yes),
            _ => None,
        }
    }
}

/// `ClearCategory` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearCategory {
    /// 1
    Auto,
    /// 2
    Manual,
}

impl ClearCategory {
    /// Integer value on the wire.
    #[must_use]
    pub fn as_i64(self) -> i64 {
        match self {
            Self::Auto => 1,
            Self::Manual => 2,
        }
    }
}

/// `Severity` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// 1
    Critical,
    /// 2
    Major,
    /// 3
    Minor,
    /// 4
    Warning,
}

impl Severity {
    /// Integer value on the wire.
    #[must_use]
    pub fn as_i64(self) -> i64 {
        match self {
            Self::Critical => 1,
            Self::Major => 2,
            Self::Minor => 3,
            Self::Warning => 4,
        }
    }

    /// Parse a case-insensitive label (`CRITICAL`, `MAJOR`, …).
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        Some(match label.trim().to_ascii_uppercase().as_str() {
            "CRITICAL" => Self::Critical,
            "MAJOR" => Self::Major,
            "MINOR" => Self::Minor,
            "WARNING" => Self::Warning,
            _ => return None,
        })
    }

    /// Parse an integer value.
    #[must_use]
    pub fn from_i64(value: i64) -> Option<Self> {
        Some(match value {
            1 => Self::Critical,
            2 => Self::Major,
            3 => Self::Minor,
            4 => Self::Warning,
            _ => return None,
        })
    }
}

/// `ServiceAffectedType` enum values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAffectedType {
    /// 0
    No,
    /// 1
    Yes,
}

impl ServiceAffectedType {
    /// Integer value on the wire.
    #[must_use]
    pub fn as_i64(self) -> i64 {
        match self {
            Self::No => 0,
            Self::Yes => 1,
        }
    }
}

/// `EventType` (the 21 values used by Motor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
pub enum EventType {
    /// 1
    Communication = 1,
    /// 2
    Equipment = 2,
    /// 3
    ProcessingError = 3,
    /// 4
    QualityOfService = 4,
    /// 5
    Environmental = 5,
    /// 6
    IntegrityViolation = 6,
    /// 7
    Operational = 7,
    /// 8
    PhysicalViolation = 8,
    /// 9
    SecurityViolation = 9,
    /// 10
    TimeDomain = 10,
    /// 11
    PropertyChange = 11,
    /// 12
    ObjectCreation = 12,
    /// 13
    ObjectDeletion = 13,
    /// 14
    RelationChange = 14,
    /// 15
    StateChange = 15,
    /// 16
    RouteChange = 16,
    /// 17
    ProtectionSwitch = 17,
    /// 18
    ExceedLimit = 18,
    /// 19
    FileTransferStatus = 19,
    /// 20
    BackupStatus = 20,
    /// 21
    Heartbeat = 21,
}

impl EventType {
    /// Integer value on the wire.
    #[must_use]
    pub fn as_i64(self) -> i64 {
        self as i64
    }

    /// Parse an integer value (1..=21).
    #[must_use]
    pub fn from_i64(value: i64) -> Option<Self> {
        Some(match value {
            1 => Self::Communication,
            2 => Self::Equipment,
            3 => Self::ProcessingError,
            4 => Self::QualityOfService,
            5 => Self::Environmental,
            6 => Self::IntegrityViolation,
            7 => Self::Operational,
            8 => Self::PhysicalViolation,
            9 => Self::SecurityViolation,
            10 => Self::TimeDomain,
            11 => Self::PropertyChange,
            12 => Self::ObjectCreation,
            13 => Self::ObjectDeletion,
            14 => Self::RelationChange,
            15 => Self::StateChange,
            16 => Self::RouteChange,
            17 => Self::ProtectionSwitch,
            18 => Self::ExceedLimit,
            19 => Self::FileTransferStatus,
            20 => Self::BackupStatus,
            21 => Self::Heartbeat,
            _ => return None,
        })
    }
}

/// Alarm record (`Record`), defaults evaluated at construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// `category`
    pub category: Category,
    /// `cleared`
    pub cleared: Cleared,
    /// `clear_category`
    pub clear_category: ClearCategory,
    /// `occur_utc` (ms)
    pub occur_utc: i64,
    /// `occur_time` (ms)
    pub occur_time: i64,
    /// `native_me_dn`
    pub native_me_dn: String,
    /// `origin_system`
    pub origin_system: String,
    /// `origin_system_name`
    pub origin_system_name: String,
    /// `origin_system_type`
    pub origin_system_type: String,
    /// `location`
    pub location: String,
    /// `moi`
    pub moi: String,
    /// `event_type`
    pub event_type: EventType,
    /// `alarm_id`
    pub alarm_id: String,
    /// `alarm_name`
    pub alarm_name: String,
    /// `severity`
    pub severity: Severity,
    /// `probable_cause`
    pub probable_cause: String,
    /// `reason_id`
    pub reason_id: i64,
    /// `service_affected_type`
    pub service_affected_type: ServiceAffectedType,
    /// `additional_information`
    pub additional_information: String,
    /// `instance_id`
    pub instance_id: String,
    /// `p_instance_id`
    pub p_instance_id: String,
}

fn env_or(name: &str, default: &str) -> String {
    env::var(name).unwrap_or_else(|_| default.to_string())
}

impl Default for Record {
    fn default() -> Self {
        let engine_type = env_or("ENGINE_TYPE", "Unknown");
        Self {
            category: Category::Alarm,
            cleared: Cleared::No,
            clear_category: ClearCategory::Auto,
            occur_utc: 0,
            occur_time: 0,
            native_me_dn: env_or("SERVICE_ID", "Unknown"),
            origin_system: engine_type.clone(),
            origin_system_name: engine_type.clone(),
            origin_system_type: engine_type,
            location: String::new(),
            moi: String::new(),
            event_type: EventType::Communication,
            alarm_id: String::new(),
            alarm_name: String::new(),
            severity: Severity::Critical,
            probable_cause: String::new(),
            reason_id: 0,
            service_affected_type: ServiceAffectedType::No,
            additional_information: String::new(),
            instance_id: String::new(),
            p_instance_id: String::new(),
        }
    }
}

/// Current UTC timestamp in milliseconds (`get_utc_time_in_millisec`).
#[must_use]
pub fn get_utc_time_in_millisec() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

impl Record {
    /// `update_time`: set `occur_utc` and `occur_time` to "now".
    pub fn update_time(&mut self) {
        self.update_time_at(get_utc_time_in_millisec());
    }

    /// Deterministic `update_time` for tests.
    pub fn update_time_at(&mut self, millis: i64) {
        self.occur_utc = millis;
        self.occur_time = millis;
    }

    /// `Record.format()` as ordered `(key, JSON value)` pairs.
    #[must_use]
    pub fn format_pairs(&self) -> Vec<(String, serde_json::Value)> {
        let text = |value: &str| serde_json::Value::String(value.to_string());
        let number = |value: i64| serde_json::Value::Number(value.into());
        vec![
            ("category".to_string(), number(self.category.as_i64())),
            ("cleared".to_string(), number(self.cleared.as_i64())),
            (
                "clearCategory".to_string(),
                number(self.clear_category.as_i64()),
            ),
            ("occurUtc".to_string(), number(self.occur_utc)),
            ("occurTime".to_string(), number(self.occur_time)),
            ("nativeMeDn".to_string(), text(&self.native_me_dn)),
            ("originSystem".to_string(), text(&self.origin_system)),
            (
                "originSystemName".to_string(),
                text(&self.origin_system_name),
            ),
            (
                "originSystemType".to_string(),
                text(&self.origin_system_type),
            ),
            ("location".to_string(), text(&self.location)),
            ("moi".to_string(), text(&self.moi)),
            ("eventType".to_string(), number(self.event_type.as_i64())),
            ("alarmId".to_string(), text(&self.alarm_id)),
            ("alarmName".to_string(), text(&self.alarm_name)),
            ("severity".to_string(), number(self.severity.as_i64())),
            ("probableCause".to_string(), text(&self.probable_cause)),
            ("reasonId".to_string(), number(self.reason_id)),
            (
                "serviceAffectedType".to_string(),
                number(self.service_affected_type.as_i64()),
            ),
            (
                "additionalInformation".to_string(),
                text(&format!(
                    "{}, pod id={}",
                    self.additional_information, self.native_me_dn
                )),
            ),
            ("instanceId".to_string(), text(&self.instance_id)),
            ("pInstanceId".to_string(), text(&self.p_instance_id)),
        ]
    }

    /// `Record.format()` as a JSON object string in insertion order.
    #[must_use]
    pub fn format_json(&self) -> String {
        let rendered: Vec<String> = self
            .format_pairs()
            .into_iter()
            .map(|(key, value)| {
                format!(
                    "{}:{}",
                    serde_json::Value::String(key),
                    serde_json::to_string(&value).unwrap_or_default()
                )
            })
            .collect();
        format!("{{{}}}", rendered.join(","))
    }
}

/// `Alarm`: an ALARM record whose `clear()` flips it to CLEAR.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Alarm {
    /// Underlying record.
    pub record: Record,
}

impl Alarm {
    /// `Alarm.clear()`.
    pub fn clear(&mut self) {
        self.record.cleared = Cleared::Yes;
        self.record.category = Category::Clear;
    }
}

/// `Event`: category EVENT with `cleared=YES` by default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Underlying record.
    pub record: Record,
}

impl Default for Event {
    fn default() -> Self {
        Self {
            record: Record {
                category: Category::Event,
                cleared: Cleared::Yes,
                ..Record::default()
            },
        }
    }
}

/// `INSTANCE_EXCEPTION_ALARM_ID`.
pub const INSTANCE_EXCEPTION_ALARM_ID: &str = "0xFC001002";
/// `PRECISION_ISSUE_ALARM_ID`.
pub const PRECISION_ISSUE_ALARM_ID: &str = "0xFC001009";
/// `COORDINATOR_EXCEPTION_ALARM_ID` (default registry entry).
pub const COORDINATOR_EXCEPTION_ALARM_ID: &str = "0xFC001004";
/// `ClusterConnectionAlarm` id.
pub const CLUSTER_CONNECTION_ALARM_ID: &str = "0xFC001006";

/// `InstanceExceptionReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceExceptionReason {
    /// 1
    InstanceException = 1,
}

/// `InstanceExceptionAlarm` builder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceExceptionAlarm;

impl InstanceExceptionAlarm {
    /// Build the record exactly like the Python constructor.
    #[must_use]
    pub fn build(
        instance_id: &str,
        reason: InstanceExceptionReason,
        is_cleared: bool,
        pod_ip: &str,
    ) -> Alarm {
        let location = format!(
            "servicename = controller,inst_type=p_inst_type or d_inst_type,inst_id={instance_id}, service ip={pod_ip}"
        );
        let mut alarm = Alarm {
            record: Record {
                event_type: EventType::StateChange,
                alarm_id: INSTANCE_EXCEPTION_ALARM_ID.to_string(),
                alarm_name: "Model Instance Exception Alarm".to_string(),
                severity: Severity::Critical,
                probable_cause: "1:Hardware and software failures caused instance anomalies"
                    .to_string(),
                service_affected_type: ServiceAffectedType::Yes,
                location: location.clone(),
                moi: location.clone(),
                additional_information: location,
                ..Record::default()
            },
        };
        alarm.record.instance_id = instance_id.to_string();
        alarm.record.reason_id = reason as i64;
        if is_cleared {
            alarm.clear();
        }
        alarm.record.update_time();
        alarm
    }
}

/// `ServerExceptionReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerExceptionReason {
    /// 1
    HeartbeatTimeout = 1,
    /// 2
    EndpointAbnormal = 2,
}

/// `ServerExceptionEvent` builder.
#[must_use]
pub fn server_exception_event(
    reason: ServerExceptionReason,
    endpoint_ip: &str,
    endpoint_ids: &[i64],
) -> Event {
    let ids: Vec<String> = endpoint_ids.iter().map(i64::to_string).collect();
    let location = format!(
        "service name=Controller, endpoint ip={endpoint_ip}, endpoint ids=[{}]",
        ids.join(",")
    );
    let mut event = Event {
        record: Record {
            event_type: EventType::StateChange,
            alarm_id: "0xFC001003".to_string(),
            alarm_name: "Server Exception Alarm".to_string(),
            severity: Severity::Major,
            probable_cause: "1:Heartbeat timeout;2:endpoint abnormal;".to_string(),
            service_affected_type: ServiceAffectedType::Yes,
            location: location.clone(),
            moi: location.clone(),
            additional_information: location,
            ..Event::default().record
        },
    };
    event.record.reason_id = reason as i64;
    event.record.update_time();
    event
}

/// `build_precision_moi` (raise and clear must use the same string).
#[must_use]
pub fn build_precision_moi(p_instance_id: Option<i64>, d_instance_id: i64, pod_ip: &str) -> String {
    let base = format!("service name=Coordinator, service ip={pod_ip}");
    match p_instance_id {
        Some(p_instance_id) => format!("{base}, pId={p_instance_id}, instanceId={d_instance_id}"),
        None => format!("{base}, instanceId={d_instance_id}"),
    }
}

/// `PrecisionIssueAlarm` parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecisionIssueParams {
    /// Prefill instance id (`None` for non-PD).
    pub p_instance_id: Option<i64>,
    /// Decode instance id.
    pub d_instance_id: i64,
    /// Confirmed precision-issue count.
    pub precision_issue_count: i64,
    /// Probe failure count.
    pub probe_failure_count: i64,
    /// Model id.
    pub model_id: String,
    /// Reuse the raise alarm's `moi` for the clear payload.
    pub alarm_moi: Option<String>,
    /// Pod IP; `None` reads `POD_IP` like Python.
    pub pod_ip: Option<String>,
}

impl PrecisionIssueParams {
    /// Build parameters reading `POD_IP` lazily.
    #[must_use]
    pub fn new(
        p_instance_id: Option<i64>,
        d_instance_id: i64,
        precision_issue_count: i64,
        probe_failure_count: i64,
    ) -> Self {
        Self {
            p_instance_id,
            d_instance_id,
            precision_issue_count,
            probe_failure_count,
            model_id: String::new(),
            alarm_moi: None,
            pod_ip: None,
        }
    }

    fn effective_pod_ip(&self) -> String {
        self.pod_ip.clone().unwrap_or_else(|| env_or("POD_IP", ""))
    }
}

/// `build_precision_issue_alarm` (raise).
#[must_use]
pub fn build_precision_issue_alarm(params: &PrecisionIssueParams) -> Alarm {
    let pod_ip = params.effective_pod_ip();
    let location = format!("service name=Coordinator, service ip={pod_ip}");
    let moi = params.alarm_moi.clone().unwrap_or_else(|| {
        build_precision_moi(params.p_instance_id, params.d_instance_id, &pod_ip)
    });
    let native_me_dn = {
        let service_id = env_or("SERVICE_ID", "");
        let service_id = service_id.trim().to_string();
        if !service_id.is_empty() {
            service_id
        } else {
            let sys_id = env_or("sys_id", "");
            let sys_id = sys_id.trim().to_string();
            if !sys_id.is_empty() {
                sys_id
            } else {
                params.model_id.trim().to_string()
            }
        }
    };
    let mut alarm = Alarm {
        record: Record {
            event_type: EventType::ProcessingError,
            alarm_id: PRECISION_ISSUE_ALARM_ID.to_string(),
            alarm_name: "Precision Anomaly Alarm".to_string(),
            severity: Severity::Major,
            probable_cause: "1:Repeated token-level precision issues detected by sampling"
                .to_string(),
            service_affected_type: ServiceAffectedType::Yes,
            location,
            moi,
            native_me_dn,
            ..Record::default()
        },
    };
    alarm.record.instance_id = params.d_instance_id.to_string();
    alarm.record.p_instance_id = params
        .p_instance_id
        .map(|value| value.to_string())
        .unwrap_or_default();
    alarm.record.additional_information = format!(
        "precision_issue_count={}, probe_failure_count={}, p_instance_id={}, d_instance_id={}",
        params.precision_issue_count,
        params.probe_failure_count,
        alarm.record.p_instance_id,
        params.d_instance_id
    );
    alarm.record.update_time();
    alarm
}

/// `build_precision_issue_clear_alarm`: reuse the raise alarm's `moi`.
#[must_use]
pub fn build_precision_issue_clear_alarm(params: &PrecisionIssueParams) -> Alarm {
    let mut alarm = build_precision_issue_alarm(params);
    alarm.clear();
    alarm.record.update_time();
    alarm
}

/// `_ALARM_ID_TO_CLS` categories for the deserializer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    /// ALARM/CLEAR with a known id.
    Alarm,
    /// EVENT.
    Event,
    /// Plain `Record`.
    Record,
}

/// Restore a wire payload to a `Record` (Python `deserialize_incoming_record`).
///
/// Defaults are applied first (like `model_construct`), then fields present in
/// the payload override them.
#[must_use]
pub fn deserialize_incoming_record(body: &serde_json::Value) -> (Record, RecordKind) {
    let category = body
        .get("category")
        .and_then(serde_json::Value::as_i64)
        .and_then(Category::from_i64);
    let kind = match category {
        Some(Category::Event) => RecordKind::Event,
        Some(Category::Alarm | Category::Clear) => RecordKind::Alarm,
        _ => RecordKind::Record,
    };
    let mut record = match kind {
        RecordKind::Event => Event::default().record,
        RecordKind::Alarm => {
            let alarm_id = body
                .get("alarm_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let mut alarm = Alarm::default();
            match alarm_id {
                INSTANCE_EXCEPTION_ALARM_ID => {
                    alarm.record.alarm_id = INSTANCE_EXCEPTION_ALARM_ID.to_string();
                }
                PRECISION_ISSUE_ALARM_ID => {
                    alarm.record.alarm_id = PRECISION_ISSUE_ALARM_ID.to_string();
                }
                COORDINATOR_EXCEPTION_ALARM_ID => {
                    alarm.record.alarm_id = COORDINATOR_EXCEPTION_ALARM_ID.to_string();
                }
                CLUSTER_CONNECTION_ALARM_ID => {
                    alarm.record.alarm_id = CLUSTER_CONNECTION_ALARM_ID.to_string();
                }
                _ => {}
            }
            alarm.record
        }
        RecordKind::Record => Record::default(),
    };
    let string_field = |name: &str| {
        body.get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let number_field = |name: &str| body.get(name).and_then(serde_json::Value::as_i64);
    if let Some(value) = number_field("category").and_then(Category::from_i64) {
        record.category = value;
    }
    if let Some(value) = number_field("cleared").and_then(Cleared::from_i64) {
        record.cleared = value;
    }
    if let Some(value) = number_field("clear_category") {
        record.clear_category = if value == 2 {
            ClearCategory::Manual
        } else {
            ClearCategory::Auto
        };
    }
    if let Some(value) = number_field("occur_utc") {
        record.occur_utc = value;
    }
    if let Some(value) = number_field("occur_time") {
        record.occur_time = value;
    }
    if let Some(value) = number_field("event_type").and_then(EventType::from_i64) {
        record.event_type = value;
    }
    if let Some(value) = number_field("severity").and_then(Severity::from_i64) {
        record.severity = value;
    }
    if let Some(value) = number_field("reason_id") {
        record.reason_id = value;
    }
    if let Some(value) = number_field("service_affected_type") {
        record.service_affected_type = if value == 1 {
            ServiceAffectedType::Yes
        } else {
            ServiceAffectedType::No
        };
    }
    for (name, target) in [
        ("native_me_dn", &mut record.native_me_dn),
        ("origin_system", &mut record.origin_system),
        ("origin_system_name", &mut record.origin_system_name),
        ("origin_system_type", &mut record.origin_system_type),
        ("location", &mut record.location),
        ("moi", &mut record.moi),
        ("alarm_id", &mut record.alarm_id),
        ("alarm_name", &mut record.alarm_name),
        ("probable_cause", &mut record.probable_cause),
        ("additional_information", &mut record.additional_information),
        ("instance_id", &mut record.instance_id),
        ("p_instance_id", &mut record.p_instance_id),
    ] {
        if let Some(value) = string_field(name) {
            *target = value;
        }
    }
    (record, kind)
}

/// Reporter receiving formatted records (controller OM endpoint in p8).
pub trait RecordReporter: Send + Sync {
    /// Forward one record.
    fn report(&self, record: &Record);
}

/// `AlarmSink` implementation: convert [`AlarmEvent`] to a `Record`.
pub struct RecordAlarmSink<R: RecordReporter> {
    reporter: R,
}

impl<R: RecordReporter> RecordAlarmSink<R> {
    /// Wrap a reporter.
    #[must_use]
    pub fn new(reporter: R) -> Self {
        Self { reporter }
    }
}

impl<R: RecordReporter> AlarmSink for RecordAlarmSink<R> {
    fn emit(&self, event: AlarmEvent) {
        let mut record = Record {
            alarm_id: event.name,
            severity: Severity::from_label(&event.level).unwrap_or(Severity::Critical),
            additional_information: event.detail,
            ..Record::default()
        };
        record.update_time();
        self.reporter.report(&record);
    }
}
