#!/usr/bin/env bash
# Generate the p7 goldens on the Linux gate interpreter (msgspec + POSIX).
#
#   bash workflow/linux-gate.sh --exec scripts/gen_p7_goldens.sh
#
# Outputs land in the gate workspace; fetch them back with scp:
#   scp -P 41842 root@139.9.119.219:/srv/workspace/mindie-motor-gate/work/fixtures/p7/*.json fixtures/p7/
set -euo pipefail
cd "$(dirname "$0")/.."
PY="${MOTOR_GATE_PYTHON:-/srv/workspace/mindie-motor-gate/venv311/bin/python3}"
[ -x "$PY" ] || PY=python3
# The gate work tree is reused across snapshots; a stale __pycache__ can shadow
# the checked-out reference source (observed: lifecyle.pyc from an older
# revision). Always recompile the reference modules we are freezing.
find motor examples scripts tools -type d -name __pycache__ -prune -exec rm -rf {} + 2>/dev/null || true
"$PY" scripts/gen_p7_kv_launcher_golden.py --out fixtures/p7/kv_launcher_golden.json
"$PY" scripts/gen_p7_yuanrong_golden.py --out fixtures/p7/yuanrong_golden.json
"$PY" scripts/gen_p7_vllm_event_golden.py --out fixtures/p7/vllm_event_map_golden.json
ls -l fixtures/p7
