#!/usr/bin/env bash
# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
#
# Process-level runtime-assembly smoke (Linux gate machine only).
#
# Scenario A: `motor-coordinator --role daemon` serves the mgmt/obs/infer
#             roles; the scheduler control plane lives inside the mgmt role, so
#             an instance pushed through `POST /instances/refresh` is routable
#             from the inference port without `p18_fake_scheduler`.
# Scenario B: `motor-node-manager` (ROLE=union INDEX=0 JOB_NAME=u0) launches
#             `vllm serve` from the static single-container configuration and
#             relaunches it after the engine exits.
# Scenario C (`--controller`): controller -> node manager -> coordinator
#             automatic registration. The NodeManager registers with the
#             Controller, the Controller assembles the instance, sends the
#             start command (idempotent with the static boot) and the event
#             pusher publishes it to the Coordinator without any operator
#             `POST /instances/refresh`.
# Scenario D (`--streaming`): the coordinator daemon relays an engine SSE
#             response. The stub streams one `data:` event per fragment with a
#             delay, so a relay that buffers the whole body fails the
#             first-chunk timing assertion; `stream: false` still returns JSON.
# Scenario E (`--pd-handoff`): two fake engines (prefill / decode) registered as
#             vLLM instances with `prefill_handoff_decode`. The prefill engine
#             asserts the one-token `do_remote_decode` request and returns a KV
#             handoff ticket; the decode engine asserts the forwarded ticket and
#             answers JSON or SSE. Both the non-streaming and the streaming
#             client request must reach the decode answer, one P leg and one D
#             leg each.
#
# Scenario G (`--lb-policy`): the daemon publishes the workload and kv-usage
#             SHM segments; the infer role commits each request to the ledger,
#             reranks endpoints by load, penalises high KV usage on decode,
#             retries retryable failures on another pair and honours the
#             circuit-breaker block written back to SHM.
#
# Scenario H (`--kv-affinity`): `prefill_scheduler_type=kv_cache_affinity`.
#             The infer role tokenizes the prompt through the engine
#             `/tokenize`, asks a fake kv-conductor for the cached prefix and
#             routes prefixed requests to the high-match prefill instance. An
#             empty or failing conductor falls back to load balance (requests
#             still 200).
#
# Scenario I (`--pd-lb-policy`): the handoff/trigger P/D legs use the same
#             allocation chain as the hybrid path: prefill affinity, decode KV
#             penalty, per-request workload commits, retry on a new pair and
#             circuit-breaker blocking.
#
# Stubs (no docker / NPU / vLLM on the gate):
#   * an HTTP engine stub answering `/v1/models`, `/v1/chat/completions`;
#   * a `vllm` executable that parses `serve --host/--port`, writes a marker on
#     every launch and serves `/health`, `/v1/models` and chat completions;
#   * a prefill/decode engine stub pair for scenario E.
#
# Prints SMOKE_SCHEDULER=ok, SMOKE_ENGINE_SPAWN=ok (default),
# SMOKE_CONTROLLER=ok (`--controller`), SMOKE_STREAMING=ok (`--streaming`),
# SMOKE_PD_HANDOFF=ok (`--pd-handoff`), SMOKE_LB_POLICY=ok (`--lb-policy`),
# SMOKE_KV_AFFINITY=ok (`--kv-affinity`) or SMOKE_PD_LB_POLICY=ok
# (`--pd-lb-policy`) and exits 0 on success.

set -u

CONTROLLER_SCENARIO=0
STREAMING_SCENARIO=0
PD_HANDOFF_SCENARIO=0
LB_POLICY_SCENARIO=0
KV_AFFINITY_SCENARIO=0
PD_LB_POLICY_SCENARIO=0
for arg in "$@"; do
  case "$arg" in
    --controller) CONTROLLER_SCENARIO=1 ;;
    --streaming) STREAMING_SCENARIO=1 ;;
    --pd-handoff) PD_HANDOFF_SCENARIO=1 ;;
    --lb-policy) LB_POLICY_SCENARIO=1 ;;
    --kv-affinity) KV_AFFINITY_SCENARIO=1 ;;
    --pd-lb-policy) PD_LB_POLICY_SCENARIO=1 ;;
    *)
      echo "integration_smoke: unknown argument: $arg" >&2
      exit 64
      ;;
  esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1

PY="${PYTHON_BIN:-python3}"
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
BIN_DIR="$TARGET/release"
COORDINATOR="$BIN_DIR/motor-coordinator"
CONTROLLER="$BIN_DIR/motor-controller"
NODE_MANAGER="$BIN_DIR/motor-node-manager"

if [ "$CONTROLLER_SCENARIO" -eq 1 ]; then
  echo "integration_smoke: building release binaries"
  cargo build --release --locked \
    -p motor-coordinator-api -p motor-controller -p motor-node-manager || exit 1
  [ -x "$COORDINATOR" ] || { echo "integration_smoke: missing $COORDINATOR" >&2; exit 1; }
  [ -x "$CONTROLLER" ] || { echo "integration_smoke: missing $CONTROLLER" >&2; exit 1; }
  [ -x "$NODE_MANAGER" ] || { echo "integration_smoke: missing $NODE_MANAGER" >&2; exit 1; }
elif [ "$STREAMING_SCENARIO" -eq 1 ] || [ "$PD_HANDOFF_SCENARIO" -eq 1 ]; then
  echo "integration_smoke: building release binaries"
  cargo build --release --locked -p motor-coordinator-api || exit 1
  [ -x "$COORDINATOR" ] || { echo "integration_smoke: missing $COORDINATOR" >&2; exit 1; }
elif [ "$LB_POLICY_SCENARIO" -eq 1 ] || [ "$KV_AFFINITY_SCENARIO" -eq 1 ] \
    || [ "$PD_LB_POLICY_SCENARIO" -eq 1 ]; then
  echo "integration_smoke: building release binaries"
  cargo build --release --locked -p motor-coordinator-api || exit 1
  [ -x "$COORDINATOR" ] || { echo "integration_smoke: missing $COORDINATOR" >&2; exit 1; }
else
  echo "integration_smoke: building release binaries"
  cargo build --release --locked -p motor-coordinator-api -p motor-node-manager || exit 1
  [ -x "$COORDINATOR" ] || { echo "integration_smoke: missing $COORDINATOR" >&2; exit 1; }
  [ -x "$NODE_MANAGER" ] || { echo "integration_smoke: missing $NODE_MANAGER" >&2; exit 1; }
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/motor-smoke.XXXXXX")" || exit 1
SMOKE_PIDS=()

cleanup() {
  local pid
  for pid in ${SMOKE_PIDS[@]+"${SMOKE_PIDS[@]}"}; do
    kill "$pid" 2>/dev/null || true
  done
  for pid in ${SMOKE_PIDS[@]+"${SMOKE_PIDS[@]}"}; do
    wait "$pid" 2>/dev/null || true
  done
  for marker in "$WORK"/*/vllm.marker; do
    [ -f "$marker" ] || continue
    while read -r pid _rest; do
      [ -n "$pid" ] && kill -9 "$pid" 2>/dev/null || true
    done < "$marker"
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

fail() {
  echo "integration_smoke: FAIL: $*" >&2
  local file
  for file in "$WORK"/*.log "$WORK"/*/*.log; do
    [ -f "$file" ] || continue
    echo "----- $file (tail 40) -----" >&2
    tail -n 40 "$file" >&2
  done
  exit 1
}

free_ports() {
  "$PY" -I - "$1" <<'PY'
import socket
import sys

count = int(sys.argv[1])
sockets = []
ports = []
for _ in range(count):
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    sockets.append(sock)
    ports.append(str(sock.getsockname()[1]))
print(" ".join(ports))
for sock in sockets:
    sock.close()
PY
}

http_code() {
  curl -s -o "$2" -w '%{http_code}' --max-time 5 "$1" 2>/dev/null || true
}

http_post_code() {
  curl -s -o "$3" -w '%{http_code}' --max-time 5 \
    -H 'Content-Type: application/json' -d "$2" "$1" 2>/dev/null || true
}

# wait_code <url> <expected> <seconds> <outfile>
wait_code() {
  local url="$1" expected="$2" limit="$3" out="$4" code="" i
  for i in $(seq 1 "$limit"); do
    code="$(http_code "$url" "$out")"
    [ "$code" = "$expected" ] && return 0
    sleep 1
  done
  echo "integration_smoke: last status for $url was ${code:-none}" >&2
  return 1
}

# wait_grep <pattern> <file> <seconds>
wait_grep() {
  local pattern="$1" file="$2" limit="$3" i
  for i in $(seq 1 "$limit"); do
    [ -f "$file" ] && grep -q "$pattern" "$file" && return 0
    sleep 1
  done
  return 1
}

# read_url <url> <expected> <seconds> <outfile> <python expr over d>
read_json_until() {
  local url="$1" expected="$2" limit="$3" out="$4" expr="$5" code="" i
  for i in $(seq 1 "$limit"); do
    code="$(http_code "$url" "$out")"
    if [ "$code" = "$expected" ] && json_expr "$out" "$expr"; then
      return 0
    fi
    sleep 1
  done
  echo "integration_smoke: last status for $url was ${code:-none}" >&2
  json_expr "$out" "$expr" || true
  return 1
}

json_expr() {
  "$PY" -I - "$1" "$2" <<'PY'
import json
import sys

try:
    with open(sys.argv[1], encoding="utf-8") as handle:
        document = json.load(handle)
except Exception:
    sys.exit(1)
try:
    ok = eval(  # noqa: S307
        sys.argv[2],
        {"__builtins__": {"any": any, "all": all, "len": len}},
        {"d": document},
    )
except Exception:
    sys.exit(1)
sys.exit(0 if ok else 1)
PY
}

write_http_stub() {
  cat > "$1" <<'PY'
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "stub-model"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _send(self, status, payload):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        if self.path == "/health":
            self._send(200, {"status": "ok"})
        elif self.path == "/v1/models":
            self._send(200, {"object": "list", "data": [
                {"id": MODEL, "object": "model", "owned_by": "stub"}
            ]})
        else:
            self._send(404, {"detail": "not found"})

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", "0") or 0)
        if length:
            self.rfile.read(length)
        if self.path.rstrip("/") == "/v1/chat/completions":
            self._send(200, {
                "id": "chatcmpl-stub",
                "object": "chat.completion",
                "created": 1,
                "model": MODEL,
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": "stub-reply"},
                    "finish_reason": "stop",
                }],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
            })
        else:
            self._send(404, {"detail": "not found"})

    def log_message(self, _format, *_args):
        return


def main():
    port = int(sys.argv[1])
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()


if __name__ == "__main__":
    main()
PY
}

write_sse_stub() {
  cat > "$1" <<'PY'
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "stub-model"
FRAGMENTS = ["f0", "f1", "f2", "f3", "f4", "f5", "f6", "f7"]
FRAGMENT_DELAY_S = 0.2


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _send(self, status, payload):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        if self.path == "/health":
            self._send(200, {"status": "ok"})
        elif self.path == "/v1/models":
            self._send(200, {"object": "list", "data": [
                {"id": MODEL, "object": "model", "owned_by": "stub"}
            ]})
        else:
            self._send(404, {"detail": "not found"})

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", "0") or 0)
        raw = self.rfile.read(length) if length else b""
        if self.path.rstrip("/") != "/v1/chat/completions":
            self._send(404, {"detail": "not found"})
            return
        try:
            request = json.loads(raw or b"{}")
        except ValueError:
            self._send(400, {"detail": "invalid json"})
            return
        if request.get("stream") is not True:
            self._send(200, {
                "id": "chatcmpl-stub",
                "object": "chat.completion",
                "created": 1,
                "model": MODEL,
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": "stub-reply"},
                    "finish_reason": "stop",
                }],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
            })
            return
        # SSE mode: close-delimited body, one `data:` event per fragment with a
        # delay so a relay that buffers everything fails the first-chunk check.
        self.close_connection = True
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        for fragment in FRAGMENTS:
            event = "data: " + json.dumps(
                {"choices": [{"delta": {"content": fragment}}]},
                separators=(",", ":"),
            ) + "\n\n"
            self.wfile.write(event.encode("utf-8"))
            self.wfile.flush()
            time.sleep(FRAGMENT_DELAY_S)
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

    def log_message(self, _format, *_args):
        return


def main():
    port = int(sys.argv[1])
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()


if __name__ == "__main__":
    main()
PY
}

