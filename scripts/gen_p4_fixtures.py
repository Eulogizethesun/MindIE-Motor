#!/usr/bin/env python3
# -*- coding: utf-8 -*-
# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Dev-only generator for the p4 batch B fixtures.

It reads the frozen inputs under ``fixtures/p4`` (the fixed test keys), uses
the **frozen Python reference** implementations to compute the expected values
(``PersistentState.calculate_checksum`` / ``str(list(items))``, PBKDF2 key
encryption and ``CertValidationUtil``) and rewrites the three golden JSON
files. It is not a gate: the Rust tests and the Python contract leg read its
output.

Usage::

    python -I scripts/gen_p4_fixtures.py --fixtures fixtures/p4

Requires the same Python packages as the reference tree (pyOpenSSL,
cryptography) for the certificate cases.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from motor.common.http.key_encryption import PBKDF2KeyEncryption  # noqa: E402
from motor.common.etcd.persistent_state import PersistentState  # noqa: E402

FIXED_MTIME = "2024-01-01T00:00:00Z"


def _float_literals() -> list[float]:
    values = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        0.1,
        0.1 + 0.2,
        1e-4,
        1e-5,
        1e-6,
        1e15,
        1e16,
        1e17,
        1e20,
        1e300,
        1.2345678901234567,
        12345678901234567.0,
        3.141592653589793,
        2.718281828459045,
        float("inf"),
        float("-inf"),
        float("nan"),
    ]
    rng = random.Random(42)
    extra = [round(rng.uniform(-1e6, 1e6), 6) for _ in range(40)]
    return values + extra


def build_etcd_cases() -> dict:
    rng = random.Random(20261116)
    data_variants: list[dict] = [
        {},
        {"a": 1},
        {"a": 1, "b": True, "c": None, "d": 1.5},
        {"nested": {"x": [1, 2, {"y": "z"}]}, "flag": False},
        {"text": "plain"},
        {"text": "quote's"},
        {"text": "double\"quote"},
        {"text": "back\\slash"},
        {"text": "line\nbreak\ttab\rreturn"},
        {"text": "控制字符\x01\x7f"},
        {"text": "中文/emoji \U0001f600"},
        {"big": 123456789012345678901234567890},
        {"negative": -42, "zero": 0},
        {"floats": [0.1, 1e-5, 1e16, -0.0, 12345678901234567.0]},
        {"mixed": ["s", 1, 2.5, True, None, {"k": "v"}]},
        {"k1": "v1", "k2": "v2", "k3": "v3"},
        {"u": "中文", "ascii": "abc"},
        {"items": [{"id": i, "score": i / 7.0} for i in range(5)]},
    ]
    for _ in range(190):
        length = rng.randint(1, 5)
        data = {}
        for index in range(length):
            key = rng.choice(["alpha", "beta", "gamma", "delta", "epsilon", "zeta"]) + str(index)
            kind = rng.randint(0, 5)
            if kind == 0:
                data[key] = rng.randint(-1000, 1000)
            elif kind == 1:
                data[key] = rng.choice([True, False, None])
            elif kind == 2:
                data[key] = round(rng.uniform(-1e5, 1e5), 5)
            elif kind == 3:
                data[key] = "".join(rng.choice("abcXYZ'\"\\\n\t 中") for _ in range(rng.randint(0, 8)))
            elif kind == 4:
                data[key] = [rng.randint(-10, 10) for _ in range(rng.randint(0, 4))]
            else:
                data[key] = {"inner": rng.randint(0, 9), "flag": rng.choice([True, False])}
        data_variants.append(data)

    cases = []
    for index, data in enumerate(data_variants):
        version = rng.randint(0, 10_000)
        timestamp = round(rng.uniform(1_600_000_000, 1_800_000_000), 6)
        state = PersistentState(
            data=data, version=version, timestamp=timestamp, checksum=""
        )
        checksum = state.calculate_checksum()
        cases.append(
            {
                "id": f"case-{index:03d}",
                "data": data,
                "version": version,
                "timestamp": timestamp,
                "expected_items_repr": str(list(data.items())),
                "expected_timestamp_repr": str(timestamp),
                "expected_checksum": checksum,
            }
        )

    float_cases = []
    for value in _float_literals():
        float_cases.append({"python_repr": repr(value), "literal": _float_literal(value)})
    return {"cases": cases, "float_cases": float_cases}


def _float_literal(value: float) -> str:
    if value != value:
        return "nan"
    if value == float("inf"):
        return "inf"
    if value == float("-inf"):
        return "-inf"
    return repr(value)


