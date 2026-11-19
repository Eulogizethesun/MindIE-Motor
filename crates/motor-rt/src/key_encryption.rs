// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! API-key encryption, ported from `motor/common/http/key_encryption.py`.
//!
//! The only built-in algorithm is `PBKDF2_SHA256`; the stored format is
//! `salt:iterations:hex(derived_key)` with a 32-byte derived key. The salt is
//! a hex string (the Python side generates 16 random bytes via
//! `secrets.token_hex(16)`), and verification is a constant-time comparison of
//! the derived key.
//!
//! Semantics preserved from Python:
//!
//! * an empty plain key raises `ValueError("Plain key cannot be empty")`;
//! * a missing salt generates a fresh one;
//! * verification returns `false` for empty input, malformed records and
//!   non-numeric iteration counts (never panics);
//! * `verify_api_key_against_valid_keys` short-circuits on the first match.

use std::fmt;

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

/// Name of the built-in algorithm (`get_algorithm_name`).
pub const PBKDF2_SHA256: &str = "PBKDF2_SHA256";
/// Default PBKDF2 iteration count.
pub const DEFAULT_ITERATIONS: u32 = 100_000;
/// Derived key length in bytes (`dklen=32`).
pub const DERIVED_KEY_LEN: usize = 32;
/// Salt length in bytes before hex encoding (`token_hex(16)`).
pub const SALT_BYTES: usize = 16;

/// Failure to encrypt a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyEncryptionError {
    /// `Plain key cannot be empty`.
    EmptyPlainKey,
    /// The configured algorithm is not registered.
    UnsupportedAlgorithm(String),
    /// The salt or iteration count cannot be derived.
    InvalidRecord(String),
    /// The operating system refused to provide randomness.
    Entropy(String),
}

impl fmt::Display for KeyEncryptionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPlainKey => formatter.write_str("Plain key cannot be empty"),
            Self::UnsupportedAlgorithm(name) => write!(
                formatter,
                "Unsupported encryption algorithm: {name}. Supported: [\"{PBKDF2_SHA256}\"]"
            ),
            Self::InvalidRecord(detail) => formatter.write_str(detail),
            Self::Entropy(detail) => write!(formatter, "failed to generate salt: {detail}"),
        }
    }
}

impl std::error::Error for KeyEncryptionError {}

/// Generate a random salt as a lowercase hex string (`secrets.token_hex(16)`).
///
/// # Errors
/// Returns [`KeyEncryptionError::Entropy`] when the OS random source fails.
pub fn generate_salt() -> Result<String, KeyEncryptionError> {
    let mut bytes = [0u8; SALT_BYTES];
    getrandom::getrandom(&mut bytes)
        .map_err(|error| KeyEncryptionError::Entropy(error.to_string()))?;
    Ok(hex::encode(bytes))
}

/// PBKDF2-HMAC-SHA256 of `plain_key` with `salt` and `iterations`.
#[must_use]
pub fn derive_key(plain_key: &str, salt: &str, iterations: u32) -> String {
    let mut derived = [0u8; DERIVED_KEY_LEN];
    pbkdf2::pbkdf2_hmac::<Sha256>(
        plain_key.as_bytes(),
        salt.as_bytes(),
        iterations,
        &mut derived,
    );
    hex::encode(derived)
}

/// Encrypt `plain_key` using PBKDF2-SHA256.
///
/// # Errors
/// Returns [`KeyEncryptionError::EmptyPlainKey`] for an empty key and
/// [`KeyEncryptionError::Entropy`] when `salt` is `None` and randomness fails.
pub fn encrypt_key(
    plain_key: &str,
    salt: Option<&str>,
    iterations: u32,
) -> Result<String, KeyEncryptionError> {
    if plain_key.is_empty() {
        return Err(KeyEncryptionError::EmptyPlainKey);
    }
    let owned_salt;
    let salt = match salt {
        Some(value) if !value.is_empty() => value,
        _ => {
            owned_salt = generate_salt()?;
            owned_salt.as_str()
        }
    };
    let derived = derive_key(plain_key, salt, iterations);
    Ok(format!("{salt}:{iterations}:{derived}"))
}

