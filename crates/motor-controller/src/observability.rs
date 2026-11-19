// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Controller observability (`controller/observability/**`).
//!
//! The frozen part is the alarm store semantics:
//!
//! * generic records append to every source bucket;
//! * a precision alarm is appended once while active (`moi`, else
//!   `alarm_id:p_instance_id:instance_id` is the dedupe key) and removed on
//!   the matching CLEAR;
//! * an instance/coordinator exception alarm is deduped per
//!   `alarm_id_instance_id` and removed by the matching CLEAR;
//! * `get_alarms(source_id)` drains the bucket (the next call returns empty).
//!
//! Wire values are the Python `Record.format()` camelCase keys.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// `PrecisionIssueAlarm.ALARM_ID`.
pub const PRECISION_ISSUE_ALARM_ID: &str = "0xFC001009";
/// `InstanceExceptionAlarm.ALARM_ID`.
pub const INSTANCE_EXCEPTION_ALARM_ID: &str = "0xFC001002";
/// `CoordinatorExceptionAlarm.ALARM_ID`.
pub const COORDINATOR_EXCEPTION_ALARM_ID: &str = "0xFC001004";
/// `Category.ALARM`.
pub const CATEGORY_ALARM: i64 = 1;
/// `Category.CLEAR`.
pub const CATEGORY_CLEAR: i64 = 2;
/// `Cleared.NO`.
pub const CLEARED_NO: i64 = 0;
/// `Cleared.YES`.
pub const CLEARED_YES: i64 = 1;

/// One alarm/event record (`motor/common/alarm/record.py`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AlarmRecord {
    /// `Category` integer.
    #[serde(default)]
    pub category: i64,
    /// `Cleared` integer.
    #[serde(default)]
    pub cleared: i64,
    /// `ClearCategory` integer.
    #[serde(default = "default_clear_category")]
    pub clear_category: i64,
    /// UTC milliseconds.
    #[serde(default)]
    pub occur_utc: i64,
    /// Local milliseconds.
    #[serde(default)]
    pub occur_time: i64,
    /// `SERVICE_ID` (pod id).
    #[serde(default)]
    pub native_me_dn: String,
    /// `ENGINE_TYPE`.
    #[serde(default)]
    pub origin_system: String,
    /// `ENGINE_TYPE`.
    #[serde(default)]
    pub origin_system_name: String,
    /// `ENGINE_TYPE`.
    #[serde(default)]
    pub origin_system_type: String,
    /// Location text.
    #[serde(default)]
    pub location: String,
    /// Managed object instance.
    #[serde(default)]
    pub moi: String,
    /// `EventType` integer.
    #[serde(default = "default_event_type")]
    pub event_type: i64,
    /// Alarm identifier (`0xFC...`).
    #[serde(default)]
    pub alarm_id: String,
    /// Human-readable alarm name.
    #[serde(default)]
    pub alarm_name: String,
    /// `Severity` integer.
    #[serde(default = "default_severity")]
    pub severity: i64,
    /// Probable cause text.
    #[serde(default)]
    pub probable_cause: String,
    /// Reason identifier.
    #[serde(default)]
    pub reason_id: i64,
    /// `ServiceAffectedType` integer.
    #[serde(default)]
    pub service_affected_type: i64,
    /// Free-form additional information.
    #[serde(default)]
    pub additional_information: String,
    /// D (or generic) instance id, stored as text on the wire.
    #[serde(default, deserialize_with = "de_opt_text")]
    pub instance_id: String,
    /// P instance id, stored as text on the wire.
    #[serde(default, deserialize_with = "de_opt_text")]
    pub p_instance_id: String,
}

const fn default_clear_category() -> i64 {
    1
}

const fn default_event_type() -> i64 {
    1
}

const fn default_severity() -> i64 {
    1
}

fn de_opt_text<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::String(text)) => text,
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    })
}

