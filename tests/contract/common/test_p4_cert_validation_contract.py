# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p4 contract leg: every frozen certificate outcome is what Python returns."""

from __future__ import annotations

import json
from pathlib import Path

from motor.common.http.cert_util import CertValidationUtil

FIXTURES = Path(__file__).resolve().parents[3] / "fixtures" / "p4"


def _run(case: dict) -> bool:
    certs = FIXTURES / "certs"
    check = case["check"]
    if check == "ca":
        return CertValidationUtil.validate_ca_certs(str(FIXTURES / case["path"]))
    if check == "cert_key":
        ca = case.get("ca")
        return CertValidationUtil.validate_cert_and_key(
            str(FIXTURES / case["cert"]),
            str(FIXTURES / case["key"]),
            None,
            str(FIXTURES / ca) if ca else None,
        )
    if check == "revoke_list":
        return CertValidationUtil.validate_revoke_list(str(FIXTURES / case["path"]))
    if check == "ca_crl":
        return CertValidationUtil.validate_ca_crl(
            str(FIXTURES / case["ca"]), str(FIXTURES / case["crl"])
        )
    raise AssertionError(f"unknown check {check}")


def test_certificate_corpus_matches_python() -> None:
    payload = json.loads((FIXTURES / "cert_validation_cases.json").read_text(encoding="utf-8"))
    assert len(payload["cases"]) >= 14
    for case in payload["cases"]:
        assert _run(case) is case["expected_passed"], case["id"]


def test_corpus_files_exist() -> None:
    certs = FIXTURES / "certs"
    for name in (
        "ca.crt",
        "ca_other.crt",
        "server.crt",
        "weak.crt",
        "expired.crt",
        "not_yet_valid.crt",
        "ecdsa.crt",
        "crl.pem",
        "crl_other.pem",
        "keys/server.key",
        "keys/other.key",
        "keys/weak.key",
        "keys/ecdsa.key",
    ):
        assert (certs / name).is_file(), name
