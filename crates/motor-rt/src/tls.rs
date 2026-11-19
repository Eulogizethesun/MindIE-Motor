// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Strict certificate validation, ported from `motor/common/http/cert_util.py`.
//!
//! The Python implementation loads certificates with pyOpenSSL and performs
//! its own checks before building an `ssl.SSLContext`. This module keeps the
//! same checks and the same error strings, but parses X.509 with
//! `x509-parser` and verifies RSA signatures with `rsa`, so the validation
//! does not depend on OpenSSL being present at build time.
//!
//! Preserved rules:
//!
//! * certificates must be X509v3;
//! * the signature algorithm must be one of `sha256/384/512WithRSAEncryption`;
//! * RSA keys must be at least 3072 bits (CA and end-entity);
//! * a CA must carry `basicConstraints.ca`, `digitalSignature`,
//!   `keyCertSign` and `cRLSign`;
//! * expired / not-yet-valid certificates are rejected;
//! * the private key must match the certificate and the certificate must be
//!   signed by the provided CA;
//! * CRLs must be inside their validity window and signed by the CA;
//! * SSL paths must exist, the directory must be `0700` on Unix, and every
//!   mandatory file must be at most 10 MiB.
//!
//! [`build_tls_material`] is the fail-closed entry point used by the HTTP
//! client: any unsupported TLS option or failed validation returns an error
//! before a socket is opened.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use rsa::signature::Verifier;
use rsa::traits::PublicKeyParts;
use rsa::RsaPublicKey;
use sha2::{Sha256, Sha384, Sha512};
use x509_parser::prelude::*;

use motor_config::tls_config::TlsConfig;

/// PEM key `ca_cert` (`SSL_MUST_KEYS[0]`).
pub const CA_CERTS: &str = "ca_cert";
/// PEM key `tls_cert`.
pub const TLS_CERT: &str = "tls_cert";
/// PEM key `tls_key`.
pub const TLS_KEY: &str = "tls_key";
/// PEM key `tls_crl`.
pub const TLS_CRL: &str = "tls_crl";
/// Mandatory SSL keys.
pub const SSL_MUST_KEYS: [&str; 3] = [CA_CERTS, TLS_CERT, TLS_KEY];
/// Minimum accepted RSA modulus size.
pub const MIN_RSA_LENGTH: usize = 3072;
/// Allowed signature algorithms (OpenSSL names).
pub const ALLOWED_SIGNATURE_ALGORITHMS: [&str; 3] = [
    "sha256WithRSAEncryption",
    "sha384WithRSAEncryption",
    "sha512WithRSAEncryption",
];
/// Maximum size of one SSL file (10 MiB).
pub const MAX_SSL_FILE_SIZE: u64 = 10 * 1024 * 1024;
/// Required permission of the directory holding the SSL files.
pub const SSL_DIRECTORY_MODE: u32 = 0o700;

/// Certificate validation failure (message is the Python log/error text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertError(pub String);

impl fmt::Display for CertError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CertError {}

/// PEM material handed to the TLS transport after all checks passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsMaterial {
    /// CA certificate PEM (`ca_file`).
    pub ca_pem: Vec<u8>,
    /// Client/server certificate PEM (`cert_file`).
    pub cert_pem: Vec<u8>,
    /// Private key PEM (`key_file`).
    pub key_pem: Vec<u8>,
    /// CRL PEM when `crl_file` is configured.
    pub crl_pem: Option<Vec<u8>>,
}

fn cert_error(message: impl Into<String>) -> CertError {
    CertError(message.into())
}

fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn read_file(path: &str) -> Result<Vec<u8>, CertError> {
    fs::read(path).map_err(|error| cert_error(format!("{error}")))
}

/// OpenSSL signature-algorithm name for a certificate OID.
fn signature_algorithm_name(oid: &str) -> String {
    match oid {
        "1.2.840.113549.1.1.5" => "sha1WithRSAEncryption".to_string(),
        "1.2.840.113549.1.1.11" => "sha256WithRSAEncryption".to_string(),
        "1.2.840.113549.1.1.12" => "sha384WithRSAEncryption".to_string(),
        "1.2.840.113549.1.1.13" => "sha512WithRSAEncryption".to_string(),
        "1.2.840.10045.4.3.2" => "ecdsa-with-SHA256".to_string(),
        "1.2.840.10045.4.3.3" => "ecdsa-with-SHA384".to_string(),
        "1.2.840.10045.4.3.4" => "ecdsa-with-SHA512".to_string(),
        "1.3.101.112" => "ED25519".to_string(),
        other => other.to_string(),
    }
}

