#!/usr/bin/env bash
# Generate the p9 goldens on the Linux gate interpreter (pydantic available).
#
#   bash workflow/linux-gate.sh --exec scripts/gen_p9_goldens.sh
#
# Outputs land in the gate workspace; fetch them back with scp:
#   scp -P 41842 root@139.9.119.219:/srv/workspace/mindie-motor-gate/work/fixtures/p9/*.json fixtures/p9/
set -euo pipefail
cd "$(dirname "$0")/.."
PY="${MOTOR_GATE_PYTHON:-/srv/workspace/mindie-motor-gate/venv311/bin/python3}"
[ -x "$PY" ] || PY=python3
# The gate work tree is reused across snapshots; a stale __pycache__ can shadow
# the checked-out reference source. Recompile the modules we are freezing.
find motor scripts -type d -name __pycache__ -prune -exec rm -rf {} + 2>/dev/null || true
"$PY" -I scripts/gen_p9_configmap_golden.py
ls -l fixtures/p9