impl AlarmRecord {
    /// `Alarm.clear()`: cleared=YES, category=CLEAR.
    pub fn clear(&mut self) {
        self.cleared = CLEARED_YES;
        self.category = CATEGORY_CLEAR;
    }

    /// `Record.format()` → camelCase JSON.
    #[must_use]
    pub fn format(&self) -> Value {
        json!({
            "category": self.category,
            "cleared": self.cleared,
            "clearCategory": self.clear_category,
            "occurUtc": self.occur_utc,
            "occurTime": self.occur_time,
            "nativeMeDn": self.native_me_dn,
            "originSystem": self.origin_system,
            "originSystemName": self.origin_system_name,
            "originSystemType": self.origin_system_type,
            "location": self.location,
            "moi": self.moi,
            "eventType": self.event_type,
            "alarmId": self.alarm_id,
            "alarmName": self.alarm_name,
            "severity": self.severity,
            "probableCause": self.probable_cause,
            "reasonId": self.reason_id,
            "serviceAffectedType": self.service_affected_type,
            "additionalInformation": format!(
                "{}, pod id={}",
                self.additional_information, self.native_me_dn
            ),
            "instanceId": self.instance_id,
            "pInstanceId": self.p_instance_id,
        })
    }

    /// Parse a wire record (`deserialize_incoming_record`); unknown keys are
    /// ignored, matching the pydantic `_construct_model` helper.
    ///
    /// # Errors
    /// Returns the serde error when a known field has the wrong type.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())
    }

    /// `int(record.instance_id)`, `None` when empty or non-numeric.
    #[must_use]
    pub fn d_instance_id(&self) -> Option<i64> {
        parse_optional_id(&self.instance_id)
    }

    /// `int(record.p_instance_id)`, `None` when empty or non-numeric.
    #[must_use]
    pub fn p_instance_id(&self) -> Option<i64> {
        parse_optional_id(&self.p_instance_id)
    }

    /// True for an uncleared precision ALARM.
    #[must_use]
    pub fn is_precision_raise(&self) -> bool {
        self.alarm_id == PRECISION_ISSUE_ALARM_ID
            && self.category == CATEGORY_ALARM
            && self.cleared == CLEARED_NO
    }
}

fn parse_optional_id(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<i64>().ok()
}

/// `AlarmStore` (per-source bucket + precision/exception dedupe maps).
#[derive(Debug, Clone)]
pub struct AlarmStore {
    alarms: BTreeMap<String, Vec<AlarmRecord>>,
    recoverable_alarms: BTreeMap<String, AlarmRecord>,
    active_precision_alarms: BTreeMap<String, AlarmRecord>,
}

impl Default for AlarmStore {
    fn default() -> Self {
        Self::with_sources(vec![north_platform()])
    }
}

fn north_platform() -> String {
    std::env::var("NORTH_PLATFORM")
        .unwrap_or_default()
        .trim()
        .to_string()
}

impl AlarmStore {
    /// Build a store with explicit source buckets (the Python store always
    /// seeds exactly one bucket, `NORTH_PLATFORM`).
    #[must_use]
    pub fn with_sources(sources: Vec<String>) -> Self {
        let mut alarms = BTreeMap::new();
        for source in sources {
            alarms.entry(source).or_insert_with(Vec::new);
        }
        Self {
            alarms,
            recoverable_alarms: BTreeMap::new(),
            active_precision_alarms: BTreeMap::new(),
        }
    }

    /// Configured source buckets (diagnostics).
    #[must_use]
    pub fn sources(&self) -> Vec<&String> {
        self.alarms.keys().collect()
    }

    /// `add_alarm`.
    pub fn add_alarm(&mut self, record: AlarmRecord) -> bool {
        self.add_alarms(vec![record])
    }