fn parse_certificate(pem: &[u8]) -> Result<Vec<u8>, CertError> {
    parse_pem_label(pem, "CERTIFICATE")
}

fn parse_pem_label(pem: &[u8], label: &str) -> Result<Vec<u8>, CertError> {
    let pem_blocks = x509_parser::pem::Pem::iter_from_buffer(pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| cert_error(format!("{error}")))?;
    for block in pem_blocks {
        if block.label == label {
            return Ok(block.contents);
        }
    }
    Err(cert_error(format!("no {label} block found")))
}

/// Minimal PEM block reader: returns `(label, der)` for the first block.
fn parse_pem_block(text: &str) -> Result<(String, Vec<u8>), CertError> {
    use base64::Engine;
    let begin = text
        .find("-----BEGIN ")
        .ok_or_else(|| cert_error("no PEM block found"))?;
    let after_begin = &text[begin + "-----BEGIN ".len()..];
    let label_end = after_begin
        .find("-----")
        .ok_or_else(|| cert_error("malformed PEM header"))?;
    let label = after_begin[..label_end].trim().to_string();
    let body_start = label_end + "-----".len();
    let rest = &after_begin[body_start..];
    let end_marker = format!("-----END {label}-----");
    let body_end = rest
        .find(&end_marker)
        .ok_or_else(|| cert_error("unterminated PEM block"))?;
    let encoded: String = rest[..body_end]
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|error| cert_error(format!("invalid PEM base64: {error}")))?;
    Ok((label, der))
}

/// Parse the first certificate from a PEM file.
fn load_certificate(path: &str) -> Result<X509Certificate<'static>, CertError> {
    let pem = read_file(path)?;
    let der = parse_certificate(&pem)?;
    // Validation runs once at startup; leaking the DER keeps the borrowed
    // certificate simple. The allocation is bounded by the configured files.
    let leaked: &'static [u8] = Box::leak(der.into_boxed_slice());
    let (_, cert) =
        parse_x509_certificate(leaked).map_err(|error| cert_error(format!("{error}")))?;
    Ok(cert)
}

fn cert_version_v3(cert: &X509Certificate<'_>) -> bool {
    matches!(cert.version(), X509Version::V3)
}

fn public_key(cert: &X509Certificate<'_>) -> Result<RsaPublicKey, CertError> {
    let spki = cert.public_key();
    if spki.algorithm.algorithm.to_id_string() != "1.2.840.113549.1.1.1" {
        return Err(cert_error("Certificate public key must use RSA"));
    }
    RsaPublicKey::from_public_key_der(spki.raw)
        .map_err(|error| cert_error(format!("Failed to parse RSA public key: {error}")))
}

fn rsa_bits(cert: &X509Certificate<'_>) -> Result<usize, CertError> {
    let key = public_key(cert)?;
    Ok(key.n().bits())
}

fn has_expired_at(cert: &X509Certificate<'_>, now: i64) -> bool {
    let validity = &cert.validity();
    now < validity.not_before.timestamp() || now > validity.not_after.timestamp()
}

/// Current UTC timestamp in seconds.
#[must_use]
pub fn now_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn extension_flags(cert: &X509Certificate<'_>) -> (bool, bool, bool, bool) {
    let mut ca_flag = false;
    let mut digital_signature = false;
    let mut key_cert_sign = false;
    let mut crl_sign = false;
    for extension in cert.extensions() {
        match extension.parsed_extension() {
            ParsedExtension::BasicConstraints(constraints) => ca_flag = constraints.ca,
            ParsedExtension::KeyUsage(usage) => {
                digital_signature = usage.digital_signature();
                key_cert_sign = usage.key_cert_sign();
                crl_sign = usage.crl_sign();
            }
            _ => {}
        }
    }
    (ca_flag, digital_signature, key_cert_sign, crl_sign)
}