write_lb_engine_stub() {
  cat > "$1" <<'PY'
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "stub-model"
PORT = int(sys.argv[1])
NAME = sys.argv[2]
DELAY_MS = int(sys.argv[3])
KV_USAGE = float(sys.argv[4])
RECORD = sys.argv[5]
FAIL = sys.argv[6] == "1"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _send(self, status, payload, content_type="application/json"):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        if self.path == "/health":
            self._send(200, {"status": "ok"})
        elif self.path == "/v1/models":
            self._send(200, {"object": "list", "data": [
                {"id": MODEL, "object": "model", "owned_by": "stub"}
            ]})
        elif self.path == "/metrics":
            body = (
                "# HELP vllm:kv_cache_usage_perc KV cache usage\n"
                "# TYPE vllm:kv_cache_usage_perc gauge\n"
                'vllm:kv_cache_usage_perc{model_name="%s"} %s\n' % (MODEL, KV_USAGE)
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; version=0.0.4")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self._send(404, {"detail": "not found"})

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", "0") or 0)
        if length:
            self.rfile.read(length)
        if self.path.rstrip("/") != "/v1/chat/completions":
            self._send(404, {"detail": "not found"})
            return
        with open(RECORD, "a", encoding="utf-8") as handle:
            handle.write(NAME + "\n")
            handle.flush()
        if FAIL:
            self._send(500, {"error": "engine exploded"})
            return
        if DELAY_MS > 0:
            time.sleep(DELAY_MS / 1000.0)
        self._send(200, {
            "id": "chatcmpl-" + NAME,
            "object": "chat.completion",
            "created": 1,
            "model": MODEL,
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": NAME},
                "finish_reason": "stop",
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
        })

    def log_message(self, _format, *_args):
        return


def main():
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()


if __name__ == "__main__":
    main()
PY
}

# Scenario H engine stub: a deterministic tokenizer on `/tokenize` plus the
# usual chat-completion record. Token ids come from a fixed vocabulary, so the
# conductor request can be asserted byte for byte.
write_kv_affinity_engine_stub() {
  cat > "$1" <<'PY'
import json
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "stub-model"
PORT = int(sys.argv[1])
NAME = sys.argv[2]
RECORD = sys.argv[3]
TOKENIZE_RECORD = sys.argv[4]
VOCAB = {"alpha": 1, "beta": 2, "gamma": 3, "delta": 4, "epsilon": 5, "zeta": 6}
UNKNOWN = 99
LOCK = threading.Lock()


def token_ids(payload):
    prompt = payload.get("prompt")
    if isinstance(prompt, list):
        return [int(item) for item in prompt]
    if isinstance(prompt, str):
        text = prompt
    else:
        parts = []
        for message in payload.get("messages") or []:
            content = message.get("content")
            if isinstance(content, str):
                parts.append(content)
        text = " ".join(parts)
    return [VOCAB.get(word, UNKNOWN) for word in text.split()]


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _send(self, status, payload, content_type="application/json"):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        if self.path == "/health":
            self._send(200, {"status": "ok"})
        elif self.path == "/v1/models":
            self._send(200, {"object": "list", "data": [
                {"id": MODEL, "object": "model", "owned_by": "stub"}
            ]})
        elif self.path == "/metrics":
            body = (
                "# HELP vllm:kv_cache_usage_perc KV cache usage\n"
                "# TYPE vllm:kv_cache_usage_perc gauge\n"
                'vllm:kv_cache_usage_perc{model_name="%s"} 0.0\n' % MODEL
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; version=0.0.4")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self._send(404, {"detail": "not found"})

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", "0") or 0)
        raw = self.rfile.read(length) if length else b"{}"
        try:
            payload = json.loads(raw.decode("utf-8"))
        except ValueError:
            payload = {}
        path = self.path.rstrip("/")
        if path == "/tokenize":
            ids = token_ids(payload)
            with LOCK, open(TOKENIZE_RECORD, "a", encoding="utf-8") as handle:
                handle.write(json.dumps({"name": NAME, "token_ids": ids}) + "\n")
            self._send(200, {"count": len(ids), "max_model_len": 2048, "tokens": ids})
            return
        if path != "/v1/chat/completions":
            self._send(404, {"detail": "not found"})
            return
        with LOCK, open(RECORD, "a", encoding="utf-8") as handle:
            handle.write(NAME + "\n")
        self._send(200, {
            "id": "chatcmpl-" + NAME,
            "object": "chat.completion",
            "created": 1,
            "model": MODEL,
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": NAME},
                "finish_reason": "stop",
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
        })

    def log_message(self, _format, *_args):
        return


def main():
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()


if __name__ == "__main__":
    main()
PY
}

# Scenario H fake kv-conductor. `MODE_FILE` selects `match` (default), `empty`
# (no tenant data) or `error` (HTTP 500); every query body is recorded so the
# test can assert the token ids came from the engine tokenizer.
write_kv_conductor_stub() {
  cat > "$1" <<'PY'
import json
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
RECORD = sys.argv[2]
MODE_FILE = sys.argv[3]
HI_ID = int(sys.argv[4])
LO_ID = int(sys.argv[5])
MATCH = int(sys.argv[6])
PREFIX = list(range(1, MATCH + 1))
LOCK = threading.Lock()


def current_mode():
    try:
        with open(MODE_FILE, encoding="utf-8") as handle:
            return handle.read().strip() or "match"
    except OSError:
        return "match"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _send(self, status, payload):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):  # noqa: N802
        if self.path.rstrip("/") != "/query":
            self._send(404, {"detail": "not found"})
            return
        length = int(self.headers.get("Content-Length", "0") or 0)
        raw = self.rfile.read(length) if length else b"{}"
        try:
            payload = json.loads(raw.decode("utf-8"))
        except ValueError:
            payload = {}
        with LOCK, open(RECORD, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(payload) + "\n")
        mode = current_mode()
        if mode == "error":
            self._send(500, {"error": "conductor exploded"})
            return
        if mode == "empty":
            self._send(200, {})
            return
        ids = payload.get("token_ids") or []
        matched = MATCH if ids[:MATCH] == PREFIX else 0
        self._send(200, {"default": {
            "vllm-prefill-%d" % HI_ID: {"DP": {"1": matched}},
            "vllm-prefill-%d" % LO_ID: {"DP": {"1": 0}},
        }})

    def log_message(self, _format, *_args):
        return


def main():
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()


if __name__ == "__main__":
    main()
PY
}

write_sse_client() {
  cat > "$1" <<'PY'
import http.client
import json
import sys
import time

host = sys.argv[1]
port = int(sys.argv[2])
out_path = sys.argv[3]
content = sys.argv[4] if len(sys.argv) > 4 else "hello"

payload = json.dumps({
    "model": "stub-model",
    "messages": [{"role": "user", "content": content}],
    "max_tokens": 8,
    "stream": True,
})

connection = http.client.HTTPConnection(host, port, timeout=30)
started = time.monotonic()
connection.request(
    "POST",
    "/v1/chat/completions",
    body=payload,
    headers={"Content-Type": "application/json"},
)
response = connection.getresponse()
first = response.read(1)
first_chunk_ms = (time.monotonic() - started) * 1000.0
chunks = [first]
while True:
    piece = response.read(4096)
    if not piece:
        break
    chunks.append(piece)
total_ms = (time.monotonic() - started) * 1000.0
text = b"".join(chunks).decode("utf-8", "replace")

content = []
done = False
for line in text.splitlines():
    if not line.startswith("data:"):
        continue
    data = line[len("data:"):].strip()
    if data == "[DONE]":
        done = True
        continue
    event = json.loads(data)
    content.append(event["choices"][0]["delta"]["content"])

with open(out_path, "w", encoding="utf-8") as handle:
    json.dump({
        "status": response.status,
        "content_type": response.getheader("Content-Type", ""),
        "first_chunk_ms": first_chunk_ms,
        "total_ms": total_ms,
        "content": "".join(content),
        "done": done,
        "text": text,
    }, handle)
connection.close()
PY
}

write_vllm_stub() {
  cat > "$1" <<'PY'
#!/usr/bin/env python3
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "stub-model"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _send(self, status, payload):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        if self.path == "/health":
            self._send(200, {"status": "ok"})
        elif self.path == "/v1/models":
            self._send(200, {"object": "list", "data": [
                {"id": MODEL, "object": "model", "owned_by": "stub"}
            ]})
        else:
            self._send(404, {"detail": "not found"})

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", "0") or 0)
        if length:
            self.rfile.read(length)
        if self.path.rstrip("/") == "/v1/chat/completions":
            self._send(200, {
                "id": "chatcmpl-stub",
                "object": "chat.completion",
                "created": 1,
                "model": MODEL,
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": "stub-reply"},
                    "finish_reason": "stop",
                }],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
            })
        else:
            self._send(404, {"detail": "not found"})

    def log_message(self, _format, *_args):
        return


def parse_host_port(argv):
    host = "127.0.0.1"
    port = None
    index = 0
    while index < len(argv):
        arg = argv[index]
        if arg == "--host" and index + 1 < len(argv):
            host = argv[index + 1]
            index += 2
            continue
        if arg.startswith("--host="):
            host = arg.split("=", 1)[1]
        elif arg == "--port" and index + 1 < len(argv):
            port = int(argv[index + 1])
            index += 2
            continue
        elif arg.startswith("--port="):
            port = int(arg.split("=", 1)[1])
        index += 1
    return host, port


def main():
    if len(sys.argv) < 2 or sys.argv[1] != "serve":
        sys.stderr.write("vllm stub: expected the `serve` subcommand\n")
        return 2
    host, port = parse_host_port(sys.argv[2:])
    if port is None:
        sys.stderr.write("vllm stub: --port is required\n")
        return 2
    marker = os.environ.get("SMOKE_VLLM_MARKER", "")
    if marker:
        with open(marker, "a", encoding="utf-8") as handle:
            handle.write("{pid} {argv}\n".format(
                pid=os.getpid(), argv=" ".join(sys.argv[1:])
            ))
            handle.flush()
    ThreadingHTTPServer((host, port), Handler).serve_forever()
    return 0


if __name__ == "__main__":
    sys.exit(main())
PY
  chmod +x "$1"
}

##############################################################################
# Scenario D: SSE streaming through the real coordinator daemon
##############################################################################
run_streaming_scenario() {
  mkdir -p "$WORK/d/tmp"
  write_sse_stub "$WORK/d/sse_stub.py"
  write_sse_client "$WORK/d/stream_client.py"

  local D_INFER D_MGMT D_OBS D_ENGINE
  read -r D_INFER D_MGMT D_OBS D_ENGINE < <(free_ports 4)
  [ -n "${D_ENGINE:-}" ] || fail "cannot allocate scenario D ports"

  cat > "$WORK/d/coordinator.json" <<JSON
{"motor_coordinator_config": {
  "api_config": {
    "coordinator_api_host": "127.0.0.1",
    "coordinator_api_infer_port": $D_INFER,
    "coordinator_api_mgmt_port": $D_MGMT,
    "coordinator_obs_port": $D_OBS
  },
  "inference_workers_config": {"num_workers": 2, "worker_metaserver_base_port": 0},
  "scheduler_config": {"enable_pd_separation_fallback_to_hybrid": true},
  "aigw": {"id": "stub-model", "object": "model", "owned_by": "motor"},
  "exception_config": {"infer_timeout": 30}
}}
JSON

  echo "integration_smoke: scenario D ports infer=$D_INFER mgmt=$D_MGMT obs=$D_OBS engine=$D_ENGINE"
  "$PY" -I "$WORK/d/sse_stub.py" "$D_ENGINE" > "$WORK/d/engine.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  TMPDIR="$WORK/d/tmp" MOTOR_PROVENANCE_PATH="$WORK/d/provenance.json" \
    "$COORDINATOR" --role daemon --config "$WORK/d/coordinator.json" \
    > "$WORK/d/daemon.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  wait_code "http://127.0.0.1:$D_MGMT/liveness" 200 20 "$WORK/d/liveness.json" \
    || fail "mgmt liveness never became ready"

  cat > "$WORK/d/refresh.json" <<JSON
{"event": "add", "instances": [{
  "job_name": "stub-union-stream",
  "model_name": "stub-model",
  "engine_type": "vllm",
  "id": 1,
  "role": "union",
  "enable_multi_endpoints": false,
  "endpoints": {"127.0.0.1": {"1": {
    "id": 1,
    "ip": "127.0.0.1",
    "business_port": "$D_ENGINE"
  }}}
}]}
JSON

  REFRESH_CODE="$(http_post_code "http://127.0.0.1:$D_MGMT/instances/refresh" \
    "$(cat "$WORK/d/refresh.json")" "$WORK/d/refresh_response.json")"
  [ "$REFRESH_CODE" = 200 ] || fail "POST /instances/refresh returned ${REFRESH_CODE:-none}"
  read_json_until "http://127.0.0.1:$D_MGMT/instances" 200 20 \
    "$WORK/d/instances.json" 'd.get("count", 0) >= 1' \
    || fail "the coordinator never listed the streaming engine instance"

  # 1) stream=true: 200 + text/event-stream, and every assertion below is about
  #    the attempt that actually reached the engine.
  i=0
  while [ "$i" -lt 30 ]; do
    rm -f "$WORK/d/stream.json"
    "$PY" -I "$WORK/d/stream_client.py" 127.0.0.1 "$D_INFER" "$WORK/d/stream.json" \
      > "$WORK/d/stream_client.log" 2>&1 || true
    if [ -f "$WORK/d/stream.json" ] \
      && json_expr "$WORK/d/stream.json" 'd.get("status") == 200'; then
      break
    fi
    i=$((i + 1))
    sleep 1
  done
  [ -f "$WORK/d/stream.json" ] || fail "the streaming request never reached the coordinator infer port"

  json_expr "$WORK/d/stream.json" \
    'd.get("content_type", "").lower().startswith("text/event-stream")' \
    || fail "stream=true did not answer content-type: text/event-stream"
  # 2) first chunk is clearly earlier than the total: the relay is not buffering
  #    the whole upstream body before writing.
  json_expr "$WORK/d/stream.json" \
    'd.get("first_chunk_ms", 1e9) <= 1000.0' \
    || fail "the first chunk arrived too late (relay buffered the stream)"
  json_expr "$WORK/d/stream.json" \
    'd.get("total_ms", 0) >= 1000.0' \
    || fail "the stream finished too fast to prove incremental delivery"
  # 3) fragments concatenate to the stub text and the stream ends with [DONE].
  json_expr "$WORK/d/stream.json" 'd.get("content") == "f0f1f2f3f4f5f6f7"' \
    || fail "the relayed content does not match the stub fragments"
  json_expr "$WORK/d/stream.json" 'd.get("done") is True' \
    || fail "the relayed stream did not end with data: [DONE]"

  # 4) the same engine stub still answers the non-streaming request as JSON.
  #    Two infer workers share the port, so retry until both have the instance.
  CHAT_BODY='{"model":"stub-model","messages":[{"role":"user","content":"hello"}],"max_tokens":8}'
  CHAT_CODE=""
  i=0
  while [ "$i" -lt 30 ]; do
    CHAT_CODE="$(http_post_code "http://127.0.0.1:$D_INFER/v1/chat/completions" \
      "$CHAT_BODY" "$WORK/d/chat.json")"
    if [ "$CHAT_CODE" = 200 ] \
      && json_expr "$WORK/d/chat.json" 'd["choices"][0]["message"]["content"] == "stub-reply"'; then
      break
    fi
    CHAT_CODE=""
    i=$((i + 1))
    sleep 1
  done
  [ -n "$CHAT_CODE" ] || fail "non-streaming regression: the JSON body never came back"

  echo "SMOKE_STREAMING=ok"
}

