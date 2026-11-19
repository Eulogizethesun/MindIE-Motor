#!/usr/bin/env bash
# Generate the p3 config golden on the Linux gate interpreter.
#
#   bash workflow/linux-gate.sh --exec scripts/gen_config_golden.sh \
#       --python /srv/workspace/mindie-motor-gate/venv311/bin/python --corpus fixtures/config
#
# `motor-config`'s parity goldens must come from the frozen Python reference on
# a POSIX surface (NodeManagerConfig uses safe_open + uid/gid checks).
set -euo pipefail
cd "$(dirname "$0")/.."
PY=python3
if [ "${1:-}" = "--python" ]; then
  PY="${2:?--python needs an interpreter path}"
  shift 2
fi
exec "$PY" scripts/gen_config_golden.py "$@"
