# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Tests for the EPD coordinator configuration section."""

import json

from motor.config.coordinator import CoordinatorConfig, EpdConfig


def test_epd_config_defaults_to_disabled() -> None:
    config = CoordinatorConfig()
    assert isinstance(config.epd_config, EpdConfig)
    assert config.epd_config.enabled is False
    assert config.epd_config.strict is False
    assert config.epd_config.meta_codec == "json"
    assert config.epd_config.consumer_ec_port == 19019
    assert config.epd_config.p_dp_size == 0
    assert config.epd_config.p_tp_size == 0


def test_epd_config_is_loaded_from_user_config(tmp_path) -> None:
    user_config = {
        "motor_coordinator_config": {
            "epd_config": {
                "enabled": True,
                "strict": True,
                "consumer_zmq": "tcp://10.0.0.5:19019",
                "consumer_ec_ip": "10.0.0.5",
                "consumer_ec_port": 19020,
                "p_dp_size": 4,
                "p_tp_size": 4,
                "max_images": 6,
                "encode_timeout_s": 12,
                "meta_codec": "base64-tensor",
            }
        }
    }
    path = tmp_path / "user_config.json"
    path.write_text(json.dumps(user_config), encoding="utf-8")

    config = CoordinatorConfig.from_json(str(path))

    assert config.epd_config.enabled is True
    assert config.epd_config.strict is True
    assert config.epd_config.consumer_zmq == "tcp://10.0.0.5:19019"
    assert config.epd_config.consumer_ec_ip == "10.0.0.5"
    assert config.epd_config.consumer_ec_port == 19020
    assert config.epd_config.p_dp_size == 4
    assert config.epd_config.p_tp_size == 4
    assert config.epd_config.max_images == 6
    assert config.epd_config.encode_timeout_s == 12
    assert config.epd_config.meta_codec == "base64-tensor"


def test_shipped_epd_templates_parse() -> None:
    """The A5 DT template must load with explicit EPD rank mapping."""
    from pathlib import Path

    for hardware in ("A5-DT-Pod",):
        path = Path("model_configs/vllm/models/deepseek_v4.1_flash") / hardware / "user_config.json"
        config = CoordinatorConfig.from_json(str(path))
        assert config.epd_config.enabled is True, hardware
        assert config.epd_config.p_dp_size >= 1, hardware
        assert config.epd_config.p_tp_size >= 1, hardware
        assert (
            config.epd_config.consumer_zmq or config.epd_config.consumer_ec_ip or config.epd_config.consumer_ec_ips
        ), hardware