    /// `add_alarms`: always returns true unless a record is malformed.
    pub fn add_alarms(&mut self, records: Vec<AlarmRecord>) -> bool {
        for record in records {
            if record.alarm_id == PRECISION_ISSUE_ALARM_ID {
                self.handle_precision_issue_alarm(record);
            } else if record.alarm_id == INSTANCE_EXCEPTION_ALARM_ID
                || record.alarm_id == COORDINATOR_EXCEPTION_ALARM_ID
            {
                self.handle_instance_exception_alarm(record);
            } else {
                for bucket in self.alarms.values_mut() {
                    bucket.push(record.clone());
                }
            }
        }
        true
    }

    /// Drain the bucket for `source_id` and return its formatted records.
    #[must_use]
    pub fn get_alarms(&mut self, source_id: &str) -> Vec<Vec<Value>> {
        let Some(bucket) = self.alarms.get_mut(source_id) else {
            return Vec::new();
        };
        let formatted: Vec<Value> = bucket.iter().map(AlarmRecord::format).collect();
        bucket.clear();
        if formatted.is_empty() {
            Vec::new()
        } else {
            vec![formatted]
        }
    }

    /// `find_active_precision_alarm`.
    #[must_use]
    pub fn find_active_precision_alarm(
        &self,
        p_instance_id: Option<i64>,
        d_instance_id: i64,
    ) -> Option<&AlarmRecord> {
        self.active_precision_alarms.values().find(|record| {
            if record.d_instance_id() != Some(d_instance_id) {
                return false;
            }
            match (p_instance_id, record.p_instance_id()) {
                (None, None) => true,
                (None, Some(p)) => p <= 0,
                (Some(expected), Some(p)) => expected == p,
                (Some(_), None) => false,
            }
        })
    }

    fn precision_alarm_key(record: &AlarmRecord) -> String {
        if !record.moi.is_empty() {
            return record.moi.clone();
        }
        format!(
            "{}:{}:{}",
            record.alarm_id, record.p_instance_id, record.instance_id
        )
    }

    fn handle_precision_issue_alarm(&mut self, record: AlarmRecord) {
        let key = Self::precision_alarm_key(&record);
        if record.cleared == CLEARED_NO && record.category == CATEGORY_ALARM {
            if !self.active_precision_alarms.contains_key(&key) {
                for bucket in self.alarms.values_mut() {
                    bucket.push(record.clone());
                }
                self.active_precision_alarms.insert(key, record);
            }
            return;
        }
        if record.cleared == CLEARED_YES || record.category == CATEGORY_CLEAR {
            for bucket in self.alarms.values_mut() {
                bucket.push(record.clone());
            }
            self.active_precision_alarms.remove(&key);
            return;
        }
        for bucket in self.alarms.values_mut() {
            bucket.push(record.clone());
        }
    }

    fn handle_instance_exception_alarm(&mut self, record: AlarmRecord) {
        let key = format!("{}_{}", record.alarm_id, record.instance_id);
        if record.cleared == CLEARED_NO && !self.recoverable_alarms.contains_key(&key) {
            for bucket in self.alarms.values_mut() {
                bucket.push(record.clone());
            }
            self.recoverable_alarms.insert(key.clone(), record.clone());
        }
        if record.cleared == CLEARED_YES && self.recoverable_alarms.contains_key(&key) {
            for bucket in self.alarms.values_mut() {
                bucket.push(record.clone());
            }
            self.recoverable_alarms.remove(&key);
        }
    }
}

/// Controller observability facade: alarm store plus metrics proxy.
#[derive(Default)]
pub struct Observability {
    /// Per-source alarm store.
    pub alarm_store: AlarmStore,
    /// Metrics provider (Coordinator proxy); `None` returns an empty string.
    pub metrics: Option<Box<dyn MetricsProvider>>,
}

/// Metrics text provider (`CoordinatorApiClient.get_metrics`).
pub trait MetricsProvider: Send + Sync {
    /// Prometheus text for one metrics type/role.
    fn get_metrics(&self, metrics_type: &str, role: Option<&str>) -> Option<String>;
}

