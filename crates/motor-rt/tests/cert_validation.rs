// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test cert_validation`: the frozen `cert_util.py` outcomes over the p4
//! certificate corpus (CA flags, RSA length, expiry, algorithm, chain, CRL)
//! plus the path/size/permission fail-closed rules.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use motor_config::tls_config::TlsConfig;
use motor_rt::tls::{
    build_tls_material, check_ssl_file_sizes, check_ssl_paths, validate_ca_certs, validate_ca_crl,
    validate_cert_and_key_files, validate_revoke_list, CertError,
};

fn fixture_path(relative: &str) -> String {
    support::fixtures_dir()
        .join("p4")
        .join(relative)
        .to_string_lossy()
        .into_owned()
}

fn assert_case(
    expected_passed: bool,
    expected_error: Option<&str>,
    result: Result<(), CertError>,
    id: &str,
) {
    match (expected_passed, result) {
        (true, Ok(())) => {}
        (true, Err(error)) => panic!("{id}: expected pass, got error {error}"),
        (false, Err(error)) => {
            if let Some(expected) = expected_error {
                assert!(
                    error.0.contains(expected),
                    "{id}: error {:?} does not contain {expected:?}",
                    error.0
                );
            }
        }
        (false, Ok(())) => panic!("{id}: expected failure, got pass"),
    }
}

#[test]
fn python_cert_validation_outcomes_are_reproduced() {
    let fixture = support::read_fixture_json("p4/cert_validation_cases.json");
    let cases = fixture
        .get("cases")
        .and_then(|value| value.as_array())
        .expect("cases");
    assert!(cases.len() >= 14);
    for case in cases {
        let id = case["id"].as_str().expect("id");
        let expected_passed = case["expected_passed"].as_bool().expect("expected_passed");
        let expected_error = case.get("expected_error").and_then(|value| value.as_str());
        let result = match case["check"].as_str().expect("check") {
            "ca" => validate_ca_certs(&fixture_path(case["path"].as_str().expect("path"))),
            "cert_key" => validate_cert_and_key_files(
                &fixture_path(case["cert"].as_str().expect("cert")),
                &fixture_path(case["key"].as_str().expect("key")),
                None,
                case.get("ca")
                    .and_then(|value| value.as_str())
                    .map(fixture_path)
                    .as_deref(),
            ),
            "revoke_list" => {
                validate_revoke_list(&fixture_path(case["path"].as_str().expect("path")))
            }
            "ca_crl" => validate_ca_crl(
                &fixture_path(case["ca"].as_str().expect("ca")),
                &fixture_path(case["crl"].as_str().expect("crl")),
            ),
            other => panic!("{id}: unknown check {other}"),
        };
        assert_case(expected_passed, expected_error, result, id);
    }
}

#[test]
fn crl_outside_its_window_is_rejected() {
    let crl = fixture_path("certs/crl.pem");
    // The fixture is valid from 2020 to 2040; probe both edges deterministically.
    let before = 1_577_836_800 - 1; // 2019-12-31T23:59:59Z
    let after = 2_208_988_800; // 2040-01-01T00:00:00Z
    assert!(matches!(
        motor_rt::tls::validate_revoke_list_at(&crl, before),
        Err(CertError(message)) if message.contains("earlier than last update")
    ));
    assert!(matches!(
        motor_rt::tls::validate_revoke_list_at(&crl, after),
        Err(CertError(message)) if message.contains("later than next update")
    ));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(0))
        .unwrap_or(0);
    assert!(motor_rt::tls::validate_revoke_list_at(&crl, now).is_ok());
}

#[test]
fn missing_ssl_paths_fail_closed_with_python_text() {
    // The directory check runs before the next key lookup, so use a private
    // 0700 directory; the repository corpus directory is intentionally 0755.
    let dir = std::env::temp_dir().join(format!("motor-rt-p4-keys-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("temp dir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod");
    }
    let ca = dir.join("ca.crt");
    fs::copy(support::fixtures_dir().join("p4/certs/ca.crt"), &ca).expect("copy");

    let mut options = BTreeMap::new();
    options.insert("ca_cert".to_string(), ca.to_string_lossy().into_owned());
    let error = check_ssl_paths(&options, &["ca_cert", "tls_cert"]).unwrap_err();
    assert_eq!(error.0, "tls_cert should be provided when ssl enable!");

    let mut options = BTreeMap::new();
    options.insert(
        "ca_cert".to_string(),
        dir.join("nope.crt").to_string_lossy().into_owned(),
    );
    let error = check_ssl_paths(&options, &["ca_cert"]).unwrap_err();
    assert!(error.0.starts_with("Enum ca_cert path is invalid:"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn oversized_ssl_files_are_rejected() {
    let dir = std::env::temp_dir().join(format!("motor-rt-p4-size-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("temp dir");
    let big = dir.join("big.crt");
    fs::write(&big, vec![0u8; 10 * 1024 * 1024 + 1]).expect("write big file");
    let mut options = BTreeMap::new();
    options.insert("ca_cert".to_string(), big.to_string_lossy().into_owned());
    let error = check_ssl_file_sizes(&options).unwrap_err();
    assert_eq!(error.0, "SSL file should not exceed 10MB!");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn ssl_directory_must_be_0700() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("motor-rt-p4-mode-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("temp dir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("chmod");
    let file = dir.join("ca.crt");
    fs::copy(support::fixtures_dir().join("p4/certs/ca.crt"), &file).expect("copy");
    let mut options = BTreeMap::new();
    options.insert("ca_cert".to_string(), file.to_string_lossy().into_owned());
    let error = check_ssl_paths(&options, &["ca_cert"]).unwrap_err();
    assert_eq!(error.0, "The permission of ssl directory should be 700");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod");
    check_ssl_paths(&options, &["ca_cert"]).expect("0700 accepted");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn build_tls_material_is_fail_closed_for_disabled_and_invalid_configs() {
    let disabled = TlsConfig::default();
    assert!(build_tls_material(&disabled).expect("disabled").is_none());

    let invalid = TlsConfig {
        enable_tls: true,
        ca_file: fixture_path("certs/nope.crt"),
        cert_file: fixture_path("certs/server.crt"),
        key_file: fixture_path("certs/keys/server.key"),
        ..TlsConfig::default()
    };
    assert!(build_tls_material(&invalid).is_err());
}

#[cfg(unix)]
#[test]
fn build_tls_material_loads_a_valid_corpus() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("motor-rt-p4-tls-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("temp dir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod");
    fs::create_dir_all(dir.join("keys")).expect("keys dir");
    fs::set_permissions(dir.join("keys"), fs::Permissions::from_mode(0o700)).expect("chmod keys");
    let copy = |name: &str| -> String {
        let target = dir.join(name);
        fs::copy(support::fixtures_dir().join("p4/certs").join(name), &target).expect("copy");
        target.to_string_lossy().into_owned()
    };
    let ca = copy("ca.crt");
    let cert = copy("server.crt");
    let key = copy("keys/server.key");
    let config = TlsConfig {
        enable_tls: true,
        ca_file: ca,
        cert_file: cert,
        key_file: key,
        passwd_file: String::new(),
        crl_file: String::new(),
    };
    let material = build_tls_material(&config)
        .expect("valid corpus")
        .expect("tls enabled");
    assert!(!material.ca_pem.is_empty());
    assert!(material.crl_pem.is_none());
    assert!(std::path::Path::new(&config.cert_file).exists());
    let _ = fs::remove_dir_all(&dir);
}
