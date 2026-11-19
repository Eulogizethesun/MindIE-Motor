// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test log_collector_zmq`: one UTF-8 frame per line, in order; lossy
//! decoding of invalid UTF-8; `__SHUTDOWN__` is not written; the endpoint is
//! exported through `MOTOR_LOG_COLLECTOR_ADDRESS`; stop/join is clean.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use motor_rt::{LogCollector, LogPusher, MemoryLineSink, COLLECTOR_ADDRESS_ENV, SHUTDOWN_SENTINEL};

/// The endpoint environment variable is process-wide; serialise tests that
/// bind a collector so the assertion on it is stable.
static BIND_LOCK: Mutex<()> = Mutex::new(());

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
fn collector_roundtrips_utf8_lines_in_order() {
    let _guard = BIND_LOCK.lock().unwrap();
    let sink = MemoryLineSink::new();
    let mut collector =
        LogCollector::bind_with_sink("tcp://127.0.0.1:*", "merged.log", Box::new(sink.clone()))
            .expect("bind collector");
    assert!(
        collector.address().starts_with("tcp://127.0.0.1:"),
        "ephemeral port must be resolved: {}",
        collector.address()
    );
    assert_eq!(
        std::env::var(COLLECTOR_ADDRESS_ENV).expect("endpoint exported"),
        collector.address()
    );

    collector.start();
    let mut pusher = LogPusher::from_env();
    assert!(pusher.is_connected());

    pusher.emit_line("alpha line");
    pusher.emit_line("beta line");
    assert!(
        wait_until(|| sink.lines().len() >= 2, Duration::from_secs(5)),
        "collector did not receive both frames: {:?}",
        sink.lines()
    );
    assert_eq!(
        sink.lines(),
        vec!["alpha line".to_string(), "beta line".to_string()]
    );
    collector.stop(Duration::from_secs(5));
}

#[test]
fn invalid_utf8_is_lossy_and_sentinel_is_never_written() {
    let _guard = BIND_LOCK.lock().unwrap();
    let sink = MemoryLineSink::new();
    let mut collector =
        LogCollector::bind_with_sink("tcp://127.0.0.1:*", "merged.log", Box::new(sink.clone()))
            .expect("bind collector");
    collector.start();

    let context = zmq::Context::new();
    let push = context.socket(zmq::PUSH).expect("push socket");
    push.connect(collector.address()).expect("connect");
    push.send(&[0xff_u8, 0xfe][..], 0).expect("invalid frame");
    push.send(SHUTDOWN_SENTINEL, 0).expect("sentinel");
    push.send(b"tail".as_slice(), 0).expect("tail frame");

    assert!(
        wait_until(|| sink.lines().len() >= 2, Duration::from_secs(5)),
        "collector did not receive the frames: {:?}",
        sink.lines()
    );
    assert_eq!(
        sink.lines(),
        vec!["\u{FFFD}\u{FFFD}".to_string(), "tail".to_string()]
    );
    collector.stop(Duration::from_secs(5));
}

#[test]
fn stop_is_clean_without_traffic() {
    let _guard = BIND_LOCK.lock().unwrap();
    let sink = MemoryLineSink::new();
    let mut collector =
        LogCollector::bind_with_sink("tcp://127.0.0.1:*", "merged.log", Box::new(sink.clone()))
            .expect("bind collector");
    collector.start();
    let started = Instant::now();
    collector.stop(Duration::from_secs(5));
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "collector stop took too long: {:?}",
        started.elapsed()
    );
    assert!(sink.lines().is_empty());
}