def build_key_encryption_cases() -> dict:
    pairs = [
        ("correct horse battery staple", "0123456789abcdef", 100000),
        ("k", "salt", 1000),
        ("api-key-with-'quotes'", "deadbeefdeadbeef", 5000),
        ("中文key", "cafebabecafebabe", 2048),
        ("", "0123456789abcdef", 1000),
        ("a" * 64, "0011223344556677", 4096),
        ("p@ssw0rd!#$%", "ffffffffffffffff", 10000),
        ("key-with-space ", "   salted   ", 3000),
    ]
    cases = []
    for index, (plain, salt, iterations) in enumerate(pairs):
        try:
            encrypted = PBKDF2KeyEncryption.encrypt_key(
                plain, salt=salt, iterations=iterations
            )
            error = None
        except ValueError as exc:
            encrypted = None
            error = str(exc)
        cases.append(
            {
                "id": f"key-{index:02d}",
                "plain": plain,
                "salt": salt,
                "iterations": iterations,
                "expected_encrypted": encrypted,
                "expected_error": error,
                "verify_true": plain != "" and encrypted is not None,
                "verify_wrong_plain": "definitely-not-the-key",
            }
        )
    malformed = [
        "",
        "onlysalt",
        "salt:not-a-number:deadbeef",
        "salt:100",
        "salt:100:short",
        ":100:deadbeef",
    ]
    return {"cases": cases, "malformed": malformed}


def build_certificates(fixtures: Path) -> None:
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

    certs = fixtures / "certs"
    keys = certs / "keys"
    certs.mkdir(parents=True, exist_ok=True)
    keys.mkdir(parents=True, exist_ok=True)

    def load_key(name: str):
        data = (keys / f"{name}.key").read_bytes()
        return serialization.load_pem_private_key(data, password=None)

    def key_pem(name: str) -> bytes:
        return (keys / f"{name}.key").read_bytes()

    def name(common_name: str) -> x509.Name:
        return x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, common_name)])

    not_before = datetime.datetime(2020, 1, 1, tzinfo=datetime.timezone.utc)
    not_after = datetime.datetime(2040, 1, 1, tzinfo=datetime.timezone.utc)

    def pem(cert: x509.Certificate) -> bytes:
        return cert.public_bytes(serialization.Encoding.PEM)

    def build_ca(key_name: str, common_name: str, serial: int) -> x509.Certificate:
        key = load_key(key_name)
        subject = name(common_name)
        cert = (
            x509.CertificateBuilder()
            .subject_name(subject)
            .issuer_name(subject)
            .public_key(key.public_key())
            .serial_number(serial)
            .not_valid_before(not_before)
            .not_valid_after(not_after)
            .add_extension(x509.BasicConstraints(ca=True, path_length=1), critical=True)
            .add_extension(
                x509.KeyUsage(
                    digital_signature=True,
                    content_commitment=False,
                    key_encipherment=False,
                    data_encipherment=False,
                    key_agreement=False,
                    key_cert_sign=True,
                    crl_sign=True,
                    encipher_only=False,
                    decipher_only=False,
                ),
                critical=True,
            )
            .add_extension(
                x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False
            )
            .sign(key, hashes.SHA256())
        )
        return cert

    ca1 = build_ca("ca1", "MindIE Test CA", 1)
    ca2 = build_ca("ca2", "MindIE Other CA", 2)
    (certs / "ca.crt").write_bytes(pem(ca1))
    (certs / "ca_other.crt").write_bytes(pem(ca2))

    def sign_leaf(
        key_name: str,
        common_name: str,
        serial: int,
        ca_key_name: str,
        ca_cert: x509.Certificate,
        *,
        before: datetime.datetime = not_before,
        after: datetime.datetime = not_after,
        san: bool = False,
        hash_algorithm=None,
    ) -> x509.Certificate:
        key = load_key(key_name)
        builder = (
            x509.CertificateBuilder()
            .subject_name(name(common_name))
            .issuer_name(ca_cert.subject)
            .public_key(key.public_key())
            .serial_number(serial)
            .not_valid_before(before)
            .not_valid_after(after)
            .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
            .add_extension(
                x509.KeyUsage(
                    digital_signature=True,
                    content_commitment=False,
                    key_encipherment=True,
                    data_encipherment=False,
                    key_agreement=False,
                    key_cert_sign=False,
                    crl_sign=False,
                    encipher_only=False,
                    decipher_only=False,
                ),
                critical=True,
            )
            .add_extension(
                x509.ExtendedKeyUsage(
                    [ExtendedKeyUsageOID.SERVER_AUTH, ExtendedKeyUsageOID.CLIENT_AUTH]
                ),
                critical=False,
            )
        )
        if san:
            import ipaddress

            builder = builder.add_extension(
                x509.SubjectAlternativeName(
                    [
                        x509.DNSName("localhost"),
                        x509.IPAddress(ipaddress.ip_address("127.0.0.1")),
                    ]
                ),
                critical=False,
            )
        cert = builder.sign(load_key(ca_key_name), hash_algorithm or hashes.SHA256())
        return cert

    server = sign_leaf("server", "localhost", 1001, "ca1", ca1, san=True)
    (certs / "server.crt").write_bytes(pem(server))

    weak = sign_leaf("weak", "weak.localhost", 1002, "ca1", ca1)
    (certs / "weak.crt").write_bytes(pem(weak))

    expired = sign_leaf(
        "other",
        "expired.localhost",
        1003,
        "ca1",
        ca1,
        before=datetime.datetime(2019, 1, 1, tzinfo=datetime.timezone.utc),
        after=datetime.datetime(2021, 1, 1, tzinfo=datetime.timezone.utc),
    )
    (certs / "expired.crt").write_bytes(pem(expired))

    not_yet = sign_leaf(
        "other",
        "future.localhost",
        1004,
        "ca1",
        ca1,
        before=datetime.datetime(2035, 1, 1, tzinfo=datetime.timezone.utc),
        after=datetime.datetime(2045, 1, 1, tzinfo=datetime.timezone.utc),
    )
    (certs / "not_yet_valid.crt").write_bytes(pem(not_yet))

    # ECDSA leaf: RSA-only rule must reject it.
    ec_key = ec.generate_private_key(ec.SECP256R1())
    (keys / "ecdsa.key").write_bytes(
        ec_key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
    )
    ec_cert = (
        x509.CertificateBuilder()
        .subject_name(name("ecdsa.localhost"))
        .issuer_name(ca1.subject)
        .public_key(ec_key.public_key())
        .serial_number(1005)
        .not_valid_before(not_before)
        .not_valid_after(not_after)
        .sign(load_key("ca1"), hashes.SHA256())
    )
    (certs / "ecdsa.crt").write_bytes(pem(ec_cert))

    def build_crl(ca_key_name: str, ca_cert: x509.Certificate, _serial: int, revoked_serial: int) -> bytes:
        builder = (
            x509.CertificateRevocationListBuilder()
            .issuer_name(ca_cert.subject)
            .last_update(datetime.datetime(2020, 1, 1, tzinfo=datetime.timezone.utc))
            .next_update(datetime.datetime(2040, 1, 1, tzinfo=datetime.timezone.utc))
        )
        revoked = (
            x509.RevokedCertificateBuilder()
            .serial_number(revoked_serial)
            .revocation_date(datetime.datetime(2025, 1, 1, tzinfo=datetime.timezone.utc))
            .add_extension(
                x509.CRLReason(x509.ReasonFlags.key_compromise), critical=False
            )
            .build()
        )
        builder = builder.add_revoked_certificate(revoked)
        crl = builder.sign(load_key(ca_key_name), hashes.SHA256())
        return crl.public_bytes(serialization.Encoding.PEM)

    (certs / "crl.pem").write_bytes(build_crl("ca1", ca1, 10, 2001))
    (certs / "crl_other.pem").write_bytes(build_crl("ca2", ca2, 11, 2002))


