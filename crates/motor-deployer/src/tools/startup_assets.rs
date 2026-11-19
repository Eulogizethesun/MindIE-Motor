// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Startup-path asset inventory and ConfigMap set equality (PLAN §p20 细节).
//!
//! Every Python asset on the deployer startup path must be classified as
//! `rust-bin`, `a17-exempt` or `p22-delete` with a named owner. The ConfigMap
//! `.py` set must equal the A17 exemption set exactly (not a subset): anything
//! that starts inside the Pod and is still Python has to be a registered
//! third-party payload with an exact argv.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value as Json;

/// Allowed disposal actions.
pub const ACTIONS: [&str; 3] = ["rust-bin", "a17-exempt", "p22-delete"];

/// One inventory row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    /// Repository-relative source path.
    pub path: String,
    /// One of [`ACTIONS`].
    pub action: String,
    /// Owning phase/tool.
    pub owner: String,
}

/// Load and validate the inventory.
///
/// # Errors
/// Returns a message for unreadable JSON, missing fields, an unknown action or
/// duplicate paths.
pub fn load(path: &Path) -> Result<Vec<Asset>, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let document: Json =
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    let Some(rows) = document.get("assets").and_then(Json::as_array) else {
        return Err(format!("{}: missing assets[]", path.display()));
    };
    let mut seen = BTreeSet::new();
    let mut assets = Vec::new();
    for row in rows {
        let field = |name: &str| -> Result<String, String> {
            row.get(name)
                .and_then(Json::as_str)
                .map(str::to_string)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| format!("{}: asset row without {name}", path.display()))
        };
        let asset = Asset {
            path: field("path")?,
            action: field("action")?,
            owner: field("owner")?,
        };
        if !ACTIONS.contains(&asset.action.as_str()) {
            return Err(format!(
                "{}: {} has action {} (expected one of {})",
                path.display(),
                asset.path,
                asset.action,
                ACTIONS.join(", ")
            ));
        }
        if !seen.insert(asset.path.clone()) {
            return Err(format!(
                "{}: duplicate asset {}",
                path.display(),
                asset.path
            ));
        }
        assets.push(asset);
    }
    if assets.is_empty() {
        return Err(format!("{}: empty inventory", path.display()));
    }
    Ok(assets)
}

/// Read a one-path-per-line file, ignoring blank lines and `#` comments.
///
/// # Errors
/// Propagates read failures.
pub fn read_path_set(path: &Path) -> Result<BTreeSet<String>, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect())
}

/// Compare the ConfigMap `.py` sources with the A17 exemption set.
#[must_use]
pub fn configmap_set_equal(configmap: &BTreeSet<String>, a17: &BTreeSet<String>) -> bool {
    configmap == a17
}

/// The A17 registry must keep the one third-party payload named by the plan.
pub const REQUIRED_A17_ENTRY: &str = "memcache_meta_service.py";

/// Load the A17 `path|处置|owner` table.
///
/// PLAN §p20 细节 requires every row to carry all three columns and the
/// `memcache_meta_service.py` payload to stay in the registry; `P20_STARTUP_ASSETS`
/// is the number of data rows in this table (not the inventory size).
///
/// # Errors
/// Returns a message for unreadable input, a row without three non-empty
/// columns, a duplicate path, or a table that lost the mandatory payload.
pub fn load_a17_table(path: &Path) -> Result<BTreeSet<String>, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut paths = BTreeSet::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let columns: Vec<&str> = line.split('|').map(str::trim).collect();
        if columns.len() != 3 || columns.iter().any(|column| column.is_empty()) {
            return Err(format!(
                "{}:{}: expected path|disposition|owner, got {line}",
                path.display(),
                index + 1
            ));
        }
        if !paths.insert(columns[0].to_string()) {
            return Err(format!(
                "{}:{}: duplicate path {}",
                path.display(),
                index + 1,
                columns[0]
            ));
        }
    }
    if paths.is_empty() {
        return Err(format!("{}: empty A17 table", path.display()));
    }
    if !paths.iter().any(|path| path.ends_with(REQUIRED_A17_ENTRY)) {
        return Err(format!(
            "{}: {REQUIRED_A17_ENTRY} missing from the A17 table",
            path.display()
        ));
    }
    Ok(paths)
}

/// Explain both set differences for the gate log.
#[must_use]
pub fn set_difference(
    actual: &BTreeSet<String>,
    expected: &BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    (
        actual.difference(expected).cloned().collect(),
        expected.difference(actual).cloned().collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn write_table(name: &str, contents: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("p20-a17-{}-{name}.txt", std::process::id()));
        let mut file = fs::File::create(&path).expect("create table");
        file.write_all(contents.as_bytes()).expect("write table");
        path
    }

    #[test]
    fn a17_table_accepts_three_columns_and_counts_data_rows() {
        let path = write_table(
            "good",
            "# path|disposition|owner\nexamples/x/memcache_meta_service.py|a17-exempt|p20\n",
        );
        let paths = load_a17_table(&path).expect("valid table");
        assert_eq!(paths.len(), 1);
        assert!(paths
            .iter()
            .any(|row| row.ends_with("memcache_meta_service.py")));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn a17_table_rejects_a_row_without_three_columns() {
        let path = write_table("short", "examples/x/memcache_meta_service.py|a17-exempt\n");
        let error = load_a17_table(&path).expect_err("two columns must be rejected");
        assert!(error.contains("path|disposition|owner"), "{error}");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn a17_table_requires_the_memcache_payload() {
        let path = write_table("no-memcache", "examples/x/other.py|a17-exempt|p20\n");
        let error = load_a17_table(&path).expect_err("missing payload must be rejected");
        assert!(error.contains(REQUIRED_A17_ENTRY), "{error}");
        let _ = fs::remove_file(path);
    }
}
