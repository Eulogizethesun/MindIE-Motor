// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p14: `ai_asset_obfuscate` must fail closed by default.
//!
//! Neither the default build nor the placeholder `obfuscation-sdk` feature may
//! admit obfuscated inference: the FFI loader is not delivered, so both builds
//! fail closed (PLAN A5, 55th revision). The `obfuscation-reject` feature is a
//! negative-test switch: the p14 gate runs
//!
//! ```text
//! cargo test -p motor-router --features obfuscation-reject --test obfuscation_fail_closed
//! ```
//!
//! and requires a non-zero exit whose stderr carries
//! `obfuscation-reject: fail-closed negative test ...`. A gate that turned
//! green here would mean the negative test never ran.

// The negative-test switch compiles this file with only the
// `obfuscation-reject` test below, so the import must follow the same cfg.
#[cfg(not(feature = "obfuscation-reject"))]
use motor_router::obfuscation::ensure_obfuscation_supported;

#[cfg(all(not(feature = "obfuscation-sdk"), not(feature = "obfuscation-reject")))]
#[test]
fn obfuscation_is_closed_without_the_sdk_feature() {
    use motor_router::obfuscation::OBFUSCATION_UNAVAILABLE_MESSAGE;

    ensure_obfuscation_supported(false).expect("disabled obfuscation is always allowed");
    let error = ensure_obfuscation_supported(true).expect_err("default build must fail closed");
    assert_eq!(error.message, OBFUSCATION_UNAVAILABLE_MESSAGE);
    assert_eq!(error.to_string(), OBFUSCATION_UNAVAILABLE_MESSAGE);
}

#[cfg(all(feature = "obfuscation-sdk", not(feature = "obfuscation-reject")))]
#[test]
fn obfuscation_stays_closed_with_the_opt_in_sdk_feature() {
    use motor_router::obfuscation::OBFUSCATION_UNAVAILABLE_MESSAGE;

    // The feature only compiles the placeholder module; without a real loader
    // it must not lift the fail-closed gate (A5, 55th revision).
    assert!(motor_router::obfuscation_sdk::sdk_path_compiled_in());
    let error = ensure_obfuscation_supported(true).expect_err("the SDK path is not implemented");
    assert_eq!(error.message, OBFUSCATION_UNAVAILABLE_MESSAGE);
}

#[cfg(feature = "obfuscation-reject")]
#[test]
fn negative_switch_fails_the_process_with_the_agreed_message() {
    use std::io::Write as _;

    // Bypass libtest's output capture so the agreed text really lands on the
    // process stderr the gate greps, even though the harness exits abnormally.
    let mut stderr = std::io::stderr();
    let _ = writeln!(
        stderr,
        "{}",
        motor_router::obfuscation::OBFUSCATION_REJECT_MESSAGE
    );
    let _ = stderr.flush();
    std::process::exit(86);
}
