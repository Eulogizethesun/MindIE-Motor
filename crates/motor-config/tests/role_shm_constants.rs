// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test role_shm_constants`: frozen Coordinator role-SHM layout.
//!
//! Byte 0 is the role (`MASTER=1`, `STANDBY=0`, `ISOLATED=2`); bytes 1..=8
//! carry the little-endian heartbeat. The stale threshold is 5.0s and the
//! write interval 2.0s. These values are shared with the Python daemon, so a
//! drift silently breaks master/standby isolation.

use motor_config::role_shm::{
    decode_role_shm, encode_role_shm, ROLE_HEARTBEAT_INTERVAL_SEC, ROLE_HEARTBEAT_STALE_SEC,
    ROLE_SHM_ISOLATED, ROLE_SHM_MASTER, ROLE_SHM_NAME, ROLE_SHM_SIZE, ROLE_SHM_STANDBY,
};

#[test]
fn frozen_names_sizes_and_byte_values() {
    assert_eq!(ROLE_SHM_NAME, "coordinator_standby_role");
    assert_eq!(ROLE_SHM_SIZE, 9);
    assert_eq!(ROLE_SHM_MASTER, 1);
    assert_eq!(ROLE_SHM_STANDBY, 0);
    assert_eq!(ROLE_SHM_ISOLATED, 2);
    assert_eq!(ROLE_HEARTBEAT_INTERVAL_SEC, 2.0);
    assert_eq!(ROLE_HEARTBEAT_STALE_SEC, 5.0);
}

#[test]
fn payload_round_trips_role_and_little_endian_heartbeat() {
    let payload = encode_role_shm(ROLE_SHM_MASTER, 0x0102_0304_0506_0708);
    assert_eq!(payload.len(), ROLE_SHM_SIZE);
    assert_eq!(payload[0], ROLE_SHM_MASTER);
    assert_eq!(
        &payload[1..],
        &[0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]
    );
    assert_eq!(
        decode_role_shm(&payload),
        (ROLE_SHM_MASTER, 0x0102_0304_0506_0708)
    );

    let standby = encode_role_shm(ROLE_SHM_STANDBY, 0);
    assert_eq!(decode_role_shm(&standby), (ROLE_SHM_STANDBY, 0));

    let isolated = encode_role_shm(ROLE_SHM_ISOLATED, 42);
    assert_eq!(isolated[0], 2);
    assert_eq!(decode_role_shm(&isolated), (ROLE_SHM_ISOLATED, 42));
}
