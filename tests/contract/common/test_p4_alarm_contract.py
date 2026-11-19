# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FITNESS FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p4 contract leg: alarm payload shape and the deserializer dispatch."""

from __future__ import annotations

from motor.common.alarm.deserialize import deserialize_incoming_record
from motor.common.alarm.enums import Category, Cleared, Severity
from motor.common.alarm.instance_exception_alarm import InstanceExceptionAlarm, InstanceExceptionReason
from motor.common.alarm.precision_issue_alarm import (
    build_precision_issue_alarm,
    build_precision_issue_clear_alarm,
    build_precision_moi,
)
from motor.common.alarm.server_exception_event import ServerExceptionEvent, ServerExceptionReason


def test_instance_exception_alarm_shape(monkeypatch) -> None:
    monkeypatch.setenv("POD_IP", "10.0.0.8")
    monkeypatch.setenv("SERVICE_ID", "pod-1")
    monkeypatch.setenv("ENGINE_TYPE", "vllm")
    alarm = InstanceExceptionAlarm("inst-1", InstanceExceptionReason.INSTANCE_EXCEPTION)
    assert alarm.alarm_id == "0xFC001002"
    assert alarm.alarm_name == "Model Instance Exception Alarm"
    assert alarm.severity == Severity.CRITICAL
    assert alarm.category == Category.ALARM
    assert alarm.cleared == Cleared.NO
    location = (
        "servicename = controller,inst_type=p_inst_type or d_inst_type,"
        "inst_id=inst-1, service ip=10.0.0.8"
    )
    assert alarm.location == location
    assert alarm.moi == location
    assert alarm.additional_information == location
    formatted = alarm.format()
    assert list(formatted) == [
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
    assert formatted["additionalInformation"].endswith(", pod id=pod-1")


def test_precision_moi_is_shared_between_raise_and_clear(monkeypatch) -> None:
    monkeypatch.setenv("POD_IP", "10.0.0.9")
    monkeypatch.setenv("SERVICE_ID", "")
    monkeypatch.delenv("sys_id", raising=False)
    raised = build_precision_issue_alarm(
        p_instance_id=11,
        d_instance_id=22,
        precision_issue_count=5,
        probe_failure_count=2,
        model_id="model-a",
    )
    assert raised["moi"] == build_precision_moi(
        p_instance_id=11, d_instance_id=22, pod_ip="10.0.0.9"
    )
    cleared = build_precision_issue_clear_alarm(
        p_instance_id=11,
        d_instance_id=22,
        alarm_moi=raised["moi"],
    )
    assert cleared["moi"] == raised["moi"]
    assert cleared["category"] == Category.CLEAR.value
    assert cleared["cleared"] == Cleared.YES.value
    assert raised["alarm_id"] == "0xFC001009"


def test_server_exception_event_and_deserializer(monkeypatch) -> None:
    monkeypatch.setenv("POD_IP", "10.0.0.7")
    event = ServerExceptionEvent(ServerExceptionReason.HEARTBEAT_TIMEOUT, "10.0.0.7", [3, 4])
    assert event.category == Category.EVENT
    assert event.cleared == Cleared.YES
    assert event.location == (
        "service name=Controller, endpoint ip=10.0.0.7, endpoint ids=[3,4]"
    )
    restored = deserialize_incoming_record(event.model_dump(mode="json"))
    # EVENT payloads deserialize to `Event` (category dispatch has no
    # per-alarm subclass lookup for events).
    from motor.common.alarm.event import Event

    assert isinstance(restored, Event)
    assert restored.alarm_id == "0xFC001003"
    assert restored.severity == Severity.MAJOR
    assert restored.cleared == Cleared.YES

    alarm = InstanceExceptionAlarm("inst-9", InstanceExceptionReason.INSTANCE_EXCEPTION)
    restored_alarm = deserialize_incoming_record(alarm.model_dump(mode="json"))
    assert restored_alarm.instance_id == "inst-9"
    assert restored_alarm.category == Category.ALARM
