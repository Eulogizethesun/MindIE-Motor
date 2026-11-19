// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Standalone registration identity (`coordinator/register.py`).
//!
//! Instance ids are derived from `role + complete endpoint group` so the same
//! group can be added and deleted without remembering numeric ids. The id is a
//! dedicated int32 namespace: `0x4000_0000 | (crc32(identity) & 0x3FFF_FFFF)`.
//! The mask keeps the id inside `[0x4000_0000, 0x7FFF_FFFF]`, disjoint from
//! controller-assigned ids; two identities that differ only above the 30-bit
//! CRC boundary therefore collide by construction (a documented limit of the
//! registration tool, not of routing).
//!
//! Endpoint groups are sorted by `(ip, numeric port)` before hashing, so CLI
//! input order does not change the id.

/// High bit marking a standalone (register-tool) id.
pub const STANDALONE_ID_NAMESPACE: i64 = 0x4000_0000;
/// 30-bit CRC payload mask.
pub const STANDALONE_ID_MASK: u32 = 0x3FFF_FFFF;

/// CRC-32 (IEEE 802.3, reflected polynomial `0xEDB88320`), matching
/// `zlib.crc32`.
#[must_use]
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Parse `IP:PORT`; the port must be all digits (Python `str.isdigit()`).
pub fn parse_endpoint(raw: &str) -> Result<(String, String), String> {
    let raw = raw.trim();
    let Some((ip, port)) = raw.rsplit_once(':') else {
        return Err(format!("invalid endpoint '{raw}', expected IP:PORT"));
    };
    if ip.is_empty() || port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("invalid endpoint '{raw}', expected IP:PORT"));
    }
    Ok((ip.to_string(), port.to_string()))
}

/// Parse a comma-separated endpoint group into deterministic order.
pub fn parse_endpoint_group(group: &str) -> Result<Vec<(String, String)>, String> {
    let mut endpoints = Vec::new();
    for raw in group.split(',') {
        if raw.trim().is_empty() {
            continue;
        }
        endpoints.push(parse_endpoint(raw)?);
    }
    if endpoints.is_empty() {
        return Err(format!("empty endpoint group '{group}'"));
    }
    endpoints.sort_by(|left, right| {
        left.0.cmp(&right.0).then_with(|| {
            let left_port = left.1.parse::<u64>().unwrap_or(0);
            let right_port = right.1.parse::<u64>().unwrap_or(0);
            left_port.cmp(&right_port)
        })
    });
    Ok(endpoints)
}

fn identity(role: &str, endpoints: &[(String, String)]) -> String {
    let mut parts = vec![role.to_string()];
    parts.extend(endpoints.iter().map(|(ip, port)| format!("{ip}:{port}")));
    parts.join("|")
}

/// Derive the standalone instance id from an already-parsed endpoint group.
#[must_use]
pub fn derive_instance_id_from_endpoints(role: &str, endpoints: &[(String, String)]) -> i64 {
    let digest = crc32(identity(role, endpoints).as_bytes()) & STANDALONE_ID_MASK;
    STANDALONE_ID_NAMESPACE | i64::from(digest)
}

/// Derive the standalone instance id from a raw endpoint group.
pub fn derive_instance_id(role: &str, group: &str) -> Result<i64, String> {
    let endpoints = parse_endpoint_group(group)?;
    Ok(derive_instance_id_from_endpoints(role, &endpoints))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_zlib_vectors() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(
            crc32(b"The quick brown fox jumps over the lazy dog"),
            0x414F_A339
        );
    }

    #[test]
    fn endpoint_groups_sort_by_ip_then_numeric_port() {
        let group =
            parse_endpoint_group("10.10.0.12:8000,10.10.0.11:900,10.10.0.11:1000").expect("group");
        assert_eq!(
            group,
            vec![
                ("10.10.0.11".to_string(), "900".to_string()),
                ("10.10.0.11".to_string(), "1000".to_string()),
                ("10.10.0.12".to_string(), "8000".to_string()),
            ]
        );
        assert!(parse_endpoint_group(" , ").is_err());
        assert!(parse_endpoint("nope").is_err());
        assert!(parse_endpoint("ip:port").is_err());
    }

    #[test]
    fn derived_ids_stay_inside_the_standalone_namespace() {
        let cases = [
            ("prefill", "10.10.0.11:8000", 1_166_527_670_i64),
            (
                "prefill",
                "10.10.0.12:8000,10.10.0.11:8000",
                1_257_242_435_i64,
            ),
            ("decode", "10.10.0.12:8000", 1_148_213_572_i64),
            // crc32 above the 30-bit mask exercises truncation.
            ("prefill", "127.0.0.1:1", 1_645_592_822_i64),
            (
                "decode",
                "10.10.0.12:8000,10.10.0.13:8001",
                1_730_611_400_i64,
            ),
            ("prefill", "0.0.0.0:65535", 1_915_870_494_i64),
        ];
        for (role, group, expected) in cases {
            let id = derive_instance_id(role, group).expect("id");
            assert_eq!(id, expected, "{role} {group}");
            assert!(id >= STANDALONE_ID_NAMESPACE);
            assert!(id <= 0x7FFF_FFFF);
        }
    }

    #[test]
    fn endpoint_order_does_not_change_the_id() {
        let first = derive_instance_id("prefill", "10.10.0.11:8000,10.10.0.12:8000").expect("id");
        let second = derive_instance_id("prefill", "10.10.0.12:8000,10.10.0.11:8000").expect("id");
        assert_eq!(first, second);
        let decode = derive_instance_id("decode", "10.10.0.11:8000,10.10.0.12:8000").expect("id");
        assert_ne!(first, decode);
    }
}