##############################################################################
# Scenario E: vLLM handoff P/D through the real coordinator daemon
##############################################################################
write_pd_engine_stub() {
  cat > "$1" <<'PY'
import json
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "stub-model"
DELTA_FRAGMENTS = ["q0", "q1", "q2", "q3", "q4"]
STATE_LOCK = threading.Lock()
TICKET_SEQ = 0

ROLE = ""
LOG_PATH = ""
PORT = 0


def append_record(record):
    with STATE_LOCK:
        with open(LOG_PATH, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(record, separators=(",", ":")) + "\n")
            handle.flush()


def next_ticket(port):
    global TICKET_SEQ
    with STATE_LOCK:
        TICKET_SEQ += 1
        return {
            "do_remote_prefill": True,
            "do_remote_decode": False,
            "transfer_id": "ticket-{}".format(TICKET_SEQ),
            "remote_host": "127.0.0.1",
            "remote_port": port,
        }


def prefill_errors(path, request):
    errors = []
    if path != "/v1/chat/completions":
        errors.append("unexpected request path {!r}".format(path))
    if request.get("max_tokens") != 1:
        errors.append("prefill max_tokens is {!r}, expected 1".format(request.get("max_tokens")))
    if request.get("min_tokens") != 1:
        errors.append("prefill min_tokens is {!r}, expected 1".format(request.get("min_tokens")))
    params = request.get("kv_transfer_params")
    if not isinstance(params, dict):
        errors.append("prefill request has no kv_transfer_params object")
    elif params.get("do_remote_decode") is not True:
        errors.append("prefill kv_transfer_params.do_remote_decode is not true")
    return errors


def decode_errors(path, request):
    errors = []
    if path != "/v1/chat/completions":
        errors.append("unexpected request path {!r}".format(path))
    params = request.get("kv_transfer_params")
    if not isinstance(params, dict) or not params:
        errors.append("decode request has no handoff ticket")
    elif not isinstance(params.get("transfer_id"), str) \
            or not params["transfer_id"].startswith("ticket-"):
        errors.append("decode ticket is not the prefill ticket: {!r}".format(
            params.get("transfer_id")))
    return errors


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _send(self, status, payload):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        if self.path == "/health":
            self._send(200, {"status": "ok"})
        elif self.path == "/v1/models":
            self._send(200, {"object": "list", "data": [
                {"id": MODEL, "object": "model", "owned_by": "stub"}
            ]})
        else:
            self._send(404, {"detail": "not found"})

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", "0") or 0)
        raw = self.rfile.read(length) if length else b""
        try:
            request = json.loads(raw or b"{}")
        except ValueError:
            self._send(400, {"detail": "invalid json"})
            return
        path = self.path.rstrip("/")
        record = {"role": ROLE, "path": path, "request": request}
        ticket = None
        if ROLE == "prefill":
            errors = prefill_errors(path, request)
            ticket = next_ticket(PORT)
            record["ticket"] = ticket
        else:
            errors = decode_errors(path, request)
        if errors:
            record["error"] = errors
        append_record(record)
        if errors:
            self._send(400, {"detail": "; ".join(errors)})
            return
        if ROLE == "prefill":
            self._send(200, {
                "id": "cmpl-prefill",
                "object": "text_completion",
                "created": 1,
                "model": MODEL,
                "choices": [{
                    "index": 0,
                    "text": "prefill",
                    "finish_reason": "stop",
                }],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
                "kv_transfer_params": ticket,
            })
            return
        if request.get("stream") is True:
            self._send_sse()
            return
        # Completion-shaped answer: the router must adapt it to Chat and strip
        # the token-id / internal KV fields the client did not ask for.
        self._send(200, {
            "id": "cmpl-decode",
            "object": "text_completion",
            "created": 1,
            "model": MODEL,
            "choices": [{
                "index": 0,
                "text": "decode-reply",
                "finish_reason": "stop",
                "token_ids": [7, 8],
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3},
            "kv_transfer_params": {"leak": True},
        })

    def _send_sse(self):
        # Close-delimited SSE: at least five `data:` events plus `[DONE]`.
        self.close_connection = True
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        for fragment in DELTA_FRAGMENTS:
            event = "data: " + json.dumps(
                {"choices": [{"delta": {"content": fragment}}]},
                separators=(",", ":"),
            ) + "\n\n"
            self.wfile.write(event.encode("utf-8"))
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

    def log_message(self, _format, *_args):
        return


def main():
    global ROLE, LOG_PATH, PORT
    PORT = int(sys.argv[1])
    ROLE = sys.argv[2]
    LOG_PATH = sys.argv[3]
    if ROLE not in ("prefill", "decode"):
        sys.stderr.write("pd engine stub: unknown role {!r}\n".format(ROLE))
        return 2
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
    return 0


if __name__ == "__main__":
    sys.exit(main())
PY
}

write_pd_leg_checker() {
  cat > "$1" <<'PY'
import json
import sys


def read_records(path):
    records = []
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if line:
                records.append(json.loads(line))
    return records


errors = []
prefill = read_records(sys.argv[1])
decode = read_records(sys.argv[2])

# Two client probes (non-streaming + streaming): exactly one P leg and one D
# leg each, never a retried or skipped leg.
if len(prefill) != 2:
    errors.append(
        "prefill engine was called {} time(s), expected 2".format(len(prefill)))
if len(decode) != 2:
    errors.append(
        "decode engine was called {} time(s), expected 2".format(len(decode)))

for index, record in enumerate(prefill):
    if record.get("error"):
        errors.append("prefill request {} was invalid: {}".format(
            index, record["error"]))
    request = record.get("request") or {}
    if request.get("max_tokens") != 1:
        errors.append("prefill request {} max_tokens is {!r}".format(
            index, request.get("max_tokens")))
    if request.get("min_tokens") != 1:
        errors.append("prefill request {} min_tokens is {!r}".format(
            index, request.get("min_tokens")))
    params = request.get("kv_transfer_params")
    if not isinstance(params, dict) or params.get("do_remote_decode") is not True:
        errors.append(
            "prefill request {} did not ask for do_remote_decode".format(index))

for index, record in enumerate(decode):
    if record.get("error"):
        errors.append("decode request {} was invalid: {}".format(
            index, record["error"]))

tickets_prefill = [record.get("ticket") for record in prefill]
tickets_decode = [
    (record.get("request") or {}).get("kv_transfer_params") for record in decode
]
for index, (sent, received) in enumerate(zip(tickets_prefill, tickets_decode)):
    if sent != received:
        errors.append(
            "decode call {} did not receive the prefill ticket: {!r} != {!r}".format(
                index, received, sent))

if errors:
    for error in errors:
        sys.stderr.write("pd handoff leg audit: {}\n".format(error))
    sys.exit(1)
PY
}

run_pd_handoff_scenario() {
  mkdir -p "$WORK/e/tmp"
  write_pd_engine_stub "$WORK/e/engine_stub.py"
  write_pd_leg_checker "$WORK/e/check_pd.py"
  write_sse_client "$WORK/e/stream_client.py"

  local E_INFER E_MGMT E_OBS E_PREFILL E_DECODE
  read -r E_INFER E_MGMT E_OBS E_PREFILL E_DECODE < <(free_ports 5)
  [ -n "${E_DECODE:-}" ] || fail "cannot allocate scenario E ports"

  cat > "$WORK/e/coordinator.json" <<JSON
{"motor_coordinator_config": {
  "api_config": {
    "coordinator_api_host": "127.0.0.1",
    "coordinator_api_infer_port": $E_INFER,
    "coordinator_api_mgmt_port": $E_MGMT,
    "coordinator_obs_port": $E_OBS
  },
  "inference_workers_config": {"num_workers": 2, "worker_metaserver_base_port": 0},
  "scheduler_config": {"enable_pd_separation_fallback_to_hybrid": true},
  "aigw": {"id": "stub-model", "object": "model", "owned_by": "motor"},
  "exception_config": {"infer_timeout": 30}
}}
JSON

  echo "integration_smoke: scenario E ports infer=$E_INFER mgmt=$E_MGMT obs=$E_OBS prefill=$E_PREFILL decode=$E_DECODE"
  : > "$WORK/e/prefill.jsonl"
  : > "$WORK/e/decode.jsonl"
  "$PY" -I "$WORK/e/engine_stub.py" "$E_PREFILL" prefill "$WORK/e/prefill.jsonl" \
    > "$WORK/e/prefill_engine.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  "$PY" -I "$WORK/e/engine_stub.py" "$E_DECODE" decode "$WORK/e/decode.jsonl" \
    > "$WORK/e/decode_engine.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  TMPDIR="$WORK/e/tmp" MOTOR_PROVENANCE_PATH="$WORK/e/provenance.json" \
    "$COORDINATOR" --role daemon --config "$WORK/e/coordinator.json" \
    > "$WORK/e/daemon.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  wait_code "http://127.0.0.1:$E_MGMT/liveness" 200 20 "$WORK/e/liveness.json" \
    || fail "mgmt liveness never became ready"

  cat > "$WORK/e/refresh.json" <<JSON
{"event": "add", "instances": [
  {
    "job_name": "stub-prefill",
    "model_name": "stub-model",
    "engine_type": "vllm",
    "id": 1,
    "role": "prefill",
    "dispatch_capabilities": ["prefill_handoff_decode"],
    "enable_multi_endpoints": false,
    "endpoints": {"127.0.0.1": {"1": {
      "id": 1,
      "ip": "127.0.0.1",
      "business_port": "$E_PREFILL"
    }}}
  },
  {
    "job_name": "stub-decode",
    "model_name": "stub-model",
    "engine_type": "vllm",
    "id": 2,
    "role": "decode",
    "dispatch_capabilities": ["prefill_handoff_decode"],
    "enable_multi_endpoints": false,
    "endpoints": {"127.0.0.1": {"1": {
      "id": 1,
      "ip": "127.0.0.1",
      "business_port": "$E_DECODE"
    }}}
  }
]}
JSON

  REFRESH_CODE="$(http_post_code "http://127.0.0.1:$E_MGMT/instances/refresh" \
    "$(cat "$WORK/e/refresh.json")" "$WORK/e/refresh_response.json")"
  [ "$REFRESH_CODE" = 200 ] || fail "POST /instances/refresh returned ${REFRESH_CODE:-none}"
  read_json_until "http://127.0.0.1:$E_MGMT/instances" 200 20 \
    "$WORK/e/instances.json" 'd.get("count", 0) >= 2' \
    || fail "the coordinator never listed the prefill/decode instances"

  # 1) Non-streaming chat completion: the decode leg's Completion answer is
  #    adapted to Chat and its internal fields are stripped.
  CHAT_BODY='{"model":"stub-model","messages":[{"role":"user","content":"hello"}],"max_tokens":8}'
  CHAT_CODE=""
  i=0
  while [ "$i" -lt 30 ]; do
    CHAT_CODE="$(http_post_code "http://127.0.0.1:$E_INFER/v1/chat/completions" \
      "$CHAT_BODY" "$WORK/e/chat.json")"
    if [ "$CHAT_CODE" = 200 ] \
      && json_expr "$WORK/e/chat.json" \
        'd["choices"][0]["message"]["content"] == "decode-reply"' \
      && json_expr "$WORK/e/chat.json" 'd.get("kv_transfer_params") is None' \
      && json_expr "$WORK/e/chat.json" 'd["choices"][0].get("token_ids") is None'; then
      break
    fi
    CHAT_CODE=""
    i=$((i + 1))
    sleep 1
  done
  [ -n "$CHAT_CODE" ] \
    || fail "non-streaming handoff never returned the decode answer (last attempt failed)"

  # 2) Streaming chat completion: the P leg stays synchronous, the D leg is
  #    relayed as SSE and ends with `[DONE]`.
  i=0
  while [ "$i" -lt 30 ]; do
    rm -f "$WORK/e/stream.json"
    "$PY" -I "$WORK/e/stream_client.py" 127.0.0.1 "$E_INFER" "$WORK/e/stream.json" \
      > "$WORK/e/stream_client.log" 2>&1 || true
    if [ -f "$WORK/e/stream.json" ] \
      && json_expr "$WORK/e/stream.json" 'd.get("status") == 200'; then
      break
    fi
    i=$((i + 1))
    sleep 1
  done
  [ -f "$WORK/e/stream.json" ] || fail "the streaming handoff request never reached the coordinator"
  json_expr "$WORK/e/stream.json" \
    'd.get("content_type", "").lower().startswith("text/event-stream")' \
    || fail "streaming handoff did not answer content-type: text/event-stream"
  json_expr "$WORK/e/stream.json" 'd.get("content") == "q0q1q2q3q4"' \
    || fail "the relayed handoff content does not match the decode fragments"
  json_expr "$WORK/e/stream.json" 'd.get("done") is True' \
    || fail "the relayed handoff stream did not end with data: [DONE]"

  # 3) Neither answer may fall back to the retired 501 stub.
  if grep -q "not implemented by the Rust inference role" \
      "$WORK/e/chat.json" "$WORK/e/stream.json" 2>/dev/null; then
    fail "the handoff 501 stub is still reachable"
  fi

  # 4) Exactly one P leg and one D leg per client probe, and the D leg saw the
  #    exact ticket the P leg returned.
  "$PY" -I "$WORK/e/check_pd.py" "$WORK/e/prefill.jsonl" "$WORK/e/decode.jsonl" \
    || fail "PD handoff leg audit failed (call count or ticket mismatch)"

  echo "SMOKE_PD_HANDOFF=ok"
}

