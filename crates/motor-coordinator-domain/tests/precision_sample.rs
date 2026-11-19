// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test precision_sample`: scheduler-side admission table.
//!
//! The frozen Python test asserts that `asyncio.gather` of 8 concurrent
//! `claim_sample(7, 100.0)` calls yields exactly one `True`; here the shared
//! table is driven sequentially, which is the same single-writer contract the
//! scheduler process provides for all workers.

use motor_coordinator_domain::precision_sample::SampleAdmissionTable;

#[test]
fn exactly_one_of_eight_workers_claims_the_window() {
    let mut table = SampleAdmissionTable::new();
    let winners = (0..8).filter(|_| table.claim(7, 100.0, 30.0)).count();
    assert_eq!(winners, 1);
}

#[test]
fn a_new_window_opens_at_the_interval_boundary() {
    let mut table = SampleAdmissionTable::new();
    assert!(table.claim(7, 100.0, 30.0));
    assert!(!table.claim(7, 129.999, 30.0));
    assert!(table.claim(7, 130.0, 30.0));
}

#[test]
fn admission_is_per_decode_instance() {
    let mut table = SampleAdmissionTable::new();
    assert!(table.claim(1, 100.0, 30.0));
    assert!(table.claim(2, 100.0, 30.0));
    assert!(!table.claim(1, 100.0, 30.0));
    assert_eq!(table.len(), 2);
}
