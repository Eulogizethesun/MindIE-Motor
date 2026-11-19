// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! IP/port helpers mirrored from `motor/common/utils/ip.py`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Parse an IPv4 literal.
#[must_use]
pub fn parse_ipv4(value: &str) -> Option<Ipv4Addr> {
    value.parse::<Ipv4Addr>().ok()
}

/// Parse an IP literal (v4 or v6, including scope-less literals).
#[must_use]
pub fn parse_ip(value: &str) -> Option<IpAddr> {
    value.parse::<IpAddr>().ok()
}

/// Whether the literal is a multicast address.
#[must_use]
pub fn is_multicast(value: &str) -> bool {
    match parse_ip(value) {
        Some(IpAddr::V4(ip)) => ip.is_multicast(),
        Some(IpAddr::V6(ip)) => ip.is_multicast(),
        None => false,
    }
}

/// Python `ip_valid_check`: parse to an IP and reject multicast.
///
/// # Errors
/// Returns the Python-compatible message for unparsable or multicast input.
pub fn ip_valid_check(value: &str) -> Result<(), String> {
    if parse_ip(value).is_none() {
        return Err(format!("{value} parse to ip failed"));
    }
    if is_multicast(value) {
        return Err(format!("{value} is multicast ip"));
    }
    Ok(())
}

/// Python `port_valid_check`: 1024..=65535.
///
/// # Errors
/// Returns the Python-compatible message.
pub fn port_valid_check(port: i64) -> Result<(), String> {
    if !(1024..=65535).contains(&port) {
        return Err(format!("{port} port must be between 1024 and 65535"));
    }
    Ok(())
}

/// Whether the value parses as an IPv6 literal.
#[must_use]
pub fn is_valid_ipv6_address(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.parse::<Ipv6Addr>().is_ok())
}

/// Build `ip:port`, bracketing IPv6 literals.
///
/// # Errors
/// Returns the Python-compatible message for an empty IP.
pub fn build_endpoint(ip: Option<&str>, port: i64) -> Result<String, String> {
    let ip = ip
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "ip must not be empty".to_string())?;
    if is_valid_ipv6_address(Some(ip)) {
        Ok(format!("[{ip}]:{port}"))
    } else {
        Ok(format!("{ip}:{port}"))
    }
}
