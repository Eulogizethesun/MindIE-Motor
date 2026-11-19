// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FITNESS FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test http_faults`: timeout, 500, disconnect, TLS verification failure
//! and fail-closed TLS options, plus the Python header/error-body rules.

mod support;

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use motor_protocol::msg::{encode_msgvalue, MsgValue};
use motor_rt::http::{
    ConnectionMode, HttpError, SafeHttpsClient, StreamTransport, DEFAULT_TIMEOUT,
};
use motor_rt::tls::TlsMaterial;
use rustls::{ServerConfig, ServerConnection, StreamOwned};

fn address(port: u16) -> String {
    format!("127.0.0.1:{port}")
}

fn client(port: u16, timeout: Duration) -> SafeHttpsClient {
    SafeHttpsClient::new(&address(port), "http", None, ConnectionMode::Short, timeout)
        .expect("client")
}

#[test]
fn successful_get_sends_the_python_default_headers() {
    let server = support::spawn(|mut context| {
        assert_eq!(context.request.target(), "/health?probe=1");
        assert_eq!(
            context.request.header("User-Agent"),
            Some("Secure-HTTPS-Client/1.0")
        );
        assert_eq!(context.request.header("Accept"), Some("application/json"));
        assert_eq!(context.request.header("Connection"), Some("close"));
        assert_eq!(
            context.request.header("Content-Type"),
            Some("application/json")
        );
        assert!(context
            .request
            .header("Host")
            .is_some_and(|host| host.starts_with("127.0.0.1:")));
        context.respond(
            200,
            "OK",
            &[("Content-Type", "application/json")],
            br#"{"ok":true}"#,
        );
    });
    let port = server.addr.port();
    let client = client(port, DEFAULT_TIMEOUT);
    let value = client
        .get("/health", &[("probe".to_string(), "1".to_string())])
        .expect("get");
    assert_eq!(value, serde_json::json!({"ok": true}));
}

#[test]
fn a_json_500_surfaces_the_error_field_and_status() {
    let server = support::spawn(|mut context| {
        context.respond(
            500,
            "Internal Server Error",
            &[("Content-Type", "application/json")],
            br#"{"error":"boom"}"#,
        );
    });
    let client = client(server.addr.port(), DEFAULT_TIMEOUT);
    match client.get("/x", &[]) {
        Err(HttpError::Status(error)) => {
            assert_eq!(error.status_code, 500);
            assert_eq!(error.message, "http response error 500, boom");
        }
        other => panic!("expected a status error, got {other:?}"),
    }
}

#[test]
fn a_msgpack_500_surfaces_the_error_field() {
    let server = support::spawn(|mut context| {
        context.respond(
            503,
            "Service Unavailable",
            &[("Content-Type", "application/msgpack")],
            &encode_msgvalue(&MsgValue::Map(vec![
                (
                    "error".to_string(),
                    MsgValue::Str("msgpack-boom".to_string()),
                ),
                ("code".to_string(), MsgValue::Int(7)),
            ])),
        );
    });
    let client = client(server.addr.port(), DEFAULT_TIMEOUT);
    match client.get("/x", &[]) {
        Err(HttpError::Status(error)) => {
            assert_eq!(error.status_code, 503);
            assert_eq!(error.message, "http response error 503, msgpack-boom");
        }
        other => panic!("expected a status error, got {other:?}"),
    }
}

#[test]
fn a_500_without_an_error_field_falls_back_to_the_body() {
    let server = support::spawn(|mut context| {
        context.respond(
            500,
            "Internal Server Error",
            &[("Content-Type", "text/plain")],
            b"raw failure",
        );
    });
    let client = client(server.addr.port(), DEFAULT_TIMEOUT);
    match client.get("/x", &[]) {
        Err(HttpError::Status(error)) => {
            assert_eq!(error.message, "http response error 500, raw failure");
        }
        other => panic!("expected a status error, got {other:?}"),
    }
}

#[test]
fn a_slow_server_times_out() {
    let server = support::spawn(|_context| {
        support::sleep(2_000);
    });
    let client = client(server.addr.port(), Duration::from_millis(150));
    match client.get("/slow", &[]) {
        Err(HttpError::Send(message)) => assert!(message.contains("timed out"), "{message}"),
        other => panic!("expected a timeout, got {other:?}"),
    }
}

#[test]
fn a_disconnect_before_the_response_is_a_send_error() {
    let server = support::spawn_raw(|stream| {
        drop(stream);
    });
    let client = client(server.addr.port(), DEFAULT_TIMEOUT);
    // Python maps `requests.exceptions.ConnectionError` to
    // `send request <url> error: <detail>`.
    match client.get("/gone", &[]) {
        Err(HttpError::Send(message)) => {
            assert!(message.contains("send request"), "{message}");
        }
        other => panic!("expected a send error, got {other:?}"),
    }
}