##############################################################################
# Scenario C: controller -> node manager -> coordinator automatic registration
##############################################################################
##############################################################################
# Scenario G (`--lb-policy`): workload-SHM ledger, endpoint scoring, KV
# penalty, retry and the circuit breaker.
#
# One coordinator daemon (in-process scheduler) and eight fake engines:
#   A fast / B slow          -> endpoint-level scoring (one union instance)
#   C slow / D slow          -> concurrent ledger balancing
#   E kv=0.95 / F kv=0.05    -> decode-side KV penalty
#   G 500 / H ok             -> retry + circuit-breaker blocking
# Each phase replaces the instance set with `POST /instances/refresh`
# `{"event":"set"}` and asserts the traffic the engines recorded.
##############################################################################
start_lb_engine() {
  local name="$1" port="$2" delay="$3" kv="$4" fail="$5"
  "$PY" -I "$WORK/lb_engine.py" "$port" "$name" "$delay" "$kv" \
    "$WORK/g/$name.rec" "$fail" > "$WORK/g/$name.log" 2>&1 &
  SMOKE_PIDS+=("$!")
}

lb_refresh() {
  local payload="$1" code
  code="$(http_post_code "http://127.0.0.1:$G_MGMT/instances/refresh" \
    "$payload" "$WORK/g/refresh.json")"
  [ "$code" = 200 ] || fail "POST /instances/refresh returned ${code:-none}"
  json_expr "$WORK/g/refresh.json" 'd["status"] == "success"' \
    || fail "instance refresh was not successful"
}

lb_wait_infer_instances() {
  # The infer snapshot pulls on its 5 s cadence.
  sleep 6
}

run_lb_policy_scenario() {
  mkdir -p "$WORK/g/tmp"
  write_lb_engine_stub "$WORK/lb_engine.py"

  read -r G_INFER G_MGMT G_OBS \
    P_A P_B P_C P_D P_KVH P_KVL P_BAD P_GOOD < <(free_ports 11)
  [ -n "${G_INFER:-}" ] || fail "cannot allocate --lb-policy ports"

  cat > "$WORK/g/coordinator.json" <<JSON
{"motor_coordinator_config": {
  "api_config": {
    "coordinator_api_host": "127.0.0.1",
    "coordinator_api_infer_port": $G_INFER,
    "coordinator_api_mgmt_port": $G_MGMT,
    "coordinator_obs_port": $G_OBS
  },
  "inference_workers_config": {"num_workers": 1, "worker_metaserver_base_port": 0},
  "scheduler_config": {
    "enable_pd_separation_fallback_to_hybrid": true,
    "endpoint_instance_score_weight": 0.05
  },
  "exception_config": {"infer_timeout": 30, "max_retry": 3},
  "circuit_config": {
    "enable": true,
    "failure_threshold": 3,
    "base_timeout_s": 30,
    "max_timeout_s": 300
  },
  "aigw": {"id": "stub-model", "object": "model", "owned_by": "motor"}
}}
JSON

  : > "$WORK/g/a.rec"; : > "$WORK/g/b.rec"
  : > "$WORK/g/c.rec"; : > "$WORK/g/d.rec"
  : > "$WORK/g/e.rec"; : > "$WORK/g/f.rec"
  : > "$WORK/g/g.rec"; : > "$WORK/g/h.rec"
  start_lb_engine a "$P_A" 80 0.0 0
  start_lb_engine b "$P_B" 1200 0.0 0
  start_lb_engine c "$P_C" 450 0.0 0
  start_lb_engine d "$P_D" 450 0.0 0
  start_lb_engine e "$P_KVH" 400 0.95 0
  start_lb_engine f "$P_KVL" 400 0.05 0
  start_lb_engine g "$P_BAD" 0 0.0 1
  start_lb_engine hk "$P_GOOD" 0 0.0 0

  echo "integration_smoke: --lb-policy ports infer=$G_INFER mgmt=$G_MGMT"
  TMPDIR="$WORK/g/tmp" MOTOR_PROVENANCE_PATH="$WORK/g/provenance.json" \
    "$COORDINATOR" --role daemon --config "$WORK/g/coordinator.json" \
    > "$WORK/g/daemon.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  wait_code "http://127.0.0.1:$G_MGMT/liveness" 200 20 "$WORK/g/liveness.json" \
    || fail "mgmt liveness never became ready"

  # 1) the daemon really publishes both shared-memory segments and the infer
  #    worker attaches them from the scheduler response.
  wait_grep "scheduler workload shm /motor-workload-" "$WORK/g/daemon.log" 20 \
    || fail "the daemon never published the workload shm"
  wait_grep "inference workload shm attached" "$WORK/g/daemon.log" 20 \
    || fail "the infer worker never attached the workload shm"
  wait_grep "kv usage shm motor-kv-usage-" "$WORK/g/daemon.log" 20 \
    || fail "the daemon never advertised the kv usage shm"
  wait_grep "inference kv usage shm attached" "$WORK/g/daemon.log" 20 \
    || fail "the infer worker never attached the kv usage shm"

  LB_BODY='{"model":"stub-model","messages":[{"role":"user","content":"hello"}],"max_tokens":8}'
  ALL_OK="yes"

  # 2) endpoint-level scoring: one union instance, A fast / B slow. Once B is
  #    busy the ledger reranks A first, so B receives at most one of the
  #    staggered requests instead of a random 50/50 split.
  lb_refresh '{"event":"set","instances":[{
    "job_name":"lb-union-ep","model_name":"stub-model","engine_type":"vllm",
    "id":101,"role":"union","enable_multi_endpoints":true,
    "endpoints":{"127.0.0.1":{
      "1":{"id":1,"ip":"127.0.0.1","business_port":"'"$P_A"'"},
      "2":{"id":2,"ip":"127.0.0.1","business_port":"'"$P_B"'"}}}
  }]}'
  lb_wait_infer_instances

  LB_PIDS=()
  for i in $(seq 1 8); do
    http_post_code "http://127.0.0.1:$G_INFER/v1/chat/completions" \
      "$LB_BODY" "$WORK/g/ep-$i.json" > "$WORK/g/ep-$i.code" &
    LB_PIDS+=("$!")
    sleep 0.15
  done
  for pid in "${LB_PIDS[@]}"; do wait "$pid"; done
  for i in $(seq 1 8); do
    [ "$(cat "$WORK/g/ep-$i.code")" = 200 ] || ALL_OK="no"
  done
  [ "$ALL_OK" = "yes" ] || fail "endpoint-scoring requests did not all return 200"
  A_COUNT="$(wc -l < "$WORK/g/a.rec")"
  B_COUNT="$(wc -l < "$WORK/g/b.rec")"
  [ "$A_COUNT" -ge 7 ] && [ "$B_COUNT" -le 1 ] \
    || fail "endpoint scoring did not shift load off the slow endpoint (fast=$A_COUNT slow=$B_COUNT)"

  # 3) workload ledger: two equally slow endpoints, four concurrent requests
  #    must spread across both (never 4/0) and every commit must be released.
  lb_refresh '{"event":"set","instances":[{
    "job_name":"lb-union-ledger","model_name":"stub-model","engine_type":"vllm",
    "id":102,"role":"union","enable_multi_endpoints":true,
    "endpoints":{"127.0.0.1":{
      "1":{"id":1,"ip":"127.0.0.1","business_port":"'"$P_C"'"},
      "2":{"id":2,"ip":"127.0.0.1","business_port":"'"$P_D"'"}}}
  }]}'
  lb_wait_infer_instances

  LB_PIDS=()
  for i in $(seq 1 4); do
    http_post_code "http://127.0.0.1:$G_INFER/v1/chat/completions" \
      "$LB_BODY" "$WORK/g/led-$i.json" > "$WORK/g/led-$i.code" &
    LB_PIDS+=("$!")
  done
  for pid in "${LB_PIDS[@]}"; do wait "$pid"; done
  for i in $(seq 1 4); do
    [ "$(cat "$WORK/g/led-$i.code")" = 200 ] || ALL_OK="no"
  done
  [ "$ALL_OK" = "yes" ] || fail "concurrent ledger requests did not all return 200"
  C_COUNT="$(wc -l < "$WORK/g/c.rec")"
  D_COUNT="$(wc -l < "$WORK/g/d.rec")"
  [ "$C_COUNT" -ge 1 ] && [ "$D_COUNT" -ge 1 ] \
    || fail "concurrent requests did not spread across the two endpoints (c=$C_COUNT d=$D_COUNT)"
  ALLOC_COUNT="$(grep -c "infer allocate instance=102" "$WORK/g/daemon.log" || true)"
  RELEASE_COUNT="$(grep -c "infer release instance=102" "$WORK/g/daemon.log" || true)"
  [ "$ALLOC_COUNT" -eq 4 ] || fail "expected 4 ledger commits, saw $ALLOC_COUNT"
  [ "$RELEASE_COUNT" -eq 4 ] || fail "expected 4 ledger releases, saw $RELEASE_COUNT"
  for endpoint in 1 2; do
    grep -Eq "infer release instance=102 endpoint=$endpoint .*tokens=0" "$WORK/g/daemon.log" \
      || fail "endpoint $endpoint never released back to the baseline workload"
  done
  grep -q "infer release .* failed" "$WORK/g/daemon.log" \
    && fail "a workload-SHM release failed"

  # 4) decode KV penalty: same instance, E reports kv=0.95 and F kv=0.05.
  #    Even though the first request may land on E, the penalty reranks F for
  #    the rest of the burst.
  lb_refresh '{"event":"set","instances":[{
    "job_name":"lb-decode-kv","model_name":"stub-model","engine_type":"vllm",
    "id":201,"role":"decode","dispatch_capabilities":["decode_colocation"],
    "enable_multi_endpoints":true,
    "endpoints":{"127.0.0.1":{
      "1":{"id":1,"ip":"127.0.0.1","business_port":"'"$P_KVH"'"},
      "2":{"id":2,"ip":"127.0.0.1","business_port":"'"$P_KVL"'"}}}
  }]}'
  lb_wait_infer_instances
  sleep 2

  LB_PIDS=()
  for i in $(seq 1 8); do
    http_post_code "http://127.0.0.1:$G_INFER/v1/chat/completions" \
      "$LB_BODY" "$WORK/g/kv-$i.json" > "$WORK/g/kv-$i.code" &
    LB_PIDS+=("$!")
    sleep 0.15
  done
  for pid in "${LB_PIDS[@]}"; do wait "$pid"; done
  for i in $(seq 1 8); do
    [ "$(cat "$WORK/g/kv-$i.code")" = 200 ] || ALL_OK="no"
  done
  [ "$ALL_OK" = "yes" ] || fail "KV-penalty requests did not all return 200"
  HIGH_COUNT="$(wc -l < "$WORK/g/e.rec")"
  LOW_COUNT="$(wc -l < "$WORK/g/f.rec")"
  [ "$HIGH_COUNT" -le 3 ] && [ "$LOW_COUNT" -ge $((HIGH_COUNT + 2)) ] \
    || fail "KV usage did not steer traffic off the high-usage endpoint (high=$HIGH_COUNT low=$LOW_COUNT)"

  # 5) retry + circuit breaker: G always answers 500, H answers 200. Every
  #    client request must still succeed, the third G failure opens the
  #    breaker and G is never called again.
  lb_refresh '{"event":"set","instances":[
    {"job_name":"lb-bad","model_name":"stub-model","engine_type":"vllm",
     "id":301,"role":"decode","dispatch_capabilities":["decode_colocation"],
     "enable_multi_endpoints":true,
     "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"'"$P_BAD"'"}}}},
    {"job_name":"lb-good","model_name":"stub-model","engine_type":"vllm",
     "id":302,"role":"decode","dispatch_capabilities":["decode_colocation"],
     "enable_multi_endpoints":true,
     "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"'"$P_GOOD"'"}}}}
  ]}'
  lb_wait_infer_instances

  ALL_OK="yes"
  for i in $(seq 1 12); do
    code="$(http_post_code "http://127.0.0.1:$G_INFER/v1/chat/completions" \
      "$LB_BODY" "$WORK/g/rb-$i.json")"
    [ "$code" = 200 ] || ALL_OK="no"
    sleep 0.25
  done
  [ "$ALL_OK" = "yes" ] || fail "retry did not keep every client request at 200"
  BAD_COUNT="$(wc -l < "$WORK/g/g.rec")"
  GOOD_COUNT="$(wc -l < "$WORK/g/hk.rec")"
  [ "$BAD_COUNT" -eq 3 ] \
    || fail "circuit breaker did not open after three failures (bad=$BAD_COUNT good=$GOOD_COUNT)"
  for i in $(seq 1 4); do
    code="$(http_post_code "http://127.0.0.1:$G_INFER/v1/chat/completions" \
      "$LB_BODY" "$WORK/g/rb2-$i.json")"
    [ "$code" = 200 ] || fail "post-breaker request returned ${code:-none}"
    sleep 0.1
  done
  [ "$(wc -l < "$WORK/g/g.rec")" -eq 3 ] \
    || fail "the circuit-broken endpoint was called after it opened"

  echo "SMOKE_LB_POLICY=ok"
}

