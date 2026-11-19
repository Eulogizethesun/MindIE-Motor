// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test key_encryption`: PBKDF2-SHA256 parity with the frozen Python
//! reference (fixed salt/iterations), verification semantics and malformed
//! records.

mod support;

use motor_rt::key_encryption::{
    encrypt_key, generate_salt, get_salt, verify_key, verify_key_against_valid_keys,
    KeyEncryptionError, DEFAULT_ITERATIONS,
};

#[test]
fn encryption_matches_the_frozen_python_reference() {
    let fixture = support::read_fixture_json("p4/key_encryption_cases.json");
    let cases = fixture
        .get("cases")
        .and_then(|value| value.as_array())
        .expect("cases");
    assert!(cases.len() >= 8);
    for case in cases {
        let id = case["id"].as_str().expect("id");
        let plain = case["plain"].as_str().expect("plain");
        let salt = case["salt"].as_str().expect("salt");
        let iterations = u32::try_from(case["iterations"].as_u64().expect("iterations"))
            .expect("iterations fit");
        match case
            .get("expected_encrypted")
            .and_then(|value| value.as_str())
        {
            Some(expected) => {
                assert_eq!(
                    encrypt_key(plain, Some(salt), iterations).expect("encrypt"),
                    expected,
                    "{id}: encrypted"
                );
                assert!(verify_key(plain, expected), "{id}: verify true");
                let wrong = case["verify_wrong_plain"].as_str().expect("wrong");
                assert!(!verify_key(wrong, expected), "{id}: verify wrong");
            }
            None => {
                let expected_error = case["expected_error"].as_str().expect("expected_error");
                match encrypt_key(plain, Some(salt), iterations) {
                    Err(KeyEncryptionError::EmptyPlainKey) => {
                        assert_eq!(expected_error, "Plain key cannot be empty", "{id}");
                    }
                    other => panic!("{id}: expected an error, got {other:?}"),
                }
            }
        }
    }
}

#[test]
fn malformed_records_never_verify() {
    let fixture = support::read_fixture_json("p4/key_encryption_cases.json");
    for record in fixture["malformed"].as_array().expect("malformed") {
        let record = record.as_str().expect("record");
        assert!(!verify_key("any-key", record), "record {record:?}");
        // `get_salt` only needs three colon-separated parts, matching
        // `encrypted_key.split(':', 2)`; `salt:100:short` therefore yields a
        // salt even though verification fails.
        if record.split(':').count() < 3 {
            assert!(get_salt(record).is_err(), "salt {record:?}");
        }
    }
}

#[test]
fn salt_is_16_random_bytes_as_hex() {
    let first = generate_salt().expect("salt");
    let second = generate_salt().expect("salt");
    assert_eq!(first.len(), 32);
    assert!(first.chars().all(|character| character.is_ascii_hexdigit()));
    assert_ne!(first, second);
}

#[test]
fn default_iterations_and_algorithm_names_match_python() {
    assert_eq!(DEFAULT_ITERATIONS, 100_000);
    assert_eq!(
        motor_rt::key_encryption::supported_algorithms(),
        vec!["PBKDF2_SHA256"]
    );
    let encrypted = motor_rt::key_encryption::encrypt_api_key("key").expect("encrypt");
    let salt = get_salt(&encrypted).expect("salt");
    assert!(encrypted.starts_with(&format!("{salt}:100000:")));
    assert!(motor_rt::key_encryption::verify_api_key("key", &encrypted));
    assert!(!motor_rt::key_encryption::verify_api_key(
        "other", &encrypted
    ));
}

#[test]
fn verify_against_a_collection_short_circuits_on_a_match() {
    let first = encrypt_key("one", Some("salt"), 100).expect("encrypt");
    let second = encrypt_key("two", Some("salt"), 100).expect("encrypt");
    let keys = vec![first, second];
    assert!(verify_key_against_valid_keys("two", &keys));
    assert!(!verify_key_against_valid_keys("three", &keys));
}
