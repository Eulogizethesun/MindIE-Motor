# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FITNESS FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p4 contract leg: HTTP timeout, 500 and disconnect classification.

The Rust `http_faults` target asserts the same three classes; this test proves
the Python client (`SafeHTTPSClient`) produces the reference behaviour against
a local server.
"""

from __future__ import annotations

import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from motor.common.http.http_client import HttpStatusError, SafeHTTPSClient


class _Handler(BaseHTTPRequestHandler):
    def do_GET(self) -> None:  # noqa: N802 - http.server API
        if self.path.startswith("/slow"):
            time.sleep(1.0)
            self._json(200, {"ok": True})
        elif self.path.startswith("/error"):
            self._json(500, {"error": "boom"})
        elif self.path.startswith("/close"):
            self.connection.close()
        else:
            self._json(200, {})

    def _json(self, status: int, payload: dict) -> None:
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args) -> None:  # silence the test server
        return


@pytest.fixture()
def server():
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"127.0.0.1:{httpd.server_address[1]}"
    finally:
        httpd.shutdown()
        httpd.server_close()


def test_timeout_is_reported_as_a_send_error(server: str) -> None:
    client = SafeHTTPSClient(address=server, tls_config=None, timeout=0.2)
    try:
        with pytest.raises(RuntimeError) as info:
            client.get("/slow")
        assert str(info.value).startswith("send request ")
        assert "error:" in str(info.value)
    finally:
        client.close()


def test_a_json_500_surfaces_the_error_field(server: str) -> None:
    client = SafeHTTPSClient(address=server, tls_config=None, timeout=2)
    try:
        with pytest.raises(HttpStatusError) as info:
            client.do_get("/error")
        assert info.value.status_code == 500
        assert str(info.value) == "http response error 500, boom"
    finally:
        client.close()


def test_a_disconnect_is_reported_as_a_send_error(server: str) -> None:
    client = SafeHTTPSClient(address=server, tls_config=None, timeout=2)
    try:
        with pytest.raises(RuntimeError) as info:
            client.get("/close")
        assert str(info.value).startswith("send request ")
    finally:
        client.close()
