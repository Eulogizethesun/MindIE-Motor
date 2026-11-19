// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Coordinator role SHM constants (`motor/config/coordinator.py:130-138`).
//!
//! Byte 0 carries the role (`MASTER`/`STANDBY`/`ISOLATED`); bytes 1..=8 carry
//! the little-endian heartbeat sequence. Daemon and management paths share
//! these constants so they cannot drift.

/// SHM region name shared by the Coordinator daemon and management server.
pub const ROLE_SHM_NAME: &str = "coordinator_standby_role";
/// Total region size: 1 role byte + 8 heartbeat bytes.
pub const ROLE_SHM_SIZE: usize = 9;
/// Byte 0 value when this node is master.
pub const ROLE_SHM_MASTER: u8 = 1;
/// Byte 0 value when standby or unknown.
pub const ROLE_SHM_STANDBY: u8 = 0;
/// Byte 0 value when the lock renew failed and the node must leave service.
pub const ROLE_SHM_ISOLATED: u8 = 2;
/// Heartbeat write interval in seconds.
pub const ROLE_HEARTBEAT_INTERVAL_SEC: f64 = 2.0;
/// Heartbeat staleness threshold in seconds.
pub const ROLE_HEARTBEAT_STALE_SEC: f64 = 5.0;

/// Encode the role byte plus a heartbeat sequence into the 9-byte payload.
#[must_use]
pub fn encode_role_shm(role: u8, heartbeat: u64) -> [u8; ROLE_SHM_SIZE] {
    let mut payload = [0_u8; ROLE_SHM_SIZE];
    payload[0] = role;
    payload[1..].copy_from_slice(&heartbeat.to_le_bytes());
    payload
}

/// Decode the role byte and heartbeat sequence.
#[must_use]
pub fn decode_role_shm(payload: &[u8; ROLE_SHM_SIZE]) -> (u8, u64) {
    let mut heartbeat = [0_u8; 8];
    heartbeat.copy_from_slice(&payload[1..]);
    (payload[0], u64::from_le_bytes(heartbeat))
}
