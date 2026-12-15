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
# Stubs (no docker / NPU / vLLM on the gate):
#   * an HTTP engine stub answering `/v1/models`, `/v1/chat/completions`;
#   * a `vllm` executable that parses `serve --host/--port`, writes a marker on
#     every launch and serves `/health`, `/v1/models` and chat completions;
#   * a prefill/decode engine stub pair for scenario E.
#
# Prints SMOKE_SCHEDULER=ok, SMOKE_ENGINE_SPAWN=ok (default),
# SMOKE_CONTROLLER=ok (`--controller`), SMOKE_STREAMING=ok (`--streaming`) or
# SMOKE_PD_HANDOFF=ok (`--pd-handoff`) and exits 0 on success.

set -u

CONTROLLER_SCENARIO=0
STREAMING_SCENARIO=0
PD_HANDOFF_SCENARIO=0
for arg in "$@"; do
  case "$arg" in
    --controller) CONTROLLER_SCENARIO=1 ;;
    --streaming) STREAMING_SCENARIO=1 ;;
    --pd-handoff) PD_HANDOFF_SCENARIO=1 ;;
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

write_sse_client() {
  cat > "$1" <<'PY'
import http.client
import json
import sys
import time

host = sys.argv[1]
port = int(sys.argv[2])
out_path = sys.argv[3]

payload = json.dumps({
    "model": "stub-model",
    "messages": [{"role": "user", "content": "hello"}],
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