impl Observability {
    /// `add_alarm`.
    pub fn add_alarm(&mut self, record: AlarmRecord) -> bool {
        self.add_alarms(vec![record])
    }

    /// `add_alarms`.
    pub fn add_alarms(&mut self, records: Vec<AlarmRecord>) -> bool {
        self.alarm_store.add_alarms(records)
    }

    /// `get_alarms`.
    #[must_use]
    pub fn get_alarms(&mut self, source_id: &str) -> Vec<Vec<Value>> {
        self.alarm_store.get_alarms(source_id)
    }

    /// `get_metrics`: empty string when the Coordinator is unreachable.
    #[must_use]
    pub fn get_metrics(&self, metrics_type: &str, role: Option<&str>) -> String {
        self.metrics
            .as_ref()
            .and_then(|provider| provider.get_metrics(metrics_type, role))
            .unwrap_or_default()
    }
}

/// Inventory payload builder (`inventory_collector.collect_inventory`).
///
/// The collector reads cluster facts from Kubernetes; the portable part is the
/// `inventories` shape and the per-instance rows, which is what the contract
/// asserts. Cluster-side values are `null` unless supplied by a port.
#[must_use]
pub fn inventory_response(instances: &[InventoryInstance], extra: Map<String, Value>) -> Value {
    let mut prefill = Vec::new();
    let mut decode = Vec::new();
    let mut hybrid = Vec::new();
    let mut server_ips: Vec<String> = Vec::new();
    for instance in instances {
        server_ips.extend(instance.server_ips.clone());
        let row = instance.to_value();
        match instance.role.as_str() {
            "prefill" => prefill.push(row),
            "decode" => decode.push(row),
            _ => hybrid.push(row),
        }
    }
    let mut inventories = Map::new();
    inventories.insert("DInstanceList".to_string(), Value::Array(decode));
    inventories.insert("PInstanceList".to_string(), Value::Array(prefill));
    inventories.insert("DPGroupList".to_string(), Value::Array(Vec::new()));
    inventories.insert("PDHybridList".to_string(), Value::Array(hybrid));
    inventories.insert("backupServerList".to_string(), Value::Null);
    inventories.insert("expertList".to_string(), Value::Null);
    inventories.insert(
        "serverIpList".to_string(),
        Value::Array(server_ips.into_iter().map(Value::String).collect()),
    );
    inventories.insert("serverOfCoordinator".to_string(), Value::Null);
    inventories.insert("serverOfManagerMaster".to_string(), Value::Null);
    inventories.insert("serverOfManagerSlave".to_string(), Value::Null);
    for (key, value) in extra {
        inventories.insert(key, value);
    }
    let model_name = instances
        .first()
        .map(|instance| instance.model_name.clone())
        .unwrap_or_default();
    json!({
        "inventories": Value::Object(inventories),
        "created": Value::Null,
        "inferenceFrameworkType": "motor-",
        "modelID": "",
        "modelName": model_name,
        "modelState": Value::Null,
        "modelType": model_name,
        "timestamp": 0,
    })
}

/// One inventory row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InventoryInstance {
    /// Instance id.
    pub instance_id: i64,
    /// Job name.
    pub job_name: String,
    /// Model name.
    pub model_name: String,
    /// Role literal.
    pub role: String,
    /// Status literal.
    pub status: String,
    /// Pod IPs.
    pub server_ips: Vec<String>,
    /// Data-parallel rank ids.
    pub dp_group: Vec<i64>,
}

impl InventoryInstance {
    fn to_value(&self) -> Value {
        json!({
            "instance_id": self.instance_id,
            "job_name": self.job_name,
            "model_name": self.model_name,
            "role": self.role,
            "status": self.status,
            "server_ips": self.server_ips,
            "dp_group": self.dp_group,
        })
    }
}