def build_cert_validation_cases(fixtures: Path) -> dict:
    from motor.common.http.cert_util import CertValidationUtil

    def result(fn, *args) -> bool:
        try:
            return bool(fn(*args))
        except Exception:  # noqa: BLE001 - the reference API returns bool
            return False

    certs = fixtures / "certs"
    cases = []

    def add(case_id, check, expected, **kwargs):
        cases.append({"id": case_id, "check": check, "expected_passed": expected, **kwargs})

    add(
        "ca-ok",
        "ca",
        result(CertValidationUtil.validate_ca_certs, str(certs / "ca.crt")),
        path="certs/ca.crt",
        expected_error=None,
    )
    add(
        "ca-other-ok",
        "ca",
        result(CertValidationUtil.validate_ca_certs, str(certs / "ca_other.crt")),
        path="certs/ca_other.crt",
        expected_error=None,
    )
    add(
        "ca-is-leaf",
        "ca",
        result(CertValidationUtil.validate_ca_certs, str(certs / "server.crt")),
        path="certs/server.crt",
        expected_error="CA flag is not found in basic constraints",
    )
    add(
        "cert-key-ok",
        "cert_key",
        result(
            CertValidationUtil.validate_cert_and_key,
            str(certs / "server.crt"),
            str(certs / "keys" / "server.key"),
            None,
            str(certs / "ca.crt"),
        ),
        cert="certs/server.crt",
        key="certs/keys/server.key",
        ca="certs/ca.crt",
        expected_error=None,
    )
    add(
        "cert-key-mismatch",
        "cert_key",
        result(
            CertValidationUtil.validate_cert_and_key,
            str(certs / "server.crt"),
            str(certs / "keys" / "other.key"),
            None,
            str(certs / "ca.crt"),
        ),
        cert="certs/server.crt",
        key="certs/keys/other.key",
        ca="certs/ca.crt",
        expected_error="Certificate and private key mismatch",
    )
    add(
        "cert-weak-rsa",
        "cert_key",
        result(
            CertValidationUtil.validate_cert_and_key,
            str(certs / "weak.crt"),
            str(certs / "keys" / "weak.key"),
            None,
            str(certs / "ca.crt"),
        ),
        cert="certs/weak.crt",
        key="certs/keys/weak.key",
        ca="certs/ca.crt",
        expected_error="Insecure RSA key length, required no less than: 3072",
    )
    add(
        "cert-expired",
        "cert_key",
        result(
            CertValidationUtil.validate_cert_and_key,
            str(certs / "expired.crt"),
            str(certs / "keys" / "other.key"),
            None,
            str(certs / "ca.crt"),
        ),
        cert="certs/expired.crt",
        key="certs/keys/other.key",
        ca="certs/ca.crt",
        expected_error="Server cert expired",
    )
    add(
        "cert-not-yet-valid",
        "cert_key",
        result(
            CertValidationUtil.validate_cert_and_key,
            str(certs / "not_yet_valid.crt"),
            str(certs / "keys" / "other.key"),
            None,
            str(certs / "ca.crt"),
        ),
        cert="certs/not_yet_valid.crt",
        key="certs/keys/other.key",
        ca="certs/ca.crt",
        expected_error="Server cert expired",
    )
    add(
        "cert-ecdsa-rejected",
        "cert_key",
        result(
            CertValidationUtil.validate_cert_and_key,
            str(certs / "ecdsa.crt"),
            str(certs / "keys" / "ecdsa.key"),
            None,
            None,
        ),
        cert="certs/ecdsa.crt",
        key="certs/keys/ecdsa.key",
        ca=None,
        expected_error="Certificate public key must use RSA",
    )
    add(
        "cert-wrong-ca",
        "cert_key",
        result(
            CertValidationUtil.validate_cert_and_key,
            str(certs / "server.crt"),
            str(certs / "keys" / "server.key"),
            None,
            str(certs / "ca_other.crt"),
        ),
        cert="certs/server.crt",
        key="certs/keys/server.key",
        ca="certs/ca_other.crt",
        expected_error="not signed by the provided CA",
    )
    add(
        "crl-ok",
        "revoke_list",
        result(CertValidationUtil.validate_revoke_list, str(certs / "crl.pem")),
        path="certs/crl.pem",
        expected_error=None,
    )
    add(
        "crl-missing",
        "revoke_list",
        result(CertValidationUtil.validate_revoke_list, str(certs / "no-such-crl.pem")),
        path="certs/no-such-crl.pem",
        expected_error="CRL file does not exist",
    )
    add(
        "ca-crl-ok",
        "ca_crl",
        result(
            CertValidationUtil.validate_ca_crl,
            str(certs / "ca.crt"),
            str(certs / "crl.pem"),
        ),
        ca="certs/ca.crt",
        crl="certs/crl.pem",
        expected_error=None,
    )
    add(
        "ca-crl-wrong-ca",
        "ca_crl",
        result(
            CertValidationUtil.validate_ca_crl,
            str(certs / "ca_other.crt"),
            str(certs / "crl.pem"),
        ),
        ca="certs/ca_other.crt",
        crl="certs/crl.pem",
        expected_error="is not valid for CA",
    )
    return {"cases": cases, "generated_at": FIXED_MTIME}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixtures", default="fixtures/p4")
    args = parser.parse_args()
    fixtures = Path(args.fixtures).resolve()

    build_certificates(fixtures)
    payloads = {
        "etcd_checksum_cases.json": build_etcd_cases(),
        "key_encryption_cases.json": build_key_encryption_cases(),
        "cert_validation_cases.json": build_cert_validation_cases(fixtures),
    }
    for name, payload in payloads.items():
        path = fixtures / name
        path.write_text(
            json.dumps(payload, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
            newline="\n",
        )
        print(f"[OK] wrote {path}")
    print(
        json.dumps(
            {
                "etcd_cases": len(payloads["etcd_checksum_cases.json"]["cases"]),
                "float_cases": len(
                    payloads["etcd_checksum_cases.json"]["float_cases"]
                ),
                "key_cases": len(payloads["key_encryption_cases.json"]["cases"]),
                "cert_cases": len(payloads["cert_validation_cases.json"]["cases"]),
            }
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
