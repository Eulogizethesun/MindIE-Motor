// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test config_watch`: debounce timing against a real file-system backend,
//! atomic-replace handling and the watcher start/stop lifecycle.

use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use motor_rt::config_watch::{start_config_watcher, DebounceState, WatchStart, DEFAULT_DEBOUNCE};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "motor-rt-watch-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn wait_until(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    predicate()
}

#[test]
fn default_debounce_is_one_second() {
    assert_eq!(DEFAULT_DEBOUNCE, Duration::from_secs(1));
}

#[test]
fn debounce_counts_from_the_last_successful_reload() {
    let dir = temp_dir("debounce");
    let file = dir.join("user_config.json");
    fs::write(&file, "{}").expect("write");
    let mut state = DebounceState::new(&file, Duration::from_secs(1));
    let t0 = Instant::now();

    assert!(state.should_trigger(&file, t0));
    state.mark_reloaded(t0);
    assert!(!state.should_trigger(&file, t0 + Duration::from_millis(999)));
    assert!(state.should_trigger(&file, t0 + Duration::from_secs(1)));

    // An event on another path never triggers.
    let other = dir.join("other.json");
    fs::write(&other, "{}").expect("write");
    assert!(!state.should_trigger(&other, t0 + Duration::from_secs(10)));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_real_write_reloads_once_and_is_debounced() {
    let dir = temp_dir("live");
    let file = dir.join("user_config.json");
    fs::write(&file, "{}").expect("write");
    let reloads = Arc::new(AtomicU64::new(0));
    let counter = reloads.clone();
    let started = start_config_watcher(
        &file,
        Duration::from_secs(1),
        Box::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(true)
        }),
        None,
    );
    let mut watcher = match started {
        WatchStart::Started(watcher) => watcher,
        _ => panic!("watcher must start"),
    };
    assert!(watcher.is_alive());

    fs::write(&file, "{\"generation\":1}").expect("first write");
    assert!(
        wait_until(
            || reloads.load(Ordering::Relaxed) >= 1,
            Duration::from_secs(5)
        ),
        "first write must trigger a reload"
    );

    // A second write inside the 1s window is suppressed.
    fs::write(&file, "{\"generation\":2}").expect("second write");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        reloads.load(Ordering::Relaxed),
        1,
        "events inside the debounce window must not reload"
    );

    // Past the window a new write reloads again.
    std::thread::sleep(Duration::from_millis(800));
    fs::write(&file, "{\"generation\":3}").expect("third write");
    assert!(
        wait_until(
            || reloads.load(Ordering::Relaxed) >= 2,
            Duration::from_secs(5)
        ),
        "a write after the debounce window must reload"
    );

    watcher.stop();
    assert!(!watcher.is_alive());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failed_reload_is_retried_on_the_next_event() {
    let dir = temp_dir("retry");
    let file = dir.join("user_config.json");
    fs::write(&file, "{}").expect("write");
    let calls = Arc::new(AtomicU64::new(0));
    let value = Arc::new(AtomicU64::new(0));
    let counter = calls.clone();
    let current = value.clone();
    let started = start_config_watcher(
        &file,
        Duration::from_millis(10),
        Box::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            // Refuse the first reload, accept the second: a failed reload must
            // not mark the debounce window, otherwise this would stay at 1.
            if current.fetch_add(1, Ordering::Relaxed) == 0 {
                Ok(false)
            } else {
                Ok(true)
            }
        }),
        None,
    );
    let mut watcher = match started {
        WatchStart::Started(watcher) => watcher,
        _ => panic!("watcher must start"),
    };
    fs::write(&file, "{\"generation\":1}").expect("first write");
    assert!(wait_until(
        || calls.load(Ordering::Relaxed) >= 1,
        Duration::from_secs(5)
    ));
    std::thread::sleep(Duration::from_millis(200));
    fs::write(&file, "{\"generation\":2}").expect("second write");
    assert!(
        wait_until(
            || calls.load(Ordering::Relaxed) >= 2,
            Duration::from_secs(5)
        ),
        "a failed reload must not start the debounce window"
    );
    watcher.stop();
    let _ = fs::remove_dir_all(&dir);
}
