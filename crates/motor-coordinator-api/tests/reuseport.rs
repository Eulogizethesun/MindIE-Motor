// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p18: per-worker `SO_REUSEPORT` binding with the inherited-fd fallback.

use std::net::TcpListener;

use motor_coordinator_api::process::reuseport::{bind_worker_listener, BindMode, ReusePortError};

#[test]
fn fallback_uses_the_inherited_fd_and_logs_the_frozen_line() {
    let inherited = TcpListener::bind("127.0.0.1:0").expect("inherit listener");
    let mut logs = Vec::new();
    let bound = bind_worker_listener("127.0.0.1", 0, 2, Some(inherited), false, &mut |line| {
        logs.push(line)
    })
    .expect("fallback");
    assert_eq!(bound.mode, BindMode::Inherited);
    assert_eq!(
        logs,
        vec![
            "Worker 2: per-process SO_REUSEPORT bind failed; falling back to inherited listen fd"
                .to_string()
        ]
    );
}

#[test]
fn fallback_without_an_inherited_fd_is_an_error() {
    let error = bind_worker_listener("127.0.0.1", 12345, 3, None, false, &mut |_| {})
        .expect_err("no listener");
    match &error {
        ReusePortError::NoListener {
            host,
            port,
            worker_index,
            ..
        } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(*port, 12345);
            assert_eq!(*worker_index, 3);
        }
    }
    assert!(error
        .to_string()
        .contains("Inference worker 3 failed to bind SO_REUSEPORT socket on 127.0.0.1:12345"));
}

#[cfg(target_os = "linux")]
#[test]
fn every_worker_binds_its_own_socket_in_one_reuseport_group() {
    let mut first_logs = Vec::new();
    let first = bind_worker_listener("127.0.0.1", 0, 0, None, true, &mut |line| {
        first_logs.push(line)
    })
    .expect("first worker");
    assert_eq!(first.mode, BindMode::PerProcess);
    let port = first.listener.local_addr().expect("addr").port();
    assert_eq!(
        first_logs,
        vec![format!(
            "Worker 0: listening on per-process SO_REUSEPORT socket 127.0.0.1:{port}"
        )]
    );

    for index in 1..4 {
        let second = bind_worker_listener("127.0.0.1", port, index, None, true, &mut |_| {})
            .expect("worker in the same group");
        assert_eq!(second.mode, BindMode::PerProcess);
        assert_eq!(second.listener.local_addr().expect("addr").port(), port);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_reuseport_group_accepts_connections_from_every_worker() {
    use std::io::Write;
    use std::time::{Duration, Instant};

    let first = bind_worker_listener("127.0.0.1", 0, 0, None, true, &mut |_| {}).expect("first");
    let port = first.listener.local_addr().expect("addr").port();
    let second =
        bind_worker_listener("127.0.0.1", port, 1, None, true, &mut |_| {}).expect("second");
    first.listener.set_nonblocking(true).expect("nonblocking");
    second.listener.set_nonblocking(true).expect("nonblocking");

    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.write_all(b"ping").expect("write");

    let deadline = Instant::now() + Duration::from_secs(2);
    let accepted = loop {
        if let Ok((accepted, _)) = first.listener.accept() {
            break accepted;
        }
        if let Ok((accepted, _)) = second.listener.accept() {
            break accepted;
        }
        assert!(
            Instant::now() < deadline,
            "no worker accepted the connection"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut buffer = [0_u8; 4];
    use std::io::Read;
    let mut accepted = accepted;
    accepted.read_exact(&mut buffer).expect("read");
    assert_eq!(&buffer, b"ping");
}