##############################################################################
# Scenario H (`--kv-affinity`): prefill KV-cache affinity.
#
# One coordinator daemon (prefill_scheduler_type=kv_cache_affinity), two
# prefill-only fake engines (ids 401/402, one endpoint each) and one fake
# kv-conductor. The engine `/tokenize` maps the fixed vocabulary
# alpha..zeta -> 1..6, so the conductor sees `[1, 2, 3, 4]` for the probe
# prompt. The conductor reports a full 4-token prefix hit on 401 and 0 on 402;
# `unified` affinity must then route every request to 401. Switching the
# conductor to `empty`/`error` must fall back to load balance without failing.
##############################################################################
kv_affinity_refresh() {
  local payload="$1" code
  code="$(http_post_code "http://127.0.0.1:$H_MGMT/instances/refresh" \
    "$payload" "$WORK/h/refresh.json")"
  [ "$code" = 200 ] || fail "POST /instances/refresh returned ${code:-none}"
  json_expr "$WORK/h/refresh.json" 'd["status"] == "success"' \
    || fail "instance refresh was not successful"
}

kv_affinity_post() {
  KV_CODE="$(http_post_code "http://127.0.0.1:$H_INFER/v1/chat/completions" \
    "$KV_BODY" "$WORK/h/answer-$1.json")"
  [ "$KV_CODE" = 200 ] || fail "kv-affinity request $1 returned ${KV_CODE:-none}"
}

kv_affinity_engine_calls() {
  local hi lo
  hi="$(wc -l < "$WORK/h/hi.rec")"
  lo="$(wc -l < "$WORK/h/lo.rec")"
  echo $((hi + lo))
}

run_kv_affinity_scenario() {
  mkdir -p "$WORK/h/tmp"
  write_kv_affinity_engine_stub "$WORK/h/kv_engine.py"
  write_kv_conductor_stub "$WORK/h/conductor.py"

  read -r H_INFER H_MGMT H_OBS H_CON P_HI P_LO < <(free_ports 6)
  [ -n "${H_INFER:-}" ] || fail "cannot allocate --kv-affinity ports"

  : > "$WORK/h/conductor.rec"
  : > "$WORK/h/hi.rec"; : > "$WORK/h/lo.rec"
  : > "$WORK/h/hi.tokenize"; : > "$WORK/h/lo.tokenize"
  echo match > "$WORK/h/conductor.mode"

  cat > "$WORK/h/coordinator.json" <<JSON
{"motor_coordinator_config": {
  "api_config": {
    "coordinator_api_host": "127.0.0.1",
    "coordinator_api_infer_port": $H_INFER,
    "coordinator_api_mgmt_port": $H_MGMT,
    "coordinator_obs_port": $H_OBS
  },
  "inference_workers_config": {"num_workers": 1, "worker_metaserver_base_port": 0},
  "scheduler_config": {
    "prefill_scheduler_type": "kv_cache_affinity",
    "enable_pd_separation_fallback_to_hybrid": true,
    "kv_affinity": {
      "mode": "unified",
      "overlap_credit": 1.0,
      "prefill_load_scale": 1.0,
      "load_weight": 1.0
    },
    "kv_conductor_config": {
      "conductor_service": "127.0.0.1",
      "http_server_port": $H_CON,
      "query_encoding": "json",
      "block_size": 4
    }
  },
  "exception_config": {"infer_timeout": 30, "max_retry": 2},
  "aigw": {"id": "stub-model", "object": "model", "owned_by": "motor"}
}}
JSON

  "$PY" -I "$WORK/h/conductor.py" "$H_CON" "$WORK/h/conductor.rec" \
    "$WORK/h/conductor.mode" 401 402 4 > "$WORK/h/conductor.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  "$PY" -I "$WORK/h/kv_engine.py" "$P_HI" hi "$WORK/h/hi.rec" "$WORK/h/hi.tokenize" \
    > "$WORK/h/hi.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  "$PY" -I "$WORK/h/kv_engine.py" "$P_LO" lo "$WORK/h/lo.rec" "$WORK/h/lo.tokenize" \
    > "$WORK/h/lo.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  echo "integration_smoke: --kv-affinity ports infer=$H_INFER mgmt=$H_MGMT conductor=$H_CON"
  TMPDIR="$WORK/h/tmp" MOTOR_PROVENANCE_PATH="$WORK/h/provenance.json" \
    "$COORDINATOR" --role daemon --config "$WORK/h/coordinator.json" \
    > "$WORK/h/daemon.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  wait_code "http://127.0.0.1:$H_MGMT/liveness" 200 20 "$WORK/h/liveness.json" \
    || fail "mgmt liveness never became ready"
  wait_grep "inference workload shm attached" "$WORK/h/daemon.log" 20 \
    || fail "the infer worker never attached the workload shm"

  # 1) Two prefill-only instances: no routable P/D pair, so the router takes
  #    the hybrid path with role=prefill, where affinity applies.
  kv_affinity_refresh '{"event":"set","instances":[
    {"job_name":"kv-hi","model_name":"stub-model","engine_type":"vllm",
     "id":401,"role":"prefill","enable_multi_endpoints":true,
     "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"'"$P_HI"'"}}}},
    {"job_name":"kv-lo","model_name":"stub-model","engine_type":"vllm",
     "id":402,"role":"prefill","enable_multi_endpoints":true,
     "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"'"$P_LO"'"}}}}
  ]}'
  # The infer snapshot pulls on its 5 s cadence.
  sleep 6

  KV_BODY='{"model":"stub-model","messages":[{"role":"user","content":"alpha beta gamma delta"}],"max_tokens":8}'
  for i in $(seq 1 6); do
    kv_affinity_post "$i"
    sleep 0.1
  done

  # 2) The prompt went through the engine tokenizer (real ids, not a hash):
  #    `/tokenize` returned the fixed vocabulary ids and the conductor query
  #    carried exactly them.
  grep -q '"token_ids": \[1, 2, 3, 4\]' "$WORK/h/hi.tokenize" \
    || fail "the engine /tokenize never produced the expected token ids"
  grep -q '"token_ids": \[1, 2, 3, 4\]' "$WORK/h/conductor.rec" \
    || fail "the conductor query did not carry the engine-tokenized prompt ids"

  # 3) The 4-token cached prefix on 401 beats 402's zero match.
  HI_COUNT="$(wc -l < "$WORK/h/hi.rec")"
  LO_COUNT="$(wc -l < "$WORK/h/lo.rec")"
  [ "$HI_COUNT" -ge 5 ] && [ "$LO_COUNT" -le 1 ] \
    || fail "KV affinity did not route the prefixed prompt to the high-match instance (hi=$HI_COUNT lo=$LO_COUNT)"

  # 4) Conductor unusable -> load-balance fallback, request still 200.
  BEFORE="$(kv_affinity_engine_calls)"
  echo empty > "$WORK/h/conductor.mode"
  kv_affinity_post empty-1
  kv_affinity_post empty-2
  AFTER="$(kv_affinity_engine_calls)"
  [ "$AFTER" -eq $((BEFORE + 2)) ] \
    || fail "empty-conductor requests did not reach an engine (before=$BEFORE after=$AFTER)"

  echo error > "$WORK/h/conductor.mode"
  kv_affinity_post error-1
  kv_affinity_post error-2
  AFTER="$(kv_affinity_engine_calls)"
  [ "$AFTER" -eq $((BEFORE + 4)) ] \
    || fail "failing-conductor requests did not reach an engine (before=$BEFORE after=$AFTER)"

  echo "SMOKE_KV_AFFINITY=ok"
}

##############################################################################
# Scenario I (`--pd-lb-policy`): handoff/trigger P/D legs on the load-balance
# chain. The stub records every chat call, serves `/tokenize` for the prefill
# affinity query, reports a fixed KV usage on `/metrics` and can answer 500.
##############################################################################
write_pd_lb_engine_stub() {
  cat > "$1" <<'PY'
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "stub-model"
PORT = int(sys.argv[1])
ROLE = sys.argv[2]
NAME = sys.argv[3]
RECORD = sys.argv[4]
TOKENIZE_RECORD = sys.argv[5]
KV_USAGE = float(sys.argv[6])
FAIL = sys.argv[7] == "1"
DELAY_MS = int(sys.argv[8]) if len(sys.argv) > 8 else 0
VOCAB = {"alpha": 1, "beta": 2, "gamma": 3, "delta": 4, "epsilon": 5, "zeta": 6}
UNKNOWN = 99
DELTA_FRAGMENTS = ["q0", "q1", "q2", "q3", "q4"]
LOCK = threading.Lock()
STATE = {"ticket": 0}


def append(path, line):
    with LOCK, open(path, "a", encoding="utf-8") as handle:
        handle.write(line + "\n")
        handle.flush()


def token_ids(payload):
    prompt = payload.get("prompt")
    if isinstance(prompt, list):
        return [int(item) for item in prompt]
    if isinstance(prompt, str):
        text = prompt
    else:
        parts = []
        for message in payload.get("messages") or []:
            content = message.get("content")
            if isinstance(content, str):
                parts.append(content)
        text = " ".join(parts)
    return [VOCAB.get(word, UNKNOWN) for word in text.split()]


def next_ticket():
    with LOCK:
        STATE["ticket"] += 1
        return {
            "do_remote_prefill": True,
            "do_remote_decode": False,
            "transfer_id": "ticket-{}".format(STATE["ticket"]),
            "remote_host": "127.0.0.1",
            "remote_port": PORT,
        }


def ticket_present(request):
    params = request.get("kv_transfer_params")
    return (
        isinstance(params, dict)
        and isinstance(params.get("transfer_id"), str)
        and params["transfer_id"].startswith("ticket-")
    )


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _send(self, status, payload):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        if self.path == "/health":
            self._send(200, {"status": "ok"})
        elif self.path == "/v1/models":
            self._send(200, {"object": "list", "data": [
                {"id": MODEL, "object": "model", "owned_by": "stub"}
            ]})
        elif self.path == "/metrics":
            body = (
                "# HELP vllm:kv_cache_usage_perc KV cache usage\n"
                "# TYPE vllm:kv_cache_usage_perc gauge\n"
                'vllm:kv_cache_usage_perc{model_name="%s"} %s\n' % (MODEL, KV_USAGE)
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; version=0.0.4")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self._send(404, {"detail": "not found"})

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", "0") or 0)
        raw = self.rfile.read(length) if length else b"{}"
        try:
            request = json.loads(raw.decode("utf-8"))
        except ValueError:
            request = {}
        path = self.path.rstrip("/")
        if path == "/tokenize":
            ids = token_ids(request)
            append(TOKENIZE_RECORD, json.dumps({"name": NAME, "token_ids": ids}))
            self._send(200, {"count": len(ids), "max_model_len": 2048, "tokens": ids})
            return
        if path != "/v1/chat/completions":
            self._send(404, {"detail": "not found"})
            return
        append(RECORD, NAME)
        if FAIL:
            self._send(500, {"error": "engine exploded"})
            return
        if DELAY_MS > 0:
            # Keep requests in flight long enough for the ledger workload (and
            # therefore the KV-usage penalty) to be non-zero while they overlap.
            time.sleep(DELAY_MS / 1000.0)
        if ROLE == "prefill":
            params = request.get("kv_transfer_params")
            if request.get("max_tokens") != 1 or request.get("min_tokens") != 1:
                self._send(400, {"detail": "prefill request is not one-token"})
                return
            if not isinstance(params, dict) or params.get("do_remote_decode") is not True:
                self._send(400, {"detail": "prefill request lacks do_remote_decode"})
                return
            self._send(200, {
                "id": "cmpl-prefill",
                "object": "text_completion",
                "created": 1,
                "model": MODEL,
                "choices": [{
                    "index": 0,
                    "text": "prefill",
                    "finish_reason": "stop",
                }],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
                "kv_transfer_params": next_ticket(),
            })
            return
        if ROLE == "decode":
            if not ticket_present(request):
                self._send(400, {"detail": "decode request lacks the prefill ticket"})
                return
            if request.get("stream") is True:
                self._send_sse()
                return
            self._send(200, {
                "id": "cmpl-decode",
                "object": "text_completion",
                "created": 1,
                "model": MODEL,
                "choices": [{
                    "index": 0,
                    "text": "decode-reply",
                    "finish_reason": "stop",
                    "token_ids": [7, 8],
                }],
                "usage": {"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3},
                "kv_transfer_params": {"leak": True},
            })
            return
        # Trigger-mode decode: the engine would call the metaserver sidecar;
        # the stub only checks that the callback was configured and answers.
        if not isinstance(request.get("kv_transfer_params"), dict):
            self._send(400, {"detail": "trigger request lacks kv_transfer_params"})
            return
        self._send(200, {
            "id": "chatcmpl-trigger",
            "object": "chat.completion",
            "created": 1,
            "model": MODEL,
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "trigger-reply"},
                "finish_reason": "stop",
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
            "kv_transfer_params": {"leak": True},
        })

    def _send_sse(self):
        self.close_connection = True
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        for fragment in DELTA_FRAGMENTS:
            event = "data: " + json.dumps(
                {"choices": [{"delta": {"content": fragment}}]},
                separators=(",", ":"),
            ) + "\n\n"
            self.wfile.write(event.encode("utf-8"))
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

    def log_message(self, _format, *_args):
        return


def main():
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()


if __name__ == "__main__":
    main()
PY
}

pd_lb_refresh() {
  local payload="$1" code
  code="$(http_post_code "http://127.0.0.1:$P_MGMT/instances/refresh" \
    "$payload" "$WORK/p/refresh.json")"
  [ "$code" = 200 ] || fail "POST /instances/refresh returned ${code:-none}"
  json_expr "$WORK/p/refresh.json" 'd["status"] == "success"' \
    || fail "instance refresh was not successful"
}

