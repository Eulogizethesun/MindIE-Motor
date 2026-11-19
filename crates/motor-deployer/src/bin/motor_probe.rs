// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `bin/motor-probe` — Kubernetes probe entry (PLAN §p20 细节 batch A).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use motor_deployer::tools::probe;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("motor-probe {VERSION}");
        return;
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "usage: motor-probe <role> <probe_type> | motor-probe --check-exit-matrix <fixture>"
        );
        return;
    }
    if args.first().map(String::as_str) == Some("--check-exit-matrix") {
        let Some(fixture) = args.get(1) else {
            eprintln!("motor-probe: --check-exit-matrix needs a fixture");
            std::process::exit(2);
        };
        std::process::exit(probe::check_exit_matrix(fixture));
    }
    let env: BTreeMap<String, String> = std::env::vars().collect();
    std::process::exit(probe::run_argv(&args, &env));
}
