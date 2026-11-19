// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p17: `motor-register` equals the frozen `register.py` reference.
//!
//! Every expectation in `fixtures/p17/register_cli.json` is emitted by
//! `scripts/gen_p17_register_cli.py` from the Python reference: the 15 parser
//! parameters with their defaults/choices, the `set|add|del|list` request
//! shapes, the instance-id examples and the validation messages.

use serde_json::Value;

use motor_coordinator_api::register_cli::{self, parameter_specs, ParameterDefault, ParseError};

fn fixture() -> Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p17/register_cli.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("expected array, got {value}"))
        .iter()
        .map(|item| {
            item.as_str()
                .unwrap_or_else(|| panic!("expected string, got {item}"))
                .to_string()
        })
        .collect()
}

fn default_matches(default: ParameterDefault, value: &Value) -> bool {
    match default {
        ParameterDefault::Str(expected) => value.as_str() == Some(expected),
        ParameterDefault::Int(expected) => value.as_i64() == Some(expected),
        ParameterDefault::None => value.is_null(),
        ParameterDefault::Bool(expected) => value.as_bool() == Some(expected),
        ParameterDefault::EmptyList => value.as_array().is_some_and(|items| items.is_empty()),
        ParameterDefault::Suppressed => value.as_str() == Some(register_cli::SUPPRESS),
    }
}

fn spec(dest: &str) -> &'static register_cli::ParameterSpec {
    parameter_specs()
        .iter()
        .find(|spec| spec.dest == dest)
        .unwrap_or_else(|| panic!("missing parameter {dest}"))
}

#[test]
fn parameters_match_the_fifteen_frozen_actions() {
    let fixture = fixture();
    let parameters = fixture["parameters"].as_array().expect("parameters array");
    assert_eq!(parameters.len(), 15, "the reference parser has 15 actions");
    assert_eq!(
        parameter_specs().len(),
        parameters.len(),
        "Rust parameter table must match the reference count"
    );

    for parameter in parameters {
        let dest = parameter["dest"].as_str().expect("dest");
        let expected = spec(dest);
        assert_eq!(
            strings(&parameter["option_strings"]),
            expected.option_strings,
            "{dest}: option strings"
        );
        assert!(
            default_matches(expected.default, &parameter["default"]),
            "{dest}: default {:?} != {}",
            expected.default,
            parameter["default"]
        );
        if parameter["choices"].is_null() {
            assert!(expected.choices.is_none(), "{dest}: unexpected choices");
        } else {
            assert_eq!(
                strings(&parameter["choices"]),
                expected.choices.unwrap_or_default(),
                "{dest}: choices"
            );
        }
        assert_eq!(
            parameter["metavar"].as_str(),
            expected.metavar,
            "{dest}: metavar"
        );
        assert_eq!(
            parameter["type_name"].as_str().unwrap_or("str"),
            expected.type_name,
            "{dest}: type"
        );
        assert_eq!(
            parameter["kind"].as_str(),
            Some(expected.kind),
            "{dest}: kind"
        );
    }
}

#[test]
fn request_cases_match_field_by_field() {
    let fixture = fixture();
    for case in fixture["cases"].as_array().expect("cases array") {
        let case_id = case["id"].as_str().expect("case id");
        let argv = strings(&case["argv"]);
        let args = register_cli::parse_args(argv.iter().map(String::as_str))
            .unwrap_or_else(|error| panic!("{case_id}: parse failed: {error:?}"));
        assert_eq!(args.action.as_str(), case["action"].as_str().unwrap());
        let model_name = case["model_name"].as_str();
        let payload = register_cli::build_payload(&args, model_name)
            .unwrap_or_else(|error| panic!("{case_id}: build failed: {error}"));

        if case["method"].as_str() == Some("GET") {
            assert!(payload.is_none(), "{case_id}: list builds no body");
            assert_eq!(args.instances_url(), case["url"].as_str().unwrap());
            assert_eq!(args.action, register_cli::Action::List);
        } else {
            assert_eq!(
                payload.expect("post payload"),
                case["payload"],
                "{case_id}: payload"
            );
            assert_eq!(args.refresh_url(), case["url"].as_str().unwrap());
        }
        let headers = serde_json::to_value(register_cli::mgmt_headers(None)).unwrap();
        assert_eq!(headers, case["headers"], "{case_id}: default headers");
    }
}

#[test]
fn instance_ids_match_the_reference_crc32_namespace() {
    let fixture = fixture();
    let constants = &fixture["constants"];
    assert_eq!(
        register_cli::STANDALONE_ID_NAMESPACE,
        constants["STANDALONE_ID_NAMESPACE"].as_u64().unwrap() as u32
    );
    assert_eq!(
        register_cli::STANDALONE_ID_MASK,
        constants["STANDALONE_ID_MASK"].as_u64().unwrap() as u32
    );
    for example in fixture["id_examples"].as_array().expect("id_examples") {
        let role = example["role"].as_str().unwrap();
        let group = example["group"].as_str().unwrap();
        let expected = example["expected_id"].as_u64().unwrap() as u32;
        assert_eq!(
            register_cli::derive_instance_id(role, group).unwrap(),
            expected,
            "{role} {group}"
        );
    }
}

#[test]
fn management_auth_header_matches_the_reference() {
    let fixture = fixture();
    let key = fixture["auth_header_example"]["key"].as_str().unwrap();
    let headers = serde_json::to_value(register_cli::mgmt_headers(Some(key))).unwrap();
    assert_eq!(headers, fixture["auth_header_example"]["headers"]);
}

#[test]
fn validation_errors_match_the_reference() {
    let fixture = fixture();
    for case in fixture["errors"].as_array().expect("errors array") {
        let argv = strings(&case["argv"]);
        assert_eq!(case["exit_code"].as_i64(), Some(2), "argparse exits 2");
        match register_cli::parse_args(argv.iter().map(String::as_str)) {
            Err(ParseError::Invalid(message)) => {
                assert_eq!(message, case["message"].as_str().unwrap(), "{argv:?}");
            }
            other => panic!("{argv:?}: expected Invalid, got {other:?}"),
        }
    }
}

#[test]
fn help_text_renders_names_defaults_and_choices() {
    let help = register_cli::help_text();
    for parameter in parameter_specs() {
        for option in parameter.option_strings {
            assert!(help.contains(option), "help is missing {option}");
        }
    }
    for expected in [
        "set, add, del, list",
        "http://127.0.0.1",
        "1026",
        "vllm",
        "60",
        "IP:PORT[,IP:PORT...]",
    ] {
        assert!(help.contains(expected), "help is missing {expected:?}");
    }
}