pd_lb_assert_ledger() {
  local id alloc release
  for id in "$@"; do
    alloc="$(grep -c "infer allocate instance=$id " "$WORK/p/daemon.log" || true)"
    release="$(grep -c "infer release instance=$id " "$WORK/p/daemon.log" || true)"
    [ "$alloc" -eq "$release" ] \
      || fail "instance $id ledger mismatch: allocate=$alloc release=$release"
    [ "$alloc" -gt 0 ] || fail "instance $id never committed to the ledger"
    grep -Eq "infer release instance=$id .*tokens=0" "$WORK/p/daemon.log" \
      || fail "instance $id never released back to the baseline workload"
  done
  grep -q "infer release .* failed" "$WORK/p/daemon.log" \
    && fail "a workload-SHM release failed"
}

run_pd_lb_policy_scenario() {
  mkdir -p "$WORK/p/tmp"
  write_pd_lb_engine_stub "$WORK/p/engine.py"
  write_kv_conductor_stub "$WORK/p/conductor.py"
  write_sse_client "$WORK/p/stream_client.py"

  local P_INFER P_MGMT P_OBS P_CON P_META P_HI P_LO P_BAD
  local P_DKVH P_DKVL P_DBAD P_DGOOD P_TDHI P_TDLO
  read -r P_INFER P_MGMT P_OBS P_CON P_META P_HI P_LO P_BAD \
    P_DKVH P_DKVL P_DBAD P_DGOOD P_TDHI P_TDLO < <(free_ports 14)
  [ -n "${P_TDLO:-}" ] || fail "cannot allocate --pd-lb-policy ports"

  cat > "$WORK/p/coordinator.json" <<JSON
{"motor_coordinator_config": {
  "api_config": {
    "coordinator_api_host": "127.0.0.1",
    "coordinator_api_infer_port": $P_INFER,
    "coordinator_api_mgmt_port": $P_MGMT,
    "coordinator_obs_port": $P_OBS
  },
  "inference_workers_config": {"num_workers": 1, "worker_metaserver_base_port": $P_META},
  "scheduler_config": {
    "prefill_scheduler_type": "kv_cache_affinity",
    "enable_pd_separation_fallback_to_hybrid": true,
    "endpoint_instance_score_weight": 0.05,
    "kv_affinity": {
      "mode": "unified",
      "overlap_credit": 1.0,
      "prefill_load_scale": 1.0,
      "load_weight": 1.0
    },
    "kv_conductor_config": {
      "conductor_service": "127.0.0.1",
      "http_server_port": $P_CON,
      "query_encoding": "json",
      "block_size": 4
    }
  },
  "exception_config": {"infer_timeout": 30, "max_retry": 3},
  "circuit_config": {
    "enable": true,
    "failure_threshold": 3,
    "base_timeout_s": 30,
    "max_timeout_s": 300
  },
  "aigw": {"id": "stub-model", "object": "model", "owned_by": "motor"}
}}
JSON

  : > "$WORK/p/conductor.rec"
  : > "$WORK/p/conductor.mode"
  echo match > "$WORK/p/conductor.mode"
  local name
  for name in prefill-hi prefill-lo prefill-bad decode-kvhi decode-kvlo \
      decode-bad decode-good trigger-decode-hi trigger-decode-lo; do
    : > "$WORK/p/$name.rec"
    : > "$WORK/p/$name.tokenize"
  done

  "$PY" -I "$WORK/p/conductor.py" "$P_CON" "$WORK/p/conductor.rec" \
    "$WORK/p/conductor.mode" 601 602 4 > "$WORK/p/conductor.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  # port role name kv fail
  "$PY" -I "$WORK/p/engine.py" "$P_HI" prefill prefill-hi \
    "$WORK/p/prefill-hi.rec" "$WORK/p/prefill-hi.tokenize" 0.0 0 \
    > "$WORK/p/prefill-hi.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  "$PY" -I "$WORK/p/engine.py" "$P_LO" prefill prefill-lo \
    "$WORK/p/prefill-lo.rec" "$WORK/p/prefill-lo.tokenize" 0.0 0 \
    > "$WORK/p/prefill-lo.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  "$PY" -I "$WORK/p/engine.py" "$P_BAD" prefill prefill-bad \
    "$WORK/p/prefill-bad.rec" "$WORK/p/prefill-bad.tokenize" 0.0 1 \
    > "$WORK/p/prefill-bad.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  "$PY" -I "$WORK/p/engine.py" "$P_DKVH" decode decode-kvhi \
    "$WORK/p/decode-kvhi.rec" "$WORK/p/decode-kvhi.tokenize" 0.95 0 400 \
    > "$WORK/p/decode-kvhi.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  "$PY" -I "$WORK/p/engine.py" "$P_DKVL" decode decode-kvlo \
    "$WORK/p/decode-kvlo.rec" "$WORK/p/decode-kvlo.tokenize" 0.05 0 400 \
    > "$WORK/p/decode-kvlo.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  "$PY" -I "$WORK/p/engine.py" "$P_DBAD" decode decode-bad \
    "$WORK/p/decode-bad.rec" "$WORK/p/decode-bad.tokenize" 0.0 1 \
    > "$WORK/p/decode-bad.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  "$PY" -I "$WORK/p/engine.py" "$P_DGOOD" decode decode-good \
    "$WORK/p/decode-good.rec" "$WORK/p/decode-good.tokenize" 0.0 0 \
    > "$WORK/p/decode-good.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  "$PY" -I "$WORK/p/engine.py" "$P_TDHI" trigger trigger-decode-hi \
    "$WORK/p/trigger-decode-hi.rec" "$WORK/p/trigger-decode-hi.tokenize" 0.95 0 400 \
    > "$WORK/p/trigger-decode-hi.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  "$PY" -I "$WORK/p/engine.py" "$P_TDLO" trigger trigger-decode-lo \
    "$WORK/p/trigger-decode-lo.rec" "$WORK/p/trigger-decode-lo.tokenize" 0.05 0 400 \
    > "$WORK/p/trigger-decode-lo.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  echo "integration_smoke: --pd-lb-policy ports infer=$P_INFER mgmt=$P_MGMT"
  TMPDIR="$WORK/p/tmp" MOTOR_PROVENANCE_PATH="$WORK/p/provenance.json" \
    "$COORDINATOR" --role daemon --config "$WORK/p/coordinator.json" \
    > "$WORK/p/daemon.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  wait_code "http://127.0.0.1:$P_MGMT/liveness" 200 20 "$WORK/p/liveness.json" \
    || fail "mgmt liveness never became ready"
  wait_grep "inference workload shm attached" "$WORK/p/daemon.log" 20 \
    || fail "the infer worker never attached the workload shm"

  PD_BODY='{"model":"stub-model","messages":[{"role":"user","content":"alpha beta gamma delta"}],"max_tokens":8}'

  # 1) Handoff prefill affinity: two prefill instances, the conductor matches
  #    the four-token prompt prefix on 601 only. Both the non-streaming and the
  #    streaming probe must take the P leg on the high-match endpoint, and the
  #    prompt ids must come from the engine `/tokenize`.
  cat > "$WORK/p/refresh-1.json" <<JSON
{"event":"set","instances":[
  {"job_name":"pd-prefill-hi","model_name":"stub-model","engine_type":"vllm",
   "id":601,"role":"prefill","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_HI"}}}},
  {"job_name":"pd-prefill-lo","model_name":"stub-model","engine_type":"vllm",
   "id":602,"role":"prefill","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_LO"}}}},
  {"job_name":"pd-decode","model_name":"stub-model","engine_type":"vllm",
   "id":701,"role":"decode","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_DGOOD"}}}}
]}
JSON
  pd_lb_refresh "$(cat "$WORK/p/refresh-1.json")"
  # The infer snapshot pulls on its 5 s cadence.
  sleep 6

  PD_CODE="$(http_post_code "http://127.0.0.1:$P_INFER/v1/chat/completions" \
    "$PD_BODY" "$WORK/p/chat.json")"
  [ "$PD_CODE" = 200 ] || fail "handoff chat returned ${PD_CODE:-none}"
  json_expr "$WORK/p/chat.json" \
    'd["choices"][0]["message"]["content"] == "decode-reply"' \
    || fail "handoff chat did not return the decode answer"
  json_expr "$WORK/p/chat.json" 'd.get("kv_transfer_params") is None' \
    || fail "handoff chat leaked kv_transfer_params"

  i=0
  while [ "$i" -lt 30 ]; do
    rm -f "$WORK/p/stream.json"
    "$PY" -I "$WORK/p/stream_client.py" 127.0.0.1 "$P_INFER" "$WORK/p/stream.json" \
      "alpha beta gamma delta" > "$WORK/p/stream_client.log" 2>&1 || true
    if [ -f "$WORK/p/stream.json" ] \
      && json_expr "$WORK/p/stream.json" 'd.get("status") == 200'; then
      break
    fi
    i=$((i + 1))
    sleep 1
  done
  [ -f "$WORK/p/stream.json" ] || fail "the streaming handoff request never succeeded"
  json_expr "$WORK/p/stream.json" 'd.get("content") == "q0q1q2q3q4"' \
    || fail "the streaming handoff content does not match the decode fragments"
  json_expr "$WORK/p/stream.json" 'd.get("done") is True' \
    || fail "the streaming handoff stream did not end with data: [DONE]"

  HI_CALLS="$(wc -l < "$WORK/p/prefill-hi.rec")"
  LO_CALLS="$(wc -l < "$WORK/p/prefill-lo.rec")"
  if ! { [ "$HI_CALLS" -eq 2 ] && [ "$LO_CALLS" -eq 0 ]; }; then
    echo "pd-lb debug: tokenize-hi=$(cat "$WORK/p/prefill-hi.tokenize" 2>/dev/null)" >&2
    echo "pd-lb debug: tokenize-lo=$(cat "$WORK/p/prefill-lo.tokenize" 2>/dev/null)" >&2
    echo "pd-lb debug: conductor=$(cat "$WORK/p/conductor.rec" 2>/dev/null)" >&2
    fail "handoff P leg ignored affinity (hi=$HI_CALLS lo=$LO_CALLS)"
  fi
  # A full cached-prefix hit commits zero prefill workload, so the ledger line
  # proves the P leg really went through the affinity allocation (not a lucky
  # load-balance tie).
  grep -q "infer allocate instance=601 endpoint=1 committed=0 " "$WORK/p/daemon.log" \
    || fail "the handoff P leg did not use the affinity allocation"
  grep -q '"token_ids": \[1, 2, 3, 4\]' "$WORK/p/prefill-hi.tokenize" \
    || fail "the engine /tokenize never produced the expected token ids"
  grep -q '"token_ids": \[1, 2, 3, 4\]' "$WORK/p/conductor.rec" \
    || fail "the conductor query did not carry the engine-tokenized prompt ids"
  # The streaming decode commit is released right after the relay drains.
  sleep 1
  pd_lb_assert_ledger 601 701

  # 2) Decode KV penalty: one decode instance with a high-usage and a
  #    low-usage endpoint. The decode leg must steer the burst to the low one.
  cat > "$WORK/p/refresh-2.json" <<JSON
{"event":"set","instances":[
  {"job_name":"pd-prefill-hi","model_name":"stub-model","engine_type":"vllm",
   "id":603,"role":"prefill","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_HI"}}}},
  {"job_name":"pd-decode-kv","model_name":"stub-model","engine_type":"vllm",
   "id":702,"role":"decode","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{
     "1":{"id":1,"ip":"127.0.0.1","business_port":"$P_DKVH"},
     "2":{"id":2,"ip":"127.0.0.1","business_port":"$P_DKVL"}}}}
]}
JSON
  pd_lb_refresh "$(cat "$WORK/p/refresh-2.json")"
  sleep 6
  # Let the metrics collector publish the 300 ms scrape.
  sleep 2

  PD_PIDS=()
  for i in $(seq 1 8); do
    http_post_code "http://127.0.0.1:$P_INFER/v1/chat/completions" \
      "$PD_BODY" "$WORK/p/kv-$i.json" > "$WORK/p/kv-$i.code" &
    PD_PIDS+=("$!")
    sleep 0.15
  done
  for pid in "${PD_PIDS[@]}"; do wait "$pid"; done
  for i in $(seq 1 8); do
    [ "$(cat "$WORK/p/kv-$i.code")" = 200 ] \
      || fail "KV-penalty request $i did not return 200"
  done
  KV_HIGH="$(wc -l < "$WORK/p/decode-kvhi.rec")"
  KV_LOW="$(wc -l < "$WORK/p/decode-kvlo.rec")"
  [ "$KV_HIGH" -le 3 ] && [ "$KV_LOW" -ge $((KV_HIGH + 2)) ] \
    || fail "decode KV usage did not steer traffic off the high endpoint (high=$KV_HIGH low=$KV_LOW)"
  pd_lb_assert_ledger 603 702
  for endpoint in 1 2; do
    grep -Eq "infer release instance=702 endpoint=$endpoint .*tokens=0" \
      "$WORK/p/daemon.log" \
      || fail "decode endpoint $endpoint never released back to the baseline"
  done

  # 3) Decode retry + circuit breaker: 703 always answers 500, 704 answers 200.
  #    Every client request still succeeds on the retry; after three failures
  #    the bad endpoint is circuit-broken and never called again.
  cat > "$WORK/p/refresh-3.json" <<JSON
{"event":"set","instances":[
  {"job_name":"pd-prefill","model_name":"stub-model","engine_type":"vllm",
   "id":604,"role":"prefill","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_HI"}}}},
  {"job_name":"pd-decode-bad","model_name":"stub-model","engine_type":"vllm",
   "id":703,"role":"decode","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_DBAD"}}}},
  {"job_name":"pd-decode-good","model_name":"stub-model","engine_type":"vllm",
   "id":704,"role":"decode","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_DGOOD"}}}}
]}
JSON
  pd_lb_refresh "$(cat "$WORK/p/refresh-3.json")"
  sleep 6

  for i in $(seq 1 20); do
    PD_CODE="$(http_post_code "http://127.0.0.1:$P_INFER/v1/chat/completions" \
      "$PD_BODY" "$WORK/p/retry-$i.json")"
    [ "$PD_CODE" = 200 ] || fail "decode retry request $i returned ${PD_CODE:-none}"
    sleep 0.25
  done
  for i in $(seq 1 4); do
    PD_CODE="$(http_post_code "http://127.0.0.1:$P_INFER/v1/chat/completions" \
      "$PD_BODY" "$WORK/p/retry2-$i.json")"
    [ "$PD_CODE" = 200 ] || fail "post-breaker decode request $i returned ${PD_CODE:-none}"
    sleep 0.1
  done
  [ "$(wc -l < "$WORK/p/decode-bad.rec")" -eq 3 ] \
    || fail "decode circuit breaker did not stop the bad endpoint after three failures"
  pd_lb_assert_ledger 604 703 704

  # 4) Prefill retry + circuit breaker: 605 always answers 500, 606 answers
  #    200. The retry must take a fresh prefill ticket on the healthy pair.
  cat > "$WORK/p/refresh-4.json" <<JSON
{"event":"set","instances":[
  {"job_name":"pd-prefill-bad","model_name":"stub-model","engine_type":"vllm",
   "id":605,"role":"prefill","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_BAD"}}}},
  {"job_name":"pd-prefill-good","model_name":"stub-model","engine_type":"vllm",
   "id":606,"role":"prefill","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_HI"}}}},
  {"job_name":"pd-decode-good","model_name":"stub-model","engine_type":"vllm",
   "id":705,"role":"decode","dispatch_capabilities":["prefill_handoff_decode"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_DGOOD"}}}}
]}
JSON
  pd_lb_refresh "$(cat "$WORK/p/refresh-4.json")"
  sleep 6

  for i in $(seq 1 20); do
    PD_CODE="$(http_post_code "http://127.0.0.1:$P_INFER/v1/chat/completions" \
      "$PD_BODY" "$WORK/p/pretry-$i.json")"
    [ "$PD_CODE" = 200 ] || fail "prefill retry request $i returned ${PD_CODE:-none}"
    sleep 0.25
  done
  for i in $(seq 1 4); do
    PD_CODE="$(http_post_code "http://127.0.0.1:$P_INFER/v1/chat/completions" \
      "$PD_BODY" "$WORK/p/pretry2-$i.json")"
    [ "$PD_CODE" = 200 ] || fail "post-breaker prefill request $i returned ${PD_CODE:-none}"
    sleep 0.1
  done
  [ "$(wc -l < "$WORK/p/prefill-bad.rec")" -eq 3 ] \
    || fail "prefill circuit breaker did not stop the bad endpoint after three failures"
  pd_lb_assert_ledger 605 606 705

  # 5) Trigger path: concurrent_engine_sync instances still dispatch, and the
  #    decode selection uses the ledger + KV penalty.
  cat > "$WORK/p/refresh-5.json" <<JSON
{"event":"set","instances":[
  {"job_name":"trigger-prefill","model_name":"stub-model","engine_type":"vllm",
   "id":607,"role":"prefill","dispatch_capabilities":["concurrent_engine_sync"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_HI"}}}},
  {"job_name":"trigger-decode-hi","model_name":"stub-model","engine_type":"vllm",
   "id":708,"role":"decode","dispatch_capabilities":["concurrent_engine_sync"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_TDHI"}}}},
  {"job_name":"trigger-decode-lo","model_name":"stub-model","engine_type":"vllm",
   "id":709,"role":"decode","dispatch_capabilities":["concurrent_engine_sync"],
   "enable_multi_endpoints":true,
   "endpoints":{"127.0.0.1":{"1":{"id":1,"ip":"127.0.0.1","business_port":"$P_TDLO"}}}}
]}
JSON
  pd_lb_refresh "$(cat "$WORK/p/refresh-5.json")"
  sleep 6
  sleep 2

  PD_PIDS=()
  for i in $(seq 1 8); do
    http_post_code "http://127.0.0.1:$P_INFER/v1/chat/completions" \
      "$PD_BODY" "$WORK/p/trig-$i.json" > "$WORK/p/trig-$i.code" &
    PD_PIDS+=("$!")
    sleep 0.15
  done
  for pid in "${PD_PIDS[@]}"; do wait "$pid"; done
  for i in $(seq 1 8); do
    [ "$(cat "$WORK/p/trig-$i.code")" = 200 ] \
      || fail "trigger request $i returned $(cat "$WORK/p/trig-$i.code" 2>/dev/null)"
    json_expr "$WORK/p/trig-$i.json" \
      'd["choices"][0]["message"]["content"] == "trigger-reply"' \
      || fail "trigger request $i did not return the decode answer"
  done
  TR_HIGH="$(wc -l < "$WORK/p/trigger-decode-hi.rec")"
  TR_LOW="$(wc -l < "$WORK/p/trigger-decode-lo.rec")"
  [ "$TR_HIGH" -le 3 ] && [ "$TR_LOW" -ge $((TR_HIGH + 2)) ] \
    || fail "trigger decode did not apply the KV penalty (high=$TR_HIGH low=$TR_LOW)"
  # The low-usage decode instance must always carry the ledger; the high one
  # may legitimately see zero requests, but every commit it did get released.
  pd_lb_assert_ledger 709
  TR_HI_ALLOC="$(grep -c "infer allocate instance=708 " "$WORK/p/daemon.log" || true)"
  TR_HI_RELEASE="$(grep -c "infer release instance=708 " "$WORK/p/daemon.log" || true)"
  [ "$TR_HI_ALLOC" -eq "$TR_HI_RELEASE" ] \
    || fail "trigger high-KV ledger mismatch: allocate=$TR_HI_ALLOC release=$TR_HI_RELEASE"
  [ "$(grep -c "infer allocate instance=607 " "$WORK/p/daemon.log" || true)" -eq 0 ] \
    || fail "the trigger path allocated the prefill instance"

  # 6) Both PD legs released every commit and the ledger is back at zero.
  ALLOC_TOTAL="$(grep -c "motor-coordinator: infer allocate " "$WORK/p/daemon.log" || true)"
  RELEASE_TOTAL="$(grep -c "motor-coordinator: infer release " "$WORK/p/daemon.log" || true)"
  [ "$ALLOC_TOTAL" -eq "$RELEASE_TOTAL" ] \
    || fail "PD ledger mismatch: allocate=$ALLOC_TOTAL release=$RELEASE_TOTAL"
  [ "$ALLOC_TOTAL" -ge 20 ] || fail "the PD legs committed too few workload entries"

  echo "SMOKE_PD_LB_POLICY=ok"
}

run_controller_scenario() {
  mkdir -p "$WORK/c/bin" "$WORK/c/tmp"
  write_vllm_stub "$WORK/c/bin/vllm"
  : > "$WORK/c/vllm.marker"

  local C_INFER C_MGMT C_OBS C_CTRL C_NM C_ENGINE
  read -r C_INFER C_MGMT C_OBS C_CTRL C_NM C_ENGINE < <(free_ports 6)
  [ -n "${C_ENGINE:-}" ] || fail "cannot allocate scenario C ports"

  cat > "$WORK/c/coordinator.json" <<JSON
{"motor_coordinator_config": {
  "api_config": {
    "coordinator_api_host": "127.0.0.1",
    "coordinator_api_infer_port": $C_INFER,
    "coordinator_api_mgmt_port": $C_MGMT,
    "coordinator_obs_port": $C_OBS
  },
  "inference_workers_config": {"num_workers": 2, "worker_metaserver_base_port": 0},
  "scheduler_config": {"enable_pd_separation_fallback_to_hybrid": true},
  "aigw": {"id": "stub-model", "object": "model", "owned_by": "motor"},
  "exception_config": {"infer_timeout": 30}
}}
JSON

  cat > "$WORK/c/controller.json" <<JSON
{"motor_controller_config": {
  "api_config": {
    "controller_api_host": "127.0.0.1",
    "controller_api_dns": "127.0.0.1",
    "controller_api_port": $C_CTRL
  },
  "instance_config": {
    "instance_manager_check_interval": 1,
    "instance_assembler_cmd_send_interval": 1,
    "send_cmd_retry_times": 3
  },
  "event_config": {"coordinator_heartbeat_interval": 1}
 },
 "motor_coordinator_config": {
  "api_config": {
    "coordinator_api_host": "127.0.0.1",
    "coordinator_api_dns": "127.0.0.1",
    "coordinator_api_mgmt_port": $C_MGMT
  }
 }}
JSON

  cat > "$WORK/c/user_config.json" <<JSON
{
  "version": "v2.0",
  "motor_deploy_config": {
    "deploy_mode": "single_container",
    "hardware_type": "800I-A3",
    "hybrid_instances_num": 1,
    "single_hybrid_instance_pod_num": 1,
    "hybrid_pod_npu_num": 1
  },
  "motor_engine_union_config": {
    "engine_type": "vllm",
    "enable_multi_endpoints": false,
    "engine_config": {
      "served_model_name": "stub-model",
      "model": "/tmp/stub-model",
      "gpu_memory_utilization": 0.9,
      "data_parallel_size": 1,
      "tensor_parallel_size": 1,
      "pipeline_parallel_size": 1,
      "enable_expert_parallel": false,
      "enforce-eager": true,
      "max_model_len": 2048
    },
    "health_check_config": {
      "health_collector_timeout": 1,
      "health_collector_timeout_retry_attempts": 1,
      "startup_timeout": 30
    },
    "motor_nodemanger_config": {
      "api_config": {"node_manager_port": $C_NM},
      "endpoint_config": {"endpoint_num": 1, "base_port": $C_ENGINE}
    }
  },
  "motor_controller_config": {
    "api_config": {
      "controller_api_host": "127.0.0.1",
      "controller_api_dns": "127.0.0.1",
      "controller_api_port": $C_CTRL
    }
  }
}
JSON

  echo "integration_smoke: scenario C ports infer=$C_INFER mgmt=$C_MGMT controller=$C_CTRL node_manager=$C_NM engine=$C_ENGINE"

  TMPDIR="$WORK/c/tmp" MOTOR_PROVENANCE_PATH="$WORK/c/provenance.json" \
    "$COORDINATOR" --role daemon --config "$WORK/c/coordinator.json" \
    > "$WORK/c/coordinator.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  wait_code "http://127.0.0.1:$C_MGMT/liveness" 200 20 "$WORK/c/liveness.json" \
    || fail "coordinator mgmt liveness never became ready"

  TMPDIR="$WORK/c/tmp" \
    "$CONTROLLER" --config "$WORK/c/controller.json" \
    > "$WORK/c/controller.log" 2>&1 &
  SMOKE_PIDS+=("$!")
  wait_code "http://127.0.0.1:$C_CTRL/liveness" 200 20 "$WORK/c/controller_liveness.json" \
    || fail "controller liveness never became ready"

  PATH="$WORK/c/bin:$PATH" \
  SMOKE_VLLM_MARKER="$WORK/c/vllm.marker" \
  ROLE=union INDEX=0 JOB_NAME=u0 POD_IP=127.0.0.1 \
  USER_CONFIG_PATH="$WORK/c/user_config.json" \
  TMPDIR="$WORK/c" \
    "$NODE_MANAGER" > "$WORK/c/node_manager.log" 2>&1 &
  SMOKE_PIDS+=("$!")

  i=0
  while [ "$i" -lt 30 ]; do
    [ -s "$WORK/c/vllm.marker" ] && break
    i=$((i + 1))
    sleep 1
  done
  [ -s "$WORK/c/vllm.marker" ] || fail "vllm stub was never executed (marker missing)"

  # 1) the Controller registered the NodeManager and assembled the instance.
  wait_grep "assembled and promoted to instance manager" "$WORK/c/controller.log" 30 \
    || fail "the controller never promoted the registered instance"
  wait_grep "start command sent for instance" "$WORK/c/controller.log" 30 \
    || fail "the controller never acknowledged the start command"

  # 2) the Coordinator instance list gained the instance without an operator
  #    `POST /instances/refresh`.
  read_json_until "http://127.0.0.1:$C_MGMT/instances" 200 30 \
    "$WORK/c/instances.json" 'd.get("count", 0) >= 1' \
    || fail "the coordinator never listed the pushed instance"

  # 3) readiness is true.
  read_json_until "http://127.0.0.1:$C_MGMT/readiness" 200 30 \
    "$WORK/c/readiness.json" 'd.get("ready") is True' \
    || fail "the coordinator readiness never became true"

  # 4) inference reaches the engine launched by the node manager.
  CHAT_BODY='{"model":"stub-model","messages":[{"role":"user","content":"hello"}],"max_tokens":8}'
  CHAT_CODE=""
  i=0
  while [ "$i" -lt 30 ]; do
    CHAT_CODE="$(http_post_code "http://127.0.0.1:$C_INFER/v1/chat/completions" \
      "$CHAT_BODY" "$WORK/c/chat.json")"
    if [ "$CHAT_CODE" = 200 ] \
      && json_expr "$WORK/c/chat.json" 'd["choices"][0]["message"]["content"] == "stub-reply"'; then
      break
    fi
    CHAT_CODE=""
    i=$((i + 1))
    sleep 1
  done
  [ -n "$CHAT_CODE" ] || fail "infer POST /v1/chat/completions never reached the node manager engine"

  # 5) the static boot + start command are idempotent: one engine, one marker.
  sleep 2
  MARKER_LINES="$(wc -l < "$WORK/c/vllm.marker")"
  [ "$MARKER_LINES" -eq 1 ] \
    || fail "the node manager launched $MARKER_LINES engines (start command is not idempotent)"

  echo "SMOKE_CONTROLLER=ok"
}

if [ "$CONTROLLER_SCENARIO" -eq 1 ]; then
  run_controller_scenario
  exit $?
fi

if [ "$STREAMING_SCENARIO" -eq 1 ]; then
  run_streaming_scenario
  exit $?
fi

if [ "$PD_HANDOFF_SCENARIO" -eq 1 ]; then
  run_pd_handoff_scenario
  exit $?
fi

if [ "$LB_POLICY_SCENARIO" -eq 1 ]; then
  run_lb_policy_scenario
  exit $?
fi

if [ "$KV_AFFINITY_SCENARIO" -eq 1 ]; then
  run_kv_affinity_scenario
  exit $?
fi

if [ "$PD_LB_POLICY_SCENARIO" -eq 1 ]; then
  run_pd_lb_policy_scenario
  exit $?
fi

##############################################################################
# Scenario A: coordinator daemon + in-process scheduler, no fake scheduler
##############################################################################
mkdir -p "$WORK/a/tmp"
write_http_stub "$WORK/engine_stub.py"

read -r INFER_PORT MGMT_PORT OBS_PORT ENGINE_PORT A_EXTRA < <(free_ports 4)
[ -n "${INFER_PORT:-}" ] || fail "cannot allocate scenario A ports"

cat > "$WORK/a/coordinator.json" <<JSON
{"motor_coordinator_config": {
  "api_config": {
    "coordinator_api_host": "127.0.0.1",
    "coordinator_api_infer_port": $INFER_PORT,
    "coordinator_api_mgmt_port": $MGMT_PORT,
    "coordinator_obs_port": $OBS_PORT
  },
  "inference_workers_config": {"num_workers": 2, "worker_metaserver_base_port": 0},
  "scheduler_config": {"enable_pd_separation_fallback_to_hybrid": true},
  "aigw": {"id": "stub-model", "object": "model", "owned_by": "motor"},
  "exception_config": {"infer_timeout": 30}
}}
JSON

echo "integration_smoke: scenario A ports infer=$INFER_PORT mgmt=$MGMT_PORT obs=$OBS_PORT engine=$ENGINE_PORT"
"$PY" -I "$WORK/engine_stub.py" "$ENGINE_PORT" > "$WORK/a/engine.log" 2>&1 &
SMOKE_PIDS+=("$!")

TMPDIR="$WORK/a/tmp" MOTOR_PROVENANCE_PATH="$WORK/a/provenance.json" \
  "$COORDINATOR" --role daemon --config "$WORK/a/coordinator.json" \
  > "$WORK/a/daemon.log" 2>&1 &
SMOKE_PIDS+=("$!")

wait_code "http://127.0.0.1:$MGMT_PORT/liveness" 200 20 "$WORK/a/liveness.json" \
  || fail "mgmt liveness never became ready"

cat > "$WORK/a/refresh.json" <<JSON
{"event": "add", "instances": [{
  "job_name": "stub-union",
  "model_name": "stub-model",
  "engine_type": "vllm",
  "id": 1,
  "role": "union",
  "enable_multi_endpoints": false,
  "endpoints": {"127.0.0.1": {"1": {
    "id": 1,
    "ip": "127.0.0.1",
    "business_port": "$ENGINE_PORT"
  }}}
}]}
JSON

REFRESH_CODE="$(http_post_code "http://127.0.0.1:$MGMT_PORT/instances/refresh" \
  "$(cat "$WORK/a/refresh.json")" "$WORK/a/refresh_response.json")"
[ "$REFRESH_CODE" = 200 ] || fail "POST /instances/refresh returned ${REFRESH_CODE:-none}"
json_expr "$WORK/a/refresh_response.json" 'd["status"] == "success"' \
  || fail "instance refresh was not successful"

read_json_until "http://127.0.0.1:$INFER_PORT/v1/models" 200 20 \
  "$WORK/a/models.json" 'any(item.get("id") == "stub-model" for item in d["data"])' \
  || fail "infer GET /v1/models never listed the configured model"

CHAT_BODY='{"model":"stub-model","messages":[{"role":"user","content":"hello"}],"max_tokens":8}'
CHAT_CODE=""
i=0
while [ "$i" -lt 30 ]; do
  CHAT_CODE="$(http_post_code "http://127.0.0.1:$INFER_PORT/v1/chat/completions" \
    "$CHAT_BODY" "$WORK/a/chat.json")"
  if [ "$CHAT_CODE" = 200 ] \
    && json_expr "$WORK/a/chat.json" 'd["choices"][0]["message"]["content"] == "stub-reply"'; then
    break
  fi
  CHAT_CODE=""
  i=$((i + 1))
  sleep 1