#[test]
fn post_bytes_overrides_content_and_accept_headers() {
    let server = support::spawn(|mut context| {
        assert_eq!(
            context.request.header("Content-Type"),
            Some("application/msgpack")
        );
        assert_eq!(
            context.request.header("Accept"),
            Some("application/msgpack")
        );
        assert_eq!(context.request.body, vec![0x81, 0xa1, b'k', 0x01]);
        context.respond(
            200,
            "OK",
            &[("Content-Type", "application/msgpack")],
            &encode_msgvalue(&MsgValue::Bool(true)),
        );
    });
    let client = client(server.addr.port(), DEFAULT_TIMEOUT);
    let response = client
        .post_bytes(
            "/query",
            vec![0x81, 0xa1, b'k', 0x01],
            "application/msgpack",
            "application/msgpack",
        )
        .expect("post");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, vec![0xc3]);
}

#[test]
fn ipv6_literals_are_bracketed_in_the_base_url() {
    let client = SafeHttpsClient::new(
        "[::1]:8080",
        "http",
        None,
        ConnectionMode::Long,
        DEFAULT_TIMEOUT,
    )
    .expect("client");
    assert_eq!(client.base_url(), "http://[::1]:8080");
    assert_eq!(client.mode(), ConnectionMode::Long);
}

fn tls_material(ca: &str, with_client_cert: bool) -> TlsMaterial {
    let read = |path: &str| support::read_fixture_bytes(path);
    TlsMaterial {
        ca_pem: read(ca),
        cert_pem: if with_client_cert {
            read("p4/certs/server.crt")
        } else {
            Vec::new()
        },
        key_pem: if with_client_cert {
            read("p4/certs/keys/server.key")
        } else {
            Vec::new()
        },
        crl_pem: None,
    }
}

fn spawn_tls_server() -> support::TestServer {
    let cert_pem = support::read_fixture_bytes("p4/certs/server.crt");
    let key_pem = support::read_fixture_bytes("p4/certs/keys/server.key");
    let certificates: Vec<_> = rustls_pemfile::certs(&mut Cursor::new(cert_pem))
        .collect::<Result<Vec<_>, _>>()
        .expect("certs");
    let key = rustls_pemfile::private_key(&mut Cursor::new(key_pem))
        .expect("key parse")
        .expect("key");
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .expect("server config");
    let config = Arc::new(config);
    support::spawn_raw(move |stream| {
        let connection = ServerConnection::new(Arc::clone(&config)).expect("connection");
        let mut tls = StreamOwned::new(connection, stream);
        let mut buffer = [0u8; 4096];
        let _ = std::io::Read::read(&mut tls, &mut buffer);
        let _ = std::io::Write::write_all(
            &mut tls,
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        );
        let _ = std::io::Write::flush(&mut tls);
    })
}

#[test]
fn tls_material_switches_the_client_to_https() {
    let client = SafeHttpsClient::new(
        "127.0.0.1:8443",
        "http",
        Some(tls_material("p4/certs/ca.crt", true)),
        ConnectionMode::Short,
        DEFAULT_TIMEOUT,
    )
    .expect("tls client");
    assert_eq!(client.base_url(), "https://127.0.0.1:8443");
}

#[test]
fn tls_with_the_wrong_ca_fails_verification() {
    let server = spawn_tls_server();
    let address = format!("127.0.0.1:{}", server.addr.port());
    let client = SafeHttpsClient::new(
        &address,
        "http",
        Some(tls_material("p4/certs/ca_other.crt", false)),
        ConnectionMode::Short,
        DEFAULT_TIMEOUT,
    )
    .expect("client");
    match client.get("/health", &[]) {
        Err(HttpError::Ssl(detail)) => {
            assert!(detail.contains("UnknownIssuer"), "{detail}");
            assert!(HttpError::Ssl(detail)
                .to_string()
                .contains("SSL verify failed"));
        }
        other => panic!("expected a TLS failure, got {other:?}"),
    }
}

#[test]
fn unsupported_tls_material_fails_closed_before_any_socket() {
    let broken = TlsMaterial {
        ca_pem: b"not a pem".to_vec(),
        cert_pem: Vec::new(),
        key_pem: Vec::new(),
        crl_pem: None,
    };
    let Err(error) = StreamTransport::tls(&broken) else {
        panic!("expected a fail-closed error");
    };
    match error {
        HttpError::Ssl(message) => assert!(message.contains("no CA certificate loaded")),
        other => panic!("expected a TLS error, got {other:?}"),
    }
}
