// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! IPv4/IPv6 helpers ported from `motor/common/utils/net.py`.
//!
//! The family decision is literal-driven: only a valid IPv6 literal selects
//! IPv6; domain names, `localhost` and the empty string stay IPv4 so existing
//! clusters keep their behaviour. `format_host` wraps IPv6 literals in
//! brackets without normalising them, matching the Python helper.

use std::fmt;
use std::net::IpAddr;

/// Address family selected for a host literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressFamily {
    V4,
    V6,
}

impl AddressFamily {
    /// True when the family is IPv6 (`AF_INET6` at bind time).
    #[must_use]
    pub fn is_ipv6(self) -> bool {
        matches!(self, Self::V6)
    }
}

/// Validation error for [`normalize_ip_address`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetError {
    input: String,
}

impl fmt::Display for NetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Mirrors `ValueError: '<value>' does not appear to be an IPv4 or IPv6 address`.
        write!(
            formatter,
            "'{}' does not appear to be an IPv4 or IPv6 address",
            self.input
        )
    }
}

impl std::error::Error for NetError {}

fn strip_brackets(host: &str) -> &str {
    if host.len() >= 2 && host.starts_with('[') && host.ends_with(']') {
        &host[1..host.len() - 1]
    } else {
        host
    }
}

fn parse_literal(host: &str) -> Option<IpAddr> {
    let stripped = strip_brackets(host);
    stripped.parse::<IpAddr>().ok()
}

/// Validate and normalize an IPv4 or IPv6 literal.
///
/// The output uses the canonical `ipaddress` rendering (compressed lowercase
/// IPv6, dotted IPv4), matching `str(ipaddress.ip_address(...))`.
///
/// # Errors
/// Returns [`NetError`] when the value is not an IP literal.
pub fn normalize_ip_address(address: &str) -> Result<String, NetError> {
    let stripped = strip_brackets(address.trim());
    match stripped.parse::<IpAddr>() {
        Ok(ip) => Ok(ip.to_string()),
        Err(_) => Err(NetError {
            input: address.to_string(),
        }),
    }
}

/// Whether the literal is an IPv6 address.
#[must_use]
pub fn is_ipv6_literal(host: &str) -> bool {
    matches!(parse_literal(host), Some(IpAddr::V6(_)))
}

/// Pick the address family for `host`.
///
/// Non-literal hosts (domain names, `localhost`, empty string) default to
/// IPv4 for backward compatibility.
#[must_use]
pub fn detect_family(host: &str) -> AddressFamily {
    if is_ipv6_literal(host) {
        AddressFamily::V6
    } else {
        AddressFamily::V4
    }
}

/// Whether `host` is the IPv4 or IPv6 unspecified address.
#[must_use]
pub fn is_unspecified_host(host: &str) -> bool {
    match parse_literal(host) {
        Some(IpAddr::V4(ip)) => ip.is_unspecified(),
        Some(IpAddr::V6(ip)) => ip.is_unspecified(),
        None => false,
    }
}