/// Validate an end-entity (server/client) certificate at `now`.
///
/// # Errors
/// Returns the Python error text for the first failed rule.
pub fn validate_server_certs_at(cert: &X509Certificate<'_>, now: i64) -> Result<(), CertError> {
    if !cert_version_v3(cert) {
        return Err(cert_error("The cert does not use X509v3"));
    }
    let algorithm = signature_algorithm_name(&cert.signature_algorithm.algorithm.to_id_string());
    if !ALLOWED_SIGNATURE_ALGORITHMS.contains(&algorithm.as_str()) {
        return Err(cert_error(format!(
            "Insecure encryption algorithm detected: {algorithm}, only sha256WithRSAEncryption, sha384WithRSAEncryption, and sha512WithRSAEncryption are allowed"
        )));
    }
    let bits = rsa_bits(cert)?;
    if bits < MIN_RSA_LENGTH {
        return Err(cert_error(format!(
            "Insecure RSA key length, required no less than: {MIN_RSA_LENGTH}"
        )));
    }
    if has_expired_at(cert, now) {
        return Err(cert_error("Server cert expired"));
    }
    Ok(())
}

/// Validate a CA certificate at `now`.
///
/// # Errors
/// Returns the Python error text for the first failed rule.
pub fn validate_ca_cert_at(
    cert: &X509Certificate<'_>,
    name: &str,
    now: i64,
) -> Result<(), CertError> {
    if !cert_version_v3(cert) {
        return Err(cert_error(format!("The CA: {name} does not use X509v3")));
    }
    let (ca_flag, digital_signature, key_cert_sign, crl_sign) = extension_flags(cert);
    if !ca_flag {
        return Err(cert_error(format!(
            "The CA file {name} CA flag is not found in basic constraints"
        )));
    }
    if !digital_signature {
        return Err(cert_error(format!(
            "The CA file {name} Digital Signature is not found in key usage"
        )));
    }
    if !key_cert_sign {
        return Err(cert_error(format!(
            "The CA file {name} Certificate Sign is not found in key usage"
        )));
    }
    if !crl_sign {
        return Err(cert_error(format!(
            "The CA file {name} CRL Sign is not found in key usage"
        )));
    }
    let algorithm = signature_algorithm_name(&cert.signature_algorithm.algorithm.to_id_string());
    if !ALLOWED_SIGNATURE_ALGORITHMS.contains(&algorithm.as_str()) {
        return Err(cert_error(format!(
            "CA {name} uses insecure encryption algorithm: {algorithm}, only sha256WithRSAEncryption, sha384WithRSAEncryption, and sha512WithRSAEncryption are allowed"
        )));
    }
    let bits = rsa_bits(cert)?;
    if bits < MIN_RSA_LENGTH {
        return Err(cert_error(format!(
            "{name} insecure RSA key length, required no less than: {MIN_RSA_LENGTH}"
        )));
    }
    if has_expired_at(cert, now) {
        return Err(cert_error(format!("CA path: {name} CA cert expired")));
    }
    Ok(())
}

/// Verify `cert` is directly signed by `ca`.
fn verify_issued_by(cert: &X509Certificate<'_>, ca: &X509Certificate<'_>) -> Result<(), CertError> {
    if cert.issuer().as_raw() != ca.subject().as_raw() {
        return Err(cert_error("Certificate issuer does not match CA subject"));
    }
    let algorithm = cert.signature_algorithm.algorithm.to_id_string();
    let tbs = cert.tbs_certificate.as_ref();
    let signature = cert.signature_value.data.as_ref().to_vec();
    let key = public_key(ca)?;
    let signature = Signature::try_from(signature.as_slice())
        .map_err(|error| cert_error(format!("Certificate signature validation failed: {error}")))?;
    let verified = match algorithm.as_str() {
        "1.2.840.113549.1.1.11" => VerifyingKey::<Sha256>::new(key)
            .verify(tbs, &signature)
            .is_ok(),
        "1.2.840.113549.1.1.12" => VerifyingKey::<Sha384>::new(key)
            .verify(tbs, &signature)
            .is_ok(),
        "1.2.840.113549.1.1.13" => VerifyingKey::<Sha512>::new(key)
            .verify(tbs, &signature)
            .is_ok(),
        other => {
            return Err(cert_error(format!(
                "Certificate signature validation failed: unsupported algorithm {other}"
            )))
        }
    };
    if verified {
        Ok(())
    } else {
        Err(cert_error(
            "Certificate signature validation failed: certificate is not signed by the provided CA",
        ))
    }
}