done
[ -n "$CHAT_CODE" ] || fail "infer POST /v1/chat/completions never reached the engine stub"

if grep -q "scheduler request failed" "$WORK/a/daemon.log"; then
  fail "the inference worker logged a scheduler request timeout"
fi
echo "integration_smoke: scenario A ok (scheduler + coordinator, no fake scheduler)"

##############################################################################
# Scenario B: node manager launches and supervises `vllm serve`
##############################################################################
mkdir -p "$WORK/b/bin"
write_vllm_stub "$WORK/b/bin/vllm"
: > "$WORK/b/vllm.marker"

read -r NM_PORT B_ENGINE_PORT B_EXTRA1 B_EXTRA2 < <(free_ports 4)
[ -n "${NM_PORT:-}" ] || fail "cannot allocate scenario B ports"

cat > "$WORK/b/user_config.json" <<JSON
{
  "version": "v2.0",
  "motor_deploy_config": {
    "deploy_mode": "single_container",
    "hardware_type": "800I-A3",
    "hybrid_instances_num": 1,
    "single_hybrid_instance_pod_num": 1,
    "hybrid_pod_npu_num": 1
  },
  "motor_engine_union_config": {
    "engine_type": "vllm",
    "enable_multi_endpoints": false,
    "engine_config": {
      "served_model_name": "stub-model",
      "model": "/tmp/stub-model",
      "gpu_memory_utilization": 0.9,
      "data_parallel_size": 1,
      "tensor_parallel_size": 1,
      "pipeline_parallel_size": 1,
      "enable_expert_parallel": false,
      "enforce-eager": true,
      "max_model_len": 2048
    },
    "health_check_config": {
      "health_collector_timeout": 1,
      "health_collector_timeout_retry_attempts": 1,
      "startup_timeout": 30
    },
    "motor_nodemanger_config": {
      "api_config": {"node_manager_port": $NM_PORT},
      "endpoint_config": {"endpoint_num": 1, "base_port": $B_ENGINE_PORT}
    }
  }
}
JSON

