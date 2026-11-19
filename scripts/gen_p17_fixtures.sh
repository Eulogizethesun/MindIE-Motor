#!/usr/bin/env bash
# Run the p17 fixture generator with the gate interpreter (dev-only, A10/A12).
set -u

cd "$(dirname "$0")/.." || exit 1

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV}/bin/python3" ]; then
    PYTHON_BIN="${VENV}/bin/python3"
fi

exec "${PYTHON_BIN}" -I scripts/gen_p17_api_surface.py "$@"