/// Load a private key (PKCS#8, encrypted PKCS#8 or PKCS#1).
fn load_private_key(pem: &[u8], password: Option<&[u8]>) -> Result<rsa::RsaPrivateKey, CertError> {
    let text = std::str::from_utf8(pem)
        .map_err(|error| cert_error(format!("Failed to load private key: {error}")))?;
    let (label, der) = parse_pem_block(text)
        .map_err(|error| cert_error(format!("Failed to load private key: {error}")))?;
    match label.as_str() {
        "PRIVATE KEY" => rsa::RsaPrivateKey::from_pkcs8_der(&der)
            .map_err(|error| cert_error(format!("Failed to load private key: {error}"))),
        "RSA PRIVATE KEY" => rsa::RsaPrivateKey::from_pkcs1_der(&der)
            .map_err(|error| cert_error(format!("Failed to load private key: {error}"))),
        "ENCRYPTED PRIVATE KEY" => {
            let password = password.ok_or_else(|| {
                cert_error("Failed to load private key: encrypted key requires a password")
            })?;
            let encrypted = pkcs8::EncryptedPrivateKeyInfo::try_from(der.as_slice())
                .map_err(|error| cert_error(format!("Failed to load private key: {error}")))?;
            let decrypted = encrypted
                .decrypt(password)
                .map_err(|error| cert_error(format!("Failed to load private key: {error}")))?;
            rsa::RsaPrivateKey::from_pkcs8_der(decrypted.as_bytes())
                .map_err(|error| cert_error(format!("Failed to load private key: {error}")))
        }
        "EC PRIVATE KEY" | "DSA PRIVATE KEY" => Err(cert_error(
            "Failed to load private key: only RSA private keys are supported",
        )),
        other => Err(cert_error(format!(
            "Failed to load private key: unsupported PEM block {other}"
        ))),
    }
}

/// Validate the certificate and its matching private key.
///
/// # Errors
/// Returns the Python error text for the first failed rule.
pub fn validate_cert_and_key_at(
    cert: &X509Certificate<'_>,
    key: &rsa::RsaPrivateKey,
    ca: Option<&X509Certificate<'_>>,
    now: i64,
) -> Result<(), CertError> {
    validate_server_certs_at(cert, now)?;
    let cert_public = public_key(cert)?;
    if cert_public != key.to_public_key() {
        return Err(cert_error("Certificate and private key mismatch"));
    }
    if let Some(ca_cert) = ca {
        verify_issued_by(cert, ca_cert).map_err(|error| {
            cert_error(format!(
                "Certificate chain validation failed: server certificate is not signed by the provided CA ({error})"
            ))
        })?;
    }
    Ok(())
}

/// Validate the CRL validity window at `now` (empty list is only a warning).
///
/// # Errors
/// Returns the Python error text for a missing file or an out-of-window CRL.
pub fn validate_revoke_list_at(path: &str, now: i64) -> Result<(), CertError> {
    if !Path::new(path).exists() {
        return Err(cert_error(format!("CRL file does not exist: {path}")));
    }
    let pem = read_file(path)?;
    let der = parse_pem_label(&pem, "X509 CRL")?;
    let (_, crl) = parse_x509_crl(&der)
        .map_err(|error| cert_error(format!("CRL validation failed: {error}")))?;
    let last = crl.last_update().timestamp();
    let next = crl
        .next_update()
        .map(|time| time.timestamp())
        .ok_or_else(|| cert_error("CRL validation failed: missing nextUpdate"))?;
    if now < last {
        return Err(cert_error(
            "Current time is earlier than last update time of CRL",
        ));
    }
    if now >= next {
        return Err(cert_error(
            "Current time is later than next update time of CRL",
        ));
    }
    Ok(())
}

fn crl_signature_algorithm(oid: &str) -> Option<&'static str> {
    match oid {
        "1.2.840.113549.1.1.11" => Some("sha256"),
        "1.2.840.113549.1.1.12" => Some("sha384"),
        "1.2.840.113549.1.1.13" => Some("sha512"),
        _ => None,
    }
}

