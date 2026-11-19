# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p4 contract leg: PBKDF2 key-encryption corpus matches the Python reference."""

from __future__ import annotations

import json
from pathlib import Path

from motor.common.http.key_encryption import PBKDF2KeyEncryption

FIXTURES = Path(__file__).resolve().parents[3] / "fixtures" / "p4"


def test_key_encryption_corpus_matches_python() -> None:
    payload = json.loads((FIXTURES / "key_encryption_cases.json").read_text(encoding="utf-8"))
    assert len(payload["cases"]) >= 8
    verifier = PBKDF2KeyEncryption()
    for case in payload["cases"]:
        if case["plain"] == "":
            try:
                PBKDF2KeyEncryption.encrypt_key(
                    case["plain"], salt=case["salt"], iterations=case["iterations"]
                )
            except ValueError as exc:
                assert str(exc) == case["expected_error"]
            else:  # pragma: no cover - the corpus guarantees a ValueError
                raise AssertionError(f"{case['id']}: expected ValueError")
            continue
        encrypted = PBKDF2KeyEncryption.encrypt_key(
            case["plain"], salt=case["salt"], iterations=case["iterations"]
        )
        assert encrypted == case["expected_encrypted"], case["id"]
        assert verifier.verify_key(case["plain"], encrypted), case["id"]
        assert not verifier.verify_key(case["verify_wrong_plain"], encrypted), case["id"]


def test_malformed_records_do_not_verify() -> None:
    payload = json.loads((FIXTURES / "key_encryption_cases.json").read_text(encoding="utf-8"))
    verifier = PBKDF2KeyEncryption()
    for record in payload["malformed"]:
        assert not verifier.verify_key("any-key", record), record