echo "integration_smoke: scenario B ports node_manager=$NM_PORT engine=$B_ENGINE_PORT"
PATH="$WORK/b/bin:$PATH" \
SMOKE_VLLM_MARKER="$WORK/b/vllm.marker" \
ROLE=union INDEX=0 JOB_NAME=u0 POD_IP=127.0.0.1 \
USER_CONFIG_PATH="$WORK/b/user_config.json" \
TMPDIR="$WORK/b" \
  "$NODE_MANAGER" > "$WORK/b/node_manager.log" 2>&1 &
SMOKE_PIDS+=("$!")

i=0
while [ "$i" -lt 30 ]; do
  [ -s "$WORK/b/vllm.marker" ] && break
  i=$((i + 1))
  sleep 1
done
[ -s "$WORK/b/vllm.marker" ] || fail "vllm stub was never executed (marker missing)"
grep -q " serve " "$WORK/b/vllm.marker" || grep -q " serve" "$WORK/b/vllm.marker" \
  || fail "vllm stub was not invoked with the serve subcommand"

wait_code "http://127.0.0.1:$NM_PORT/readiness" 200 30 "$WORK/b/readiness.json" \
  || fail "node manager readiness never became normal"
wait_code "http://127.0.0.1:$NM_PORT/node-manager/status" 200 10 "$WORK/b/status.json" \
  || fail "node manager status endpoint was unavailable"
json_expr "$WORK/b/status.json" 'd.get("status") is True' \
  || fail "node manager status did not report healthy endpoints"
wait_code "http://127.0.0.1:$B_ENGINE_PORT/health" 200 20 "$WORK/b/engine_health.json" \
  || fail "the engine launched by the node manager is not reachable"

VLLM_PID="$(awk 'NR == 1 {print $1}' "$WORK/b/vllm.marker")"
[ -n "$VLLM_PID" ] || fail "cannot read the vllm stub pid from the marker"
kill -9 "$VLLM_PID" 2>/dev/null || fail "cannot kill the vllm stub pid $VLLM_PID"

i=0
while [ "$i" -lt 40 ]; do
  if [ "$(wc -l < "$WORK/b/vllm.marker")" -ge 2 ]; then
    if wait_code "http://127.0.0.1:$NM_PORT/readiness" 200 2 "$WORK/b/readiness2.json" \
      && wait_code "http://127.0.0.1:$B_ENGINE_PORT/health" 200 2 "$WORK/b/engine_health2.json"; then
      break
    fi
  fi
  i=$((i + 1))
  sleep 1
done
[ "$(wc -l < "$WORK/b/vllm.marker")" -ge 2 ] || fail "the engine was not relaunched after it exited"
wait_code "http://127.0.0.1:$NM_PORT/readiness" 200 20 "$WORK/b/readiness2.json" \
  || fail "node manager readiness did not recover after the engine relaunch"
echo "integration_smoke: scenario B ok (node manager launched and relaunched vllm serve)"

echo "SMOKE_SCHEDULER=ok"
echo "SMOKE_ENGINE_SPAWN=ok"
exit 0