/// Validate that `crl` is signed by `ca`.
///
/// # Errors
/// Returns the Python `not valid for CA` text on a signature mismatch.
pub fn validate_ca_crl_at(ca_path: &str, crl_path: &str) -> Result<(), CertError> {
    if !Path::new(ca_path).exists() {
        return Err(cert_error(format!(
            "CA certificate file does not exist: {ca_path}"
        )));
    }
    if !Path::new(crl_path).exists() {
        return Err(cert_error(format!("CRL file does not exist: {crl_path}")));
    }
    let ca = load_certificate(ca_path)?;
    let pem = read_file(crl_path)?;
    let der = parse_pem_label(&pem, "X509 CRL")?;
    let (_, crl) = parse_x509_crl(&der)
        .map_err(|error| cert_error(format!("CRL signature validation failed: {error}")))?;
    let algorithm = crl.signature_algorithm.algorithm.to_id_string();
    let Some(_hash) = crl_signature_algorithm(&algorithm) else {
        return Err(cert_error(format!(
            "CRL signature validation failed: unsupported algorithm {algorithm}"
        )));
    };
    let key = public_key(&ca)?;
    let tbs = crl.tbs_cert_list.as_ref();
    let signature = crl.signature_value.data.as_ref().to_vec();
    let signature = Signature::try_from(signature.as_slice())
        .map_err(|error| cert_error(format!("CRL signature validation failed: {error}")))?;
    let valid = match algorithm.as_str() {
        "1.2.840.113549.1.1.11" => VerifyingKey::<Sha256>::new(key)
            .verify(tbs, &signature)
            .is_ok(),
        "1.2.840.113549.1.1.12" => VerifyingKey::<Sha384>::new(key)
            .verify(tbs, &signature)
            .is_ok(),
        "1.2.840.113549.1.1.13" => VerifyingKey::<Sha512>::new(key)
            .verify(tbs, &signature)
            .is_ok(),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(cert_error(format!(
            "CRL {} is not valid for CA {}",
            basename(crl_path),
            basename(ca_path)
        )))
    }
}

fn check_directory_permissions(path: &Path) -> Result<(), CertError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)
            .map_err(|error| cert_error(format!("{error}")))?
            .permissions()
            .mode()
            & 0o777;
        if mode != SSL_DIRECTORY_MODE {
            return Err(cert_error("The permission of ssl directory should be 700"));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Python `_check_invalid_ssl_path`.
///
/// # Errors
/// Returns the Python error text for a missing key, path or bad permissions.
pub fn check_ssl_paths(
    options: &BTreeMap<String, String>,
    required: &[&str],
) -> Result<(), CertError> {
    for key in required {
        let Some(path) = options.get(*key) else {
            return Err(cert_error(format!(
                "{key} should be provided when ssl enable!"
            )));
        };
        if !Path::new(path).exists() {
            return Err(cert_error(format!("Enum {key} path is invalid: {path}")));
        }
        let parent = Path::new(path).parent().unwrap_or_else(|| Path::new("."));
        check_directory_permissions(parent)?;
    }
    Ok(())
}

/// Python `_check_invalid_ssl_filesize`.
///
/// # Errors
/// Returns the oversized-file error text.
pub fn check_ssl_file_sizes(options: &BTreeMap<String, String>) -> Result<(), CertError> {
    for key in SSL_MUST_KEYS {
        let Some(path) = options.get(key) else {
            continue;
        };
        let size = fs::metadata(path)
            .map_err(|error| cert_error(format!("{error}")))?
            .len();
        if size > MAX_SSL_FILE_SIZE {
            return Err(cert_error("SSL file should not exceed 10MB!"));
        }
    }
    Ok(())
}

/// Validate CA, CRL, certificate and key files and return TLS material.
///
/// Returns `Ok(None)` when TLS is disabled. Any missing file, unsupported
/// option or failed validation is an error, so callers fail closed.
///
/// # Errors
/// Returns the Python error text for the first failed rule.
pub fn build_tls_material(config: &TlsConfig) -> Result<Option<TlsMaterial>, CertError> {
    if !config.enable_tls {
        return Ok(None);
    }
    let mut options: BTreeMap<String, String> = BTreeMap::new();
    options.insert(CA_CERTS.to_string(), config.ca_file.clone());
    options.insert(TLS_CERT.to_string(), config.cert_file.clone());
    options.insert(TLS_KEY.to_string(), config.key_file.clone());
    if !config.crl_file.is_empty() {
        options.insert(TLS_CRL.to_string(), config.crl_file.clone());
    }
    let mut required: Vec<&str> = SSL_MUST_KEYS.to_vec();
    if options.contains_key(TLS_CRL) {
        required.push(TLS_CRL);
    }
    check_ssl_paths(&options, &required)?;
    check_ssl_file_sizes(&options)?;

    let now = now_unix_seconds();
    let ca_pem = read_file(&config.ca_file)?;
    let ca_der = parse_certificate(&ca_pem)?;
    let leaked: &'static [u8] = Box::leak(ca_der.into_boxed_slice());
    let (_, ca) = parse_x509_certificate(leaked).map_err(|error| cert_error(format!("{error}")))?;
    validate_ca_cert_at(&ca, &basename(&config.ca_file), now)?;

    if !config.crl_file.is_empty() {
        validate_ca_crl_at(&config.ca_file, &config.crl_file)?;
    }

    let cert_pem = read_file(&config.cert_file)?;
    let cert_der = parse_certificate(&cert_pem)?;
    let leaked_cert: &'static [u8] = Box::leak(cert_der.into_boxed_slice());
    let (_, cert) =
        parse_x509_certificate(leaked_cert).map_err(|error| cert_error(format!("{error}")))?;

    let key_pem = read_file(&config.key_file)?;
    let password = if config.passwd_file.is_empty() {
        None
    } else {
        Some(fs::read(&config.passwd_file).map_err(|error| {
            cert_error(format!("Failed to read private key password file: {error}"))
        })?)
    };
    let key = load_private_key(&key_pem, password.as_deref())?;
    validate_cert_and_key_at(&cert, &key, Some(&ca), now)?;

    let crl_pem = if config.crl_file.is_empty() {
        None
    } else {
        Some(read_file(&config.crl_file)?)
    };
    Ok(Some(TlsMaterial {
        ca_pem,
        cert_pem,
        key_pem,
        crl_pem,
    }))
}

/// Load and validate a CA certificate from a PEM file.
///
/// The returned certificate borrows a leaked buffer so the lifetime is
/// `'static`; validation is a one-shot startup action, so the small leak is
/// bounded by the number of configured files.
///
/// # Errors
/// Returns the parse error text.
pub fn load_certificate_static(path: &str) -> Result<X509Certificate<'static>, CertError> {
    load_certificate(path)
}

