// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p19 NodePort golden: conflict detection, remapping, YAML rewrite, guidance
//! text and user-port validation frozen from
//! `examples/deployer/lib/nodeport_allocator.py` by
//! `scripts/gen_p19_nodeport_fixtures.py`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use motor_deployer::json::JsonValue;
use motor_deployer::nodeport_allocator::{
    allocate_free_ports, collect_cluster_nodeports, collect_planned_nodeports, config_key_for,
    find_conflicts, format_conflict_guidance, port_summary, purpose_for, rewrite_documents,
    showlog_role_for, validate_user_port, ClusterNodePort, PlannedNodePort,
};
use motor_deployer::yaml::{self, YamlValue};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn fixtures(root: &Path) -> JsonValue {
    let text =
        fs::read_to_string(root.join("fixtures/deploy/nodeport.json")).expect("nodeport fixture");
    JsonValue::parse(&text).expect("parse nodeport fixture")
}

fn as_array<'a>(value: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    value
        .get(key)
        .and_then(JsonValue::as_array)
        .map(Vec::as_slice)
        .unwrap_or_else(|| panic!("fixture section {key}"))
}

fn case_str<'a>(value: &'a JsonValue, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(JsonValue::as_str)
        .unwrap_or_else(|| panic!("fixture string {key}"))
}

fn optional_string(value: &JsonValue, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(JsonValue::as_str)
        .map(str::to_string)
}

fn int_field(value: &JsonValue, key: &str) -> i64 {
    value
        .get(key)
        .and_then(JsonValue::as_i64)
        .unwrap_or_else(|| panic!("fixture integer {key}"))
}

fn optional_int(value: &JsonValue, key: &str) -> Option<i64> {
    value.get(key).and_then(JsonValue::as_i64)
}

fn planned_from_json(value: &JsonValue) -> PlannedNodePort {
    PlannedNodePort {
        port: int_field(value, "port"),
        yaml_path: case_str(value, "yaml_path").to_string(),
        service_name: case_str(value, "service_name").to_string(),
        service_namespace: case_str(value, "service_namespace").to_string(),
        purpose: case_str(value, "purpose").to_string(),
        container_port: optional_int(value, "container_port"),
        infer_set_name: optional_string(value, "infer_set_name"),
        role_name: optional_string(value, "role_name"),
    }
}

fn owner_from_json(value: &JsonValue) -> ClusterNodePort {
    ClusterNodePort {
        port: int_field(value, "port"),
        namespace: case_str(value, "namespace").to_string(),
        service_name: case_str(value, "service_name").to_string(),
    }
}

fn templates(root: &Path, fixture: &JsonValue) -> Vec<(String, Vec<YamlValue>)> {
    as_array(fixture, "templates")
        .iter()
        .map(|name| {
            let name = name.as_str().expect("template name");
            let text = fs::read_to_string(root.join("examples/deployer/yaml_template").join(name))
                .expect("template source");
            (
                format!("examples/deployer/yaml_template/{name}"),
                yaml::parse_all(&text).expect("parse template"),
            )
        })
        .collect()
}

fn expected_planned(fixture: &JsonValue) -> Vec<PlannedNodePort> {
    as_array(fixture, "planned")
        .iter()
        .map(planned_from_json)
        .collect()
}

fn cluster_from_fixture(fixture: &JsonValue) -> BTreeMap<i64, ClusterNodePort> {
    let data = fixture.get("cluster_json").expect("cluster_json");
    collect_cluster_nodeports(data).expect("parse cluster")
}

fn remapping_from_fixture(fixture: &JsonValue) -> BTreeMap<i64, i64> {
    let mut remapping = BTreeMap::new();
    for (key, value) in fixture
        .get("remapping")
        .and_then(JsonValue::as_object)
        .expect("remapping")
    {
        let port: i64 = key.parse().expect("port key");
        remapping.insert(port, value.as_i64().expect("port value"));
    }
    remapping
}

fn collect_all(root: &Path, fixture: &JsonValue) -> Vec<PlannedNodePort> {
    let mut planned = Vec::new();
    for (path, documents) in templates(root, fixture) {
        planned.extend(collect_planned_nodeports(vec![(
            path.as_str(),
            documents.as_slice(),
        )]));
    }
    planned
}

#[test]
fn nodeport_planned_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let planned = collect_all(&root, &fixture);
    assert_eq!(planned, expected_planned(&fixture));
}