/// Extract the stored salt from `salt:iterations:hash`.
///
/// # Errors
/// Returns [`KeyEncryptionError::InvalidRecord`] when the record does not have
/// exactly three colon-separated parts.
pub fn get_salt(encrypted_key: &str) -> Result<String, KeyEncryptionError> {
    let mut parts = encrypted_key.splitn(3, ':');
    let (Some(salt), Some(_iterations), Some(_hash)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(KeyEncryptionError::InvalidRecord(
            "Invalid encrypted key format".to_string(),
        ));
    };
    Ok(salt.to_string())
}

/// Constant-time byte comparison (`hmac.compare_digest`).
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    difference == 0
}

/// Verify a plain key against a stored record.
///
/// Mirrors `PBKDF2KeyEncryption.verify_key`: malformed records and unparsable
/// iteration counts are a verification failure, never an error.
#[must_use]
pub fn verify_key(plain_key: &str, encrypted_key: &str) -> bool {
    if plain_key.is_empty() || encrypted_key.is_empty() {
        return false;
    }
    let mut parts = encrypted_key.splitn(3, ':');
    let (Some(stored_salt), Some(stored_iterations), Some(stored_hash)) =
        (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let Ok(iterations) = stored_iterations.parse::<u32>() else {
        return false;
    };
    let computed = derive_key(plain_key, stored_salt, iterations);
    constant_time_eq(computed.as_bytes(), stored_hash.as_bytes())
}

/// Verify a plain key against any stored record.
#[must_use]
pub fn verify_key_against_valid_keys(plain_key: &str, valid_keys: &[String]) -> bool {
    valid_keys
        .iter()
        .any(|encrypted| verify_key(plain_key, encrypted))
}

/// Encrypt with the default algorithm and a fresh salt.
///
/// # Errors
/// Propagates [`KeyEncryptionError`] from [`encrypt_key`].
pub fn encrypt_api_key(plain_key: &str) -> Result<String, KeyEncryptionError> {
    encrypt_key(plain_key, None, DEFAULT_ITERATIONS)
}

/// Verify with the default algorithm.
#[must_use]
pub fn verify_api_key(plain_key: &str, encrypted_key: &str) -> bool {
    verify_key(plain_key, encrypted_key)
}

/// Supported algorithm names (`get_supported_algorithms`).
#[must_use]
pub fn supported_algorithms() -> Vec<&'static str> {
    vec![PBKDF2_SHA256]
}

/// HMAC-SHA256 helper kept public for callers that need the same digest.
#[must_use]
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(message);
    mac.finalize().into_bytes().to_vec()
}

/// SHA-256 digest helper.
#[must_use]
pub fn sha256_hex(message: &[u8]) -> String {
    hex::encode(Sha256::digest(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_key_matches_python_pbkdf2_vector() {
        // Generated by Python: hashlib.pbkdf2_hmac('sha256', b'k', b'salt', 1000, dklen=32).hex()
        assert_eq!(
            derive_key("k", "salt", 1000),
            "fe2731a5a4945837373f298f2dd52c92d0e187f0bcf17c387af3ef9cb23696f6"
        );
    }

    #[test]
    fn empty_plain_key_is_rejected() {
        assert_eq!(
            encrypt_key("", Some("salt"), 10),
            Err(KeyEncryptionError::EmptyPlainKey)
        );
        assert!(!verify_key("", "salt:1:deadbeef"));
    }

    #[test]
    fn malformed_records_fail_verification() {
        assert!(!verify_key("k", ""));
        assert!(!verify_key("k", "onlysalt"));
        assert!(!verify_key("k", "salt:not-a-number:deadbeef"));
    }

    #[test]
    fn get_salt_splits_on_colons() {
        assert_eq!(get_salt("salt:100:deadbeef").unwrap(), "salt");
        assert!(get_salt("salt:100").is_err());
    }
}