/// `CertValidationUtil.validate_ca_certs` for a file path (current time).
///
/// # Errors
/// Returns the Python error text for the first failed rule.
pub fn validate_ca_certs(path: &str) -> Result<(), CertError> {
    let cert = load_certificate(path)?;
    validate_ca_cert_at(&cert, &basename(path), now_unix_seconds())
}

/// `CertValidationUtil.validate_revoke_list` for a file path (current time).
///
/// # Errors
/// Returns the Python error text for a missing/out-of-window CRL.
pub fn validate_revoke_list(path: &str) -> Result<(), CertError> {
    validate_revoke_list_at(path, now_unix_seconds())
}

/// `CertValidationUtil.validate_ca_crl` for file paths.
///
/// # Errors
/// Returns the Python error text for a signature mismatch.
pub fn validate_ca_crl(ca_path: &str, crl_path: &str) -> Result<(), CertError> {
    validate_ca_crl_at(ca_path, crl_path)
}

/// `CertValidationUtil.validate_cert_and_key` for file paths.
///
/// # Errors
/// Returns the Python error text for the first failed rule.
pub fn validate_cert_and_key_files(
    cert_path: &str,
    key_path: &str,
    password: Option<&[u8]>,
    ca_path: Option<&str>,
) -> Result<(), CertError> {
    let cert = load_certificate(cert_path)?;
    // Python loads the certificate first and rejects a non-RSA certificate
    // before touching the private key; keep that order so an EC key paired
    // with an EC certificate reports the RSA rule, not a key-load error.
    let now = now_unix_seconds();
    validate_server_certs_at(&cert, now)?;
    let key_pem = read_file(key_path)?;
    let key = load_private_key(&key_pem, password)?;
    let ca = match ca_path {
        Some(path) => Some(load_certificate(path)?),
        None => None,
    };
    if public_key(&cert)? != key.to_public_key() {
        return Err(cert_error("Certificate and private key mismatch"));
    }
    if let Some(ca_cert) = ca.as_ref() {
        verify_issued_by(&cert, ca_cert).map_err(|error| {
            cert_error(format!(
                "Certificate chain validation failed: server certificate is not signed by the provided CA ({error})"
            ))
        })?;
    }
    Ok(())
}
