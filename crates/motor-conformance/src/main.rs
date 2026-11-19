// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-conformance` CLI — CI read-only check entry point.
//!
//! Recording (`tools/parity/record.py --write`) lives outside this binary and is dev-only;
//! this binary never writes to `fixtures/`.

use motor_conformance::{check, CheckOptions};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: motor-conformance --fixtures <dir> --manifest <file> \
[--component <all|name>] [--actuals <dir>] [--strict-required] [--report <file>]";

#[derive(Debug)]
struct Args {
    options: CheckOptions,
    report: Option<PathBuf>,
}

fn parse_args(mut argv: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut fixtures_root: Option<PathBuf> = None;
    let mut manifest_path: Option<PathBuf> = None;
    let mut component = "all".to_string();
    let mut actuals_root: Option<PathBuf> = None;
    let mut strict_required = false;
    let mut report: Option<PathBuf> = None;

    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "--fixtures" => fixtures_root = Some(next_value(&mut argv, "--fixtures")?.into()),
            "--manifest" => manifest_path = Some(next_value(&mut argv, "--manifest")?.into()),
            "--component" => component = next_value(&mut argv, "--component")?,
            "--actuals" => actuals_root = Some(next_value(&mut argv, "--actuals")?.into()),
            "--strict-required" => strict_required = true,
            "--report" => report = Some(next_value(&mut argv, "--report")?.into()),
            "--help" | "-h" => return Err(USAGE.to_string()),
            other => return Err(format!("unknown argument: {other}\n{USAGE}")),
        }
    }

    Ok(Args {
        options: CheckOptions {
            fixtures_root: fixtures_root
                .ok_or_else(|| format!("--fixtures is required\n{USAGE}"))?,
            manifest_path: manifest_path
                .ok_or_else(|| format!("--manifest is required\n{USAGE}"))?,
            component,
            actuals_root,
            strict_required,
        },
        report,
    })
}

fn next_value(argv: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    argv.next()
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };

    let report = match check(&args.options) {
        Ok(report) => report,
        Err(message) => {
            eprintln!("conformance check failed to run: {message}");
            return ExitCode::from(2);
        }
    };

    let rendered = match serde_json::to_string_pretty(&report) {
        Ok(rendered) => rendered,
        Err(err) => {
            eprintln!("failed to serialize report: {err}");
            return ExitCode::from(2);
        }
    };

    if let Some(path) = &args.report {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(err) = std::fs::create_dir_all(parent) {
                    eprintln!("failed to create {}: {err}", parent.display());
                    return ExitCode::from(2);
                }
            }
        }
        if let Err(err) = std::fs::write(path, format!("{rendered}\n")) {
            eprintln!("failed to write {}: {err}", path.display());
            return ExitCode::from(2);
        }
    } else {
        println!("{rendered}");
    }

    println!(
        "conformance component={} total={} checked={} divergences={} drift={} missing={} min_corpus_ok={} ok={}",
        report.component,
        report.total,
        report.checked,
        report.divergences_required,
        report.fixtures_drift,
        report.fixtures_missing,
        report.min_corpus_ok,
        report.ok
    );

    if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