/// Wrap an IPv6 literal in brackets so it is safe to embed in URLs.
///
/// Already-bracketed input is returned unchanged (the Python helper checks the
/// bracket characters, not the literal).
#[must_use]
pub fn format_host(host: &str) -> String {
    if host.is_empty() {
        return String::new();
    }
    if host.len() >= 2 && host.starts_with('[') && host.ends_with(']') {
        return host.to_string();
    }
    if is_ipv6_literal(host) {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// Build an RFC 3986 `host:port` string for URLs or socket targets.
#[must_use]
pub fn format_address<P: fmt::Display>(host: &str, port: P) -> String {
    format!("{}:{}", format_host(host), port)
}

/// Reverse of [`format_address`].
///
/// Returns `(host, port)`; the port is empty when the input has no port.
/// Accepts `host:port`, `[v6]:port` and bare hosts. Unbracketed IPv6 literals
/// stay host-only so the last hextet is not mistaken for a port.
#[must_use]
pub fn split_address(address: &str) -> (String, String) {
    if address.is_empty() {
        return (String::new(), String::new());
    }
    if let Some(rest) = address.strip_prefix('[') {
        return match rest.find(']') {
            None => (address.to_string(), String::new()),
            Some(index) => {
                let host = &rest[..index];
                let after = &rest[index + 1..];
                (
                    host.to_string(),
                    after.strip_prefix(':').unwrap_or("").to_string(),
                )
            }
        };
    }
    match address.rfind(':') {
        None => (address.to_string(), String::new()),
        Some(index) => {
            let host = &address[..index];
            let port = &address[index + 1..];
            let numeric_port = !port.is_empty() && port.chars().all(|c| c.is_ascii_digit());
            if numeric_port && is_ipv6_literal(host) {
                return (host.to_string(), port.to_string());
            }
            if is_ipv6_literal(address) {
                return (address.to_string(), String::new());
            }
            (host.to_string(), port.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_matches_ipaddress_rendering() {
        assert_eq!(normalize_ip_address("127.0.0.1").unwrap(), "127.0.0.1");
        assert_eq!(normalize_ip_address("2001:0DB8::1").unwrap(), "2001:db8::1");
        assert_eq!(normalize_ip_address("[::1]").unwrap(), "::1");
        assert_eq!(normalize_ip_address("  10.0.0.1  ").unwrap(), "10.0.0.1");
        assert_eq!(
            normalize_ip_address("::ffff:1.2.3.4").unwrap(),
            "::ffff:1.2.3.4"
        );
        assert_eq!(
            normalize_ip_address("not-an-ip").unwrap_err().to_string(),
            "'not-an-ip' does not appear to be an IPv4 or IPv6 address"
        );
        assert_eq!(
            normalize_ip_address("").unwrap_err().to_string(),
            "'' does not appear to be an IPv4 or IPv6 address"
        );
    }

    #[test]
    fn family_is_literal_driven() {
        assert_eq!(detect_family("127.0.0.1"), AddressFamily::V4);
        assert_eq!(detect_family("0.0.0.0"), AddressFamily::V4);
        assert_eq!(detect_family("::1"), AddressFamily::V6);
        assert_eq!(detect_family("[::1]"), AddressFamily::V6);
        assert_eq!(detect_family("2001:0DB8::1"), AddressFamily::V6);
        assert_eq!(detect_family("localhost"), AddressFamily::V4);
        assert_eq!(detect_family(""), AddressFamily::V4);
        assert_eq!(detect_family("not-an-ip"), AddressFamily::V4);
        assert!(AddressFamily::V6.is_ipv6());
        assert!(!AddressFamily::V4.is_ipv6());
    }

    #[test]
    fn unspecified_matches_python() {
        assert!(is_unspecified_host("0.0.0.0"));
        assert!(is_unspecified_host("::"));
        assert!(!is_unspecified_host("::1"));
        assert!(!is_unspecified_host("::ffff:1.2.3.4"));
        assert!(!is_unspecified_host("127.0.0.1"));
        assert!(!is_unspecified_host("not-an-ip"));
        assert!(!is_unspecified_host(""));
    }

    #[test]
    fn format_host_preserves_the_literal() {
        assert_eq!(format_host(""), "");
        assert_eq!(format_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(format_host("2001:0DB8::1"), "[2001:0DB8::1]");
        assert_eq!(format_host("[::1]"), "[::1]");
        assert_eq!(format_host("not-an-ip"), "not-an-ip");
    }

    #[test]
    fn format_address_uses_brackets_only_for_v6() {
        assert_eq!(format_address("::1", 80), "[::1]:80");
        assert_eq!(format_address("[::1]", "80"), "[::1]:80");
        assert_eq!(format_address("", 0), ":0");
        assert_eq!(format_address("10.0.0.1", 8080), "10.0.0.1:8080");
    }

    #[test]
    fn split_address_matches_the_python_reference() {
        let cases = [
            ("host:8080", ("host", "8080")),
            ("host", ("host", "")),
            ("[::1]:8080", ("::1", "8080")),
            ("[::1]", ("::1", "")),
            ("[::1]x", ("::1", "")),
            ("::1", ("::1", "")),
            ("::2", ("::2", "")),
            ("f::1", ("f::1", "")),
            ("2001:db8::1", ("2001:db8::1", "")),
            ("2001:db8::1:8080", ("2001:db8::1", "8080")),
            ("[2001:db8::1]:9000", ("2001:db8::1", "9000")),
            ("", ("", "")),
            ("a:b:c", ("a:b", "c")),
            ("[bad]", ("bad", "")),
        ];
        for (input, expected) in cases {
            let (host, port) = split_address(input);
            assert_eq!(
                (host.as_str(), port.as_str()),
                expected,
                "split_address({input:?})"
            );
        }
    }
}