#[test]
fn nodeport_cluster_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let cluster = cluster_from_fixture(&fixture);
    let expected = fixture
        .get("cluster")
        .and_then(JsonValue::as_object)
        .expect("cluster");
    assert_eq!(cluster.len(), expected.len(), "cluster port count");
    for (key, value) in expected {
        let port: i64 = key.parse().expect("port key");
        assert_eq!(
            cluster.get(&port),
            Some(&owner_from_json(value)),
            "cluster port {port}"
        );
    }
}

#[test]
fn nodeport_conflicts_and_remapping_match_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let job_id = case_str(&fixture, "job_id");
    let planned = collect_all(&root, &fixture);
    let cluster = cluster_from_fixture(&fixture);

    let conflicts = find_conflicts(&planned, &cluster, job_id);
    let expected = as_array(&fixture, "conflicts");
    assert_eq!(conflicts.len(), expected.len(), "conflict count");
    for ((item, owner), case) in conflicts.iter().zip(expected.iter()) {
        assert_eq!(
            item,
            &planned_from_json(case.get("planned").expect("planned")),
            "conflict planned"
        );
        assert_eq!(
            owner,
            &owner_from_json(case.get("owner").expect("owner")),
            "conflict owner"
        );
    }

    let remapping = allocate_free_ports(&conflicts, &cluster, &planned).expect("allocate");
    assert_eq!(remapping, remapping_from_fixture(&fixture));
}

#[test]
fn nodeport_rewrite_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let remapping = remapping_from_fixture(&fixture);
    for case in as_array(&fixture, "rewrite") {
        let name = case_str(case, "template");
        let text = fs::read_to_string(root.join("examples/deployer/yaml_template").join(name))
            .expect("template source");
        let mut documents = yaml::parse_all(&text).expect("parse template");
        let changed = rewrite_documents(&mut documents, &remapping);
        assert_eq!(
            changed,
            case.get("changed")
                .and_then(JsonValue::as_bool)
                .expect("changed"),
            "{name}: changed flag"
        );
        if changed {
            let rendered = yaml::dump_all(&documents);
            assert_eq!(rendered, case_str(case, "yaml"), "{name}: rewritten yaml");
        }
    }
}

#[test]
fn nodeport_guidance_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    for case in as_array(&fixture, "guidance") {
        let item = planned_from_json(case.get("planned").expect("planned"));
        let owner = owner_from_json(case.get("owner").expect("owner"));
        assert_eq!(
            format_conflict_guidance(&item, &owner),
            case_str(case, "text"),
            "guidance text"
        );
        assert_eq!(
            showlog_role_for(&item.purpose),
            case_str(case, "showlog_role")
        );
        assert_eq!(config_key_for(&item.purpose), case_str(case, "config_key"));
    }
}

#[test]
fn nodeport_validate_user_port_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let job_id = case_str(&fixture, "job_id");
    let planned = collect_all(&root, &fixture);
    let cluster = cluster_from_fixture(&fixture);
    let remapping = remapping_from_fixture(&fixture);
    for case in as_array(&fixture, "validate") {
        let port = int_field(case, "port");
        let old_port = int_field(case, "old_port");
        let result = validate_user_port(port, old_port, &cluster, &planned, &remapping, job_id);
        match case.get("error").and_then(JsonValue::as_str) {
            None => result.unwrap_or_else(|error| {
                panic!("{}: expected ok, got {error}", case_str(case, "name"))
            }),
            Some(expected) => {
                let error = result.expect_err("expected validation failure");
                assert_eq!(error.to_string(), expected, "{}", case_str(case, "name"));
            }
        }
    }
}

#[test]
fn nodeport_purposes_match_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    for case in as_array(&fixture, "purposes") {
        let service_name = case_str(case, "service_name");
        let container_port = optional_int(case, "container_port");
        assert_eq!(
            purpose_for(service_name, container_port),
            case_str(case, "purpose"),
            "{service_name}"
        );
    }
}

#[test]
fn nodeport_summary_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let planned = collect_all(&root, &fixture);
    let remapping = remapping_from_fixture(&fixture);
    for case in as_array(&fixture, "summary") {
        let (infer, coordinator_obs, controller_obs) = port_summary(&planned, &remapping);
        let expected: Vec<String> = as_array(case, "summary")
            .iter()
            .map(|value| {
                value
                    .as_i64()
                    .map(|number| number.to_string())
                    .unwrap_or_else(|| value.as_str().unwrap_or_default().to_string())
            })
            .collect();
        assert_eq!(
            vec![infer, coordinator_obs, controller_obs],
            expected,
            "summary"
        );
    }
}
