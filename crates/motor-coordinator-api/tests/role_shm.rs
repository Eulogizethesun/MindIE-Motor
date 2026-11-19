// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p18: daemon-owned role SHM writer — 9-byte layout, role bytes, heartbeat,
//! takeover, stale-region recreation and `SIGKILL` residue semantics.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_config::{
    ROLE_SHM_ISOLATED, ROLE_SHM_MASTER, ROLE_SHM_NAME, ROLE_SHM_SIZE, ROLE_SHM_STANDBY,
};
use motor_coordinator_api::process::RoleShmWriter;
use motor_coordinator_api::role_shm::RoleShmReader;
use motor_coordinator_domain::probe::DaemonLivenessProvider;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("motor-p18-roleshm-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

type LogLines = Arc<Mutex<Vec<String>>>;
type LogCapture = (LogLines, Box<dyn FnMut(&str) + Send>);

fn logs() -> LogCapture {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&lines);
    let log: Box<dyn FnMut(&str) + Send> =
        Box::new(move |line: &str| sink.lock().expect("logs").push(line.to_string()));
    (lines, log)
}

fn make_writer(dir: &Path, clock_ns: u64, master: bool) -> RoleShmWriter {
    RoleShmWriter::new(ROLE_SHM_NAME, Duration::ZERO, master)
        .with_root(dir)
        .with_clock(Arc::new(move || clock_ns))
}

#[test]
fn region_layout_is_one_role_byte_and_eight_little_endian_heartbeat_bytes() {
    let dir = temp_dir("layout");
    let mut writer = make_writer(&dir, 7_000_000_000, false);
    writer.start().expect("start");
    assert_eq!(
        writer.payload().expect("payload"),
        motor_config::role_shm::encode_role_shm(ROLE_SHM_STANDBY, 7_000_000_000)
    );

    for (role, expected) in [
        (ROLE_SHM_MASTER, ROLE_SHM_MASTER),
        (ROLE_SHM_ISOLATED, ROLE_SHM_ISOLATED),
        (ROLE_SHM_STANDBY, ROLE_SHM_STANDBY),
    ] {
        writer.write_role(role).expect("write role");
        let payload = writer.payload().expect("payload");
        assert_eq!(payload[0], expected);
        assert_eq!(
            u64::from_le_bytes(payload[1..ROLE_SHM_SIZE].try_into().expect("heartbeat")),
            7_000_000_000
        );
    }
    writer.stop().expect("stop");
    assert!(!dir.join(ROLE_SHM_NAME).exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_existing_region_is_taken_over_after_a_restart() {
    let dir = temp_dir("takeover");
    let path = dir.join(ROLE_SHM_NAME);
    std::fs::write(&path, motor_config::role_shm::encode_role_shm(0, 111)).expect("seed");
    let (lines, log) = logs();
    let mut writer = make_writer(&dir, 222, true).with_log(log);
    writer.start().expect("start");
    let payload = writer.payload().expect("payload");
    assert_eq!(payload[0], ROLE_SHM_MASTER);
    assert_eq!(
        u64::from_le_bytes(payload[1..ROLE_SHM_SIZE].try_into().expect("heartbeat")),
        222
    );
    let lines = lines.lock().expect("logs").clone();
    assert!(lines.iter().any(|line| line.contains(
        "Daemon role shm attached to existing: name=coordinator_standby_role size=9 (take over after restart)"
    )));
    writer.stop().expect("stop");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_short_stale_region_is_unlinked_and_recreated() {
    let dir = temp_dir("short");
    let path = dir.join(ROLE_SHM_NAME);
    std::fs::write(&path, b"oops").expect("seed short region");
    let (lines, log) = logs();
    let mut writer = make_writer(&dir, 333, true).with_log(log);
    writer.start().expect("start");
    assert_eq!(
        std::fs::metadata(&path).expect("metadata").len() as usize,
        ROLE_SHM_SIZE
    );
    let lines = lines.lock().expect("logs").clone();
    assert!(lines
        .iter()
        .any(|line| line.contains("Removed stale role shm name=coordinator_standby_role size=4")));
    writer.stop().expect("stop");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_heartbeat_thread_advances_the_clock_value() {
    let dir = temp_dir("heartbeat");
    let clock = Arc::new(AtomicU64::new(1_000));
    let sink = Arc::clone(&clock);
    let mut writer = RoleShmWriter::new(ROLE_SHM_NAME, Duration::from_millis(20), true)
        .with_root(&dir)
        .with_clock(Arc::new(move || {
            sink.fetch_add(1_000, Ordering::SeqCst) + 1_000
        }));
    writer.start().expect("start");
    std::thread::sleep(Duration::from_millis(120));
    let payload = writer.payload().expect("payload");
    let heartbeat = u64::from_le_bytes(payload[1..ROLE_SHM_SIZE].try_into().expect("heartbeat"));
    assert!(heartbeat > 1_000, "heartbeat did not advance: {heartbeat}");
    assert_ne!(clock.load(Ordering::SeqCst), 1_000);
    writer.stop().expect("stop");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sigkill_residue_keeps_a_frozen_heartbeat_that_goes_stale() {
    let dir = temp_dir("residue");
    let mut writer = make_writer(&dir, 5_000_000_000, true);
    writer.start().expect("start");
    writer.write_role(ROLE_SHM_MASTER).expect("role");
    // Dropping without `stop()` models `SIGKILL`: no unlink, no final write.
    drop(writer);
    assert!(dir.join(ROLE_SHM_NAME).exists());

    let fresh = RoleShmReader::new(None)
        .with_root(&dir)
        .with_stale_sec(5.0)
        .with_clock(Box::new(|| 5_000_000_000));
    let result = fresh.read_role_and_heartbeat();
    assert!(result.is_master);
    assert!(!result.heartbeat_stale);

    let later = RoleShmReader::new(None)
        .with_root(&dir)
        .with_stale_sec(5.0)
        .with_clock(Box::new(|| 5_000_000_000 + 6_000_000_000));
    assert!(later.read_role_and_heartbeat().heartbeat_stale);

    // A restarted daemon takes the residual region over instead of unlinking it.
    let mut restarted = make_writer(&dir, 9_000_000_000, true);
    restarted.start().expect("takeover");
    assert_eq!(
        u64::from_le_bytes(
            restarted.payload().expect("payload")[1..ROLE_SHM_SIZE]
                .try_into()
                .expect("heartbeat")
        ),
        9_000_000_000
    );
    restarted.stop().expect("stop");
    let _ = std::fs::remove_dir_all(dir);
}
