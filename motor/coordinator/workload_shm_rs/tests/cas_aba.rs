// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! CAS / ABA gate (p5): five scenarios on the Rust safe API.
//!
//! 1. expected matches → applied;
//! 2. stale expected → `Changed` (never a blind add);
//! 3. generation bump → `SlotInvalid` (ABA guard); the old handle must re-score;
//! 4. release floors at 0 and keeps `total_requests` monotonic;
//! 5. BLOCKED and invalid deltas are distinct refusals that leave tokens untouched.

use mindie_workload_shm::layout;
use mindie_workload_shm::{CasOutcome, EntrySpec, SharedLedger, SlotKey};

fn unique_name(tag: &str) -> String {
    // Keep it short: Darwin PSHMNAMLEN is 31 bytes including the leading '/'.
    format!("mwcas{}_{}", std::process::id(), tag)
}

fn ledger_with_one_entry(tag: &str, generation: u16) -> (SharedLedger, SlotKey) {
    let name = unique_name(tag);
    let mut ledger = SharedLedger::create(&name, 8).expect("create segment");
    ledger
        .snapshot(
            &[EntrySpec::live(
                1,
                10,
                layout::ROLE_PREFILL,
                generation,
                0.0,
            )],
            true,
        )
        .expect("publish snapshot");
    (ledger, SlotKey::new(1, 10, generation))
}

#[test]
fn cas_add_applies_when_expected_matches() {
    let (ledger, key) = ledger_with_one_entry("ok", 0);
    assert_eq!(
        ledger.cas_add(key, 0.0, 3.0),
        CasOutcome::Applied { active_tokens: 3.0 }
    );
    let entry = ledger.find_slot(1, 10).map(|s| ledger.entry(s).unwrap());
    let entry = entry.expect("slot exists");
    assert_eq!(entry.active_tokens, 3.0);
    assert_eq!(entry.request_count, 1, "allocation bumps in-flight count");
    assert_eq!(entry.total_requests, 1, "allocation bumps cumulative count");
    ledger.close(true);
}

#[test]
fn cas_add_reports_changed_on_stale_expected() {
    let (ledger, key) = ledger_with_one_entry("stale", 0);
    assert_eq!(
        ledger.cas_add(key, 0.0, 3.0),
        CasOutcome::Applied { active_tokens: 3.0 }
    );
    // A second writer still holding expected=0.0 must re-score, not blind-add.
    assert_eq!(
        ledger.cas_add(key, 0.0, 100.0),
        CasOutcome::Changed { current: 3.0 }
    );
    let slot = ledger.find_slot(1, 10).expect("slot");
    assert_eq!(ledger.entry(slot).unwrap().active_tokens, 3.0);
    assert_eq!(ledger.entry(slot).unwrap().total_requests, 1);
    ledger.close(true);
}

#[test]
fn cas_aba_generation_bump_invalidates_old_handle() {
    let (mut ledger, stale_key) = ledger_with_one_entry("aba", 0);
    assert_eq!(
        ledger.cas_add(stale_key, 0.0, 2.0),
        CasOutcome::Applied { active_tokens: 2.0 }
    );

    // The pair is re-published under a new lifetime: same (instance, endpoint), generation 1.
    ledger
        .snapshot(
            &[EntrySpec::live(1, 10, layout::ROLE_PREFILL, 1, 0.0)],
            true,
        )
        .expect("republish");
    let fresh_key = SlotKey::new(1, 10, 1);

    // Old handle (generation 0) must be refused: slot was recycled/re-published (ABA).
    assert_eq!(
        ledger.cas_add(stale_key, 0.0, 5.0),
        CasOutcome::SlotInvalid { current: 2.0 }
    );
    // Fresh handle works and seeds the new generation's ledger.
    assert_eq!(
        ledger.cas_add(fresh_key, 2.0, 5.0),
        CasOutcome::Applied { active_tokens: 7.0 }
    );
    ledger.close(true);
}

#[test]
fn cas_sub_floor0_never_negative_and_total_requests_is_monotonic() {
    let (ledger, key) = ledger_with_one_entry("floor", 0);
    assert_eq!(
        ledger.cas_add(key, 0.0, 5.0),
        CasOutcome::Applied { active_tokens: 5.0 }
    );
    // Release more than present: floors at 0, decrements the in-flight count once.
    assert_eq!(
        ledger.cas_sub_floor0(key, 9.0),
        CasOutcome::Applied { active_tokens: 0.0 }
    );
    let slot = ledger.find_slot(1, 10).expect("slot");
    let entry = ledger.entry(slot).unwrap();
    assert_eq!(entry.active_tokens, 0.0);
    assert_eq!(entry.request_count, 0);
    assert_eq!(
        entry.total_requests, 1,
        "release must not decrement total_requests"
    );
    ledger.close(true);
}

#[test]
fn blocked_and_invalid_delta_are_distinct_refusals() {
    let (ledger, key) = ledger_with_one_entry("blocked", 0);

    assert_eq!(
        ledger.set_blocked(1, true),
        1,
        "one live slot for instance 1"
    );
    assert_eq!(
        ledger.cas_add(key, 0.0, 1.0),
        CasOutcome::Blocked { current: 0.0 }
    );
    // The release path is not gated by BLOCKED (in-flight requests must still drain), and it
    // floors at 0 without underflowing the in-flight counter.
    assert_eq!(
        ledger.cas_sub_floor0(key, 1.0),
        CasOutcome::Applied { active_tokens: 0.0 }
    );

    assert_eq!(ledger.set_blocked(1, false), 1);
    assert_eq!(ledger.cas_add(key, 0.0, f64::NAN), CasOutcome::BadArgument);
    assert_eq!(ledger.cas_add(key, 0.0, -1.0), CasOutcome::BadArgument);
    assert_eq!(
        ledger.cas_add(key, 0.0, f64::INFINITY),
        CasOutcome::BadArgument
    );
    assert_eq!(
        ledger.cas_sub_floor0(key, f64::NAN),
        CasOutcome::BadArgument
    );

    let slot = ledger.find_slot(1, 10).expect("slot");
    let entry = ledger.entry(slot).unwrap();
    assert_eq!(entry.active_tokens, 0.0, "refusals must not write tokens");
    assert_eq!(entry.total_requests, 0);

    // A stale/unknown pair is also SlotInvalid, not a silent no-op.
    assert_eq!(
        ledger.cas_add(SlotKey::new(999, 999, 0), 0.0, 1.0),
        CasOutcome::SlotInvalid { current: 0.0 }
    );
    ledger.close(true);
}
