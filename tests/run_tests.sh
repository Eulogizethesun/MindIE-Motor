#!/bin/bash
# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

show_help() {
    echo "Usage: $0 [options] [test_path]"
    echo "Options:"
    echo "  -h, --help        Show this help message"
    echo "  -v, --verbose     Show detailed test output"
    echo "  -s                Show test output content"
    echo "  -x                Stop immediately on first failure"
    echo "  -n NUM            Run tests in parallel using NUM processes (default: 6, requires pytest-xdist)"
    echo "  --serial          Run tests serially (disable parallel execution)"
    echo "  --durations=N     Show slowest N test durations"
    echo "  --cov             Enable code coverage statistics"
    echo "  --cov-report=    Specify coverage report format (term/html/xml)"
    echo "  --exclude=        Exclude files/directories from coverage (supports wildcards)"
    echo "  -k EXPRESSION     Only run tests matching the expression"
    echo ""
    echo "Default exclusion rules:"
    echo "  - Test files: */tests/*"
    echo "  - Cache files: */__pycache__/*"
    echo "  - gRPC generated files: */cluster_grpc/*_pb2*.py, */cluster_grpc/*_grpc.py"
    echo "  - Proto generated files: */motor/common/utils/proto/*_pb2*.py, */motor/common/utils/proto/*_grpc.py"
    echo "  - Proto cache files: */motor/common/utils/proto/__pycache__/*"
    echo ""
    echo "Examples:"
    echo "  $0 --cov --cov-report=html tests/controller/"
    echo "  $0 --cov --cov-report=html tests/coordinator/"
    echo "  $0 -v -k 'test_register'"
    echo "  $0 --cov --exclude='motor/config/*' --exclude='motor/utils/logger.py'"
}

# Ensure we're in the project root directory
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

# Clean previous coverage data
rm -f .coverage
rm -rf htmlcov

# Initialize variables
PYTEST_ARGS=""
META_FILE=""
COVERAGE_ENABLED=false
COVERAGE_REPORT="term"
COVERAGE_EXCLUDE=()
PARALLEL_PROCESSES="6"  # Default to 6 parallel processes
DISABLE_PARALLEL=false
HAS_WARNINGS=false

# Default excluded files/directories (generated files, test files, etc.)
DEFAULT_EXCLUDES=(
    "*/tests/*"
    "*/__pycache__/*"
    "*/cluster_grpc/*_pb2*.py"
    "*/cluster_grpc/*_grpc.py"
    "*/motor/common/utils/proto/*_pb2*.py"
    "*/motor/common/utils/proto/*_grpc.py"
    "*/motor/common/utils/proto/__pycache__/*"
)

# Set PYTHONPATH
export PYTHONPATH="$ROOT_DIR:$PYTHONPATH"
export PYTHONPATH="$ROOT_DIR/motor:$PYTHONPATH"

# Parse command line arguments
while [[ $# -gt 0 ]]; do
    case $1 in
        -h|--help)
            show_help
            exit 0
            ;;
        -n)
            PARALLEL_PROCESSES="$2"
            shift 2
            ;;
        -n*)
            PARALLEL_PROCESSES="${1#-n}"
            shift
            ;;
        --serial)
            DISABLE_PARALLEL=true
            shift
            ;;
        --meta)
            META_FILE="$2"
            shift 2
            ;;
        --meta=*)
            META_FILE="${1#*=}"
            shift
            ;;
        --cov)
            COVERAGE_ENABLED=true
            shift
            ;;
        --cov-report=*)
            COVERAGE_REPORT="${1#*=}"
            shift
            ;;
        --exclude=*)
            COVERAGE_EXCLUDE+=("${1#*=}")
            shift
            ;;
        *)
            PYTEST_ARGS="$PYTEST_ARGS $1"
            shift
            ;;
    esac
done

# Check if required packages are installed
check_dependencies() {
    echo "Checking test dependencies..."

    local missing=()
    local check label packages
    local -a checks=(
        "pytest|import pytest|pytest"
        "pytest-cov|import pytest_cov|pytest-cov"
        "pytest-asyncio|import pytest_asyncio|pytest-asyncio"
        "pytest-xdist|import xdist|pytest-xdist"
        "fastapi|import fastapi; assert tuple(map(int, fastapi.__version__.split('.')[:2])) >= (0, 100)|fastapi>=0.100.0"
        "uvicorn|import uvicorn|uvicorn[standard]>=0.15.0"
        "grpcio|import grpc|grpcio>=1.82.1"
        "grpcio-tools|import grpc_tools|grpcio-tools>=1.82.1 protobuf>=7.35.1,<8.0.0"
        "pydantic|import pydantic; assert int(pydantic.__version__.split('.', 1)[0]) == 2|pydantic>=2.0.0,<3.0.0"
        "pyOpenSSL|from OpenSSL import crypto|pyOpenSSL>=21.0.0"
        "requests|import requests|requests>=2.25.0"
        "httpx|import httpx|httpx>=0.24.0"
        "opentelemetry-sdk|import opentelemetry.sdk|opentelemetry-sdk"
        "kubernetes|import kubernetes|kubernetes"
        "confluent-kafka|import confluent_kafka|confluent-kafka"
        "tqdm|import tqdm|tqdm"
    )

    for check in "${checks[@]}"; do
        label="${check%%|*}"
        packages="${check##*|}"
        check="${check#*|}"
        check="${check%%|*}"
        if ! python3 -c "${check}" 2>/dev/null; then
            if [ "${MOTOR_TEST_NO_INSTALL:-0}" = "1" ]; then
                echo "[MISSING] ${label} (needed: ${packages})"
                missing+=("${label}")
            else
                echo "Installing ${label}..."
                # shellcheck disable=SC2086
                pip install ${packages} || true
            fi
        fi
    done

    # Check other potentially needed test dependencies (never installed).
    python3 -c "import asyncio" 2>/dev/null || { echo "asyncio is not available, this may affect async tests"; }
    python3 -c "import tempfile" 2>/dev/null || { echo "tempfile is not available, this may affect temporary file tests"; }

    if [ "${#missing[@]}" -gt 0 ]; then
        echo "[FAIL] missing test dependencies (MOTOR_TEST_NO_INSTALL=1): ${missing[*]}" >&2
        echo "[FAIL] preinstall them on this runner; pip install is forbidden in gated runs" >&2
        echo "Dependency check completed"
        exit 1
    fi

    echo "Dependency check completed"
}

# Ensure dependency packages are installed
check_dependencies

# Generate protobuf files if needed
generate_proto_files() {
    echo "Checking and generating protobuf files..."
    if [ -f "$ROOT_DIR/scripts/generate_proto.sh" ]; then
        "$ROOT_DIR/scripts/generate_proto.sh"
    else
        echo "Warning: generate_proto.sh not found. Skipping protobuf generation."
        echo "If you encounter import errors, please run: scripts/generate_proto.sh"
    fi
}

generate_proto_files

# Build pytest command
CMD="pytest"

# Enable color output (force color on since we're using tee which may interfere with auto-detection)
# Check if color option is not already specified in PYTEST_ARGS
if ! echo " $PYTEST_ARGS " | grep -qE " (--color=|--color )"; then
    CMD="$CMD --color=yes"
fi

# If parallel execution is enabled and not disabled
if [ "$DISABLE_PARALLEL" = false ] && [ -n "$PARALLEL_PROCESSES" ]; then
    CMD="$CMD -n $PARALLEL_PROCESSES"
fi

# If coverage statistics are enabled
if [ "$COVERAGE_ENABLED" = true ]; then
    # Create temporary .coveragerc configuration file
    COVERAGERC_FILE=".coveragerc.tmp"
    cat > "$COVERAGERC_FILE" << EOF
[run]
source = motor
omit =
EOF

    # Add exclusion file configuration (default exclusion rules + user-specified rules)
    for exclude_pattern in "${DEFAULT_EXCLUDES[@]}"; do
        echo "    $exclude_pattern" >> "$COVERAGERC_FILE"
    done

    if [ ${#COVERAGE_EXCLUDE[@]} -gt 0 ]; then
        for exclude_pattern in "${COVERAGE_EXCLUDE[@]}"; do
            echo "    $exclude_pattern" >> "$COVERAGERC_FILE"
        done
    fi

    # Specify source code path and test path
    CMD="$CMD --cov=motor --cov-report=$COVERAGE_REPORT --cov-config=$COVERAGERC_FILE"
fi

# Add other pytest arguments
if [ ! -z "$PYTEST_ARGS" ]; then
    CMD="$CMD $PYTEST_ARGS"
else
    # If no test path is specified, run all tests by default
    CMD="$CMD tests/"
fi

# Function: Parse and display test result summary
show_test_summary() {
    local exit_code=$1
    local output_file=$2

    echo ""
    echo "=========================================="
    echo "Test Result Summary"
    echo "=========================================="

    # Extract test statistics from output
    if [ -f "$output_file" ]; then
        # Extract test statistics line (usually contains passed, failed, skipped, warnings, etc.)
        local stats=$(grep -E "(passed|failed|error|skipped|warnings|warnings summary)" "$output_file" | tail -1)

        # Extract statistics from the last few lines of pytest output (pytest usually shows summary in the last line)
        # Look for the pytest summary line which typically looks like: "606 passed, 5 warnings in 10.43s"
        local last_lines=$(tail -10 "$output_file")

        # Find the pytest summary line (contains "passed" or "failed" and ends with time)
        local summary_line=$(echo "$last_lines" | grep -E "[0-9]+ (passed|failed|error)" | grep -E "in [0-9]+\.[0-9]+s" | tail -1)

        # If summary line not found in last 10 lines, search more broadly
        if [ -z "$summary_line" ]; then
            summary_line=$(grep -E "[0-9]+ (passed|failed|error)" "$output_file" | grep -E "in [0-9]+\.[0-9]+s" | tail -1)
        fi

        # Initialize variables
        passed=0
        failed=0
        errors=0
        skipped=0
        warnings=0

        # Extract counts for various test states from the summary line
        if [ -n "$summary_line" ]; then
            passed=$(echo "$summary_line" | grep -oE "[0-9]+ passed" | grep -oE "[0-9]+" | head -1 || echo "0")
            failed=$(echo "$summary_line" | grep -oE "[0-9]+ failed" | grep -oE "[0-9]+" | head -1 || echo "0")
            errors=$(echo "$summary_line" | grep -oE "[0-9]+ error" | grep -oE "[0-9]+" | head -1 || echo "0")
            skipped=$(echo "$summary_line" | grep -oE "[0-9]+ skipped" | grep -oE "[0-9]+" | head -1 || echo "0")
            # Extract warnings (supports both "warning" and "warnings")
            warnings=$(echo "$summary_line" | grep -oE "[0-9]+ warnings?" | grep -oE "[0-9]+" | head -1 || echo "0")
        else
            # Fallback: try to extract from last lines without summary line format
            passed=$(echo "$last_lines" | grep -oE "[0-9]+ passed" | grep -oE "[0-9]+" | head -1 || echo "0")
            failed=$(echo "$last_lines" | grep -oE "[0-9]+ failed" | grep -oE "[0-9]+" | head -1 || echo "0")
            errors=$(echo "$last_lines" | grep -oE "[0-9]+ error" | grep -oE "[0-9]+" | head -1 || echo "0")
            skipped=$(echo "$last_lines" | grep -oE "[0-9]+ skipped" | grep -oE "[0-9]+" | head -1 || echo "0")
            warnings=$(echo "$last_lines" | grep -oE "[0-9]+ warnings?" | grep -oE "[0-9]+" | head -1 || echo "0")
        fi


        # If still not found, try searching the entire file
        if [ -z "$passed" ] || [ "$passed" = "0" ]; then
            passed=$(grep -oE "[0-9]+ passed" "$output_file" | grep -oE "[0-9]+" | head -1 || echo "0")
            failed=$(grep -oE "[0-9]+ failed" "$output_file" | grep -oE "[0-9]+" | head -1 || echo "0")
            errors=$(grep -oE "[0-9]+ error" "$output_file" | grep -oE "[0-9]+" | head -1 || echo "0")
            skipped=$(grep -oE "[0-9]+ skipped" "$output_file" | grep -oE "[0-9]+" | head -1 || echo "0")
            # Also search for warnings in the entire file
            if [ -z "$warnings" ] || [ "$warnings" = "0" ]; then
                warnings=$(grep -oE "[0-9]+ warnings?" "$output_file" | grep -oE "[0-9]+" | head -1 || echo "0")
            fi

        fi

        # Check if there are warnings (from summary line)
        if [ -n "$warnings" ] && [ "$warnings" != "0" ]; then
            HAS_WARNINGS=true
        fi

        # Display statistics
        echo "Test Status:"
        local has_stats=false

        if [ -n "$passed" ] && [ "$passed" != "0" ]; then
            echo "  ✓ Passed: $passed"
            has_stats=true
        fi
        if [ -n "$failed" ] && [ "$failed" != "0" ]; then
            echo "  ✗ Failed: $failed"
            has_stats=true
        fi
        if [ -n "$errors" ] && [ "$errors" != "0" ]; then
            echo "  ✗ Errors: $errors"
            has_stats=true
        fi
        if [ -n "$skipped" ] && [ "$skipped" != "0" ]; then
            echo "  ⊘ Skipped: $skipped"
            has_stats=true
        fi
        if [ "$HAS_WARNINGS" = true ]; then
            echo "  ⚠ Warnings: $warnings"
            has_stats=true
        fi

        # If no statistics were extracted, show a hint
        if [ "$has_stats" = false ]; then
            echo "  (Unable to extract detailed statistics from output)"
        fi

        # Display overall status
        echo ""
        echo "Overall Status:"
        if [ $exit_code -eq 0 ]; then
            if [ "$HAS_WARNINGS" = true ]; then
                echo "  ⚠ All tests passed, but with warnings"
            else
                echo "  ✓ All tests passed"
            fi
        else
            case $exit_code in
                1)
                    echo "  ✗ Tests failed"
                    ;;
                2)
                    echo "  ✗ Tests interrupted"
                    ;;
                3)
                    echo "  ✗ Internal error"
                    ;;
                4)
                    echo "  ✗ pytest usage error"
                    ;;
                5)
                    echo "  ✗ No tests collected"
                    ;;
                *)
                    echo "  ✗ Unknown error (exit code: $exit_code)"
                    ;;
            esac
        fi

        # If there are failures or errors, show hint for failure details location
        if [ "$failed" -gt 0 ] 2>/dev/null || [ "$errors" -gt 0 ] 2>/dev/null; then
            echo ""
            echo "Hint: Check the output above for detailed information about failed tests"
        fi

        # If there are warnings, show hint for warning details
        if [ "$HAS_WARNINGS" = true ]; then
            echo ""
            echo "Hint: Check the output above for detailed warning information"
        fi
    else
        # If no output file, judge based on exit code
        echo "Test Status:"
        if [ $exit_code -eq 0 ]; then
            echo "  ✓ All tests passed"
        else
            echo "  ✗ Tests did not pass completely (exit code: $exit_code)"
        fi
    fi

    echo "=========================================="
    echo ""
}

# Execute test command
echo "Executing command: $CMD"

# Create temporary file to capture output
OUTPUT_FILE=$(mktemp)
trap "rm -f $OUTPUT_FILE" EXIT

# Ensure terminal width is detected correctly for progress alignment
# Get terminal width, default to 80 if not available
TERM_WIDTH=${COLUMNS:-$(tput cols 2>/dev/null || echo 80)}
export COLUMNS=$TERM_WIDTH

# Execute tests and capture output and exit code
$CMD 2>&1 | tee "$OUTPUT_FILE"
TEST_EXIT_CODE=${PIPESTATUS[0]}

# Display test result summary
show_test_summary $TEST_EXIT_CODE "$OUTPUT_FILE"

# JUnit commit binding (PLAN.md A12.10): write the meta file next to the JUnit.
# A12.10 (19th revision): python_version/platform must come from the same
# interpreter that ran pytest, not a side-channel python3 on PATH.
META_PYTHON=""
_pytest_exe="$(command -v pytest 2>/dev/null || true)"
if [ -n "$_pytest_exe" ] && [ -f "$_pytest_exe" ]; then
    _shebang="$(head -n 1 "$_pytest_exe" 2>/dev/null || true)"
    case "$_shebang" in
        '#!'*)
            _interp="${_shebang#\#!}"
            _interp="${_interp%% *}"
            if [ "$(basename "$_interp")" = "env" ]; then
                _interp="${_shebang#\#! }"
                _interp="${_interp#* }"
                _interp="${_interp%% *}"
            fi
            if command -v "$_interp" >/dev/null 2>&1; then
                META_PYTHON="$_interp"
            fi
            ;;
    esac
fi
if [ -z "$META_PYTHON" ]; then
    for _candidate in python python3; do
        command -v "$_candidate" >/dev/null 2>&1 || continue
        if "$_candidate" -c 'import pytest' >/dev/null 2>&1; then
            META_PYTHON="$_candidate"
            break
        fi
    done
fi
META_PYTHON="${META_PYTHON:-python3}"
if [ -n "$META_FILE" ]; then
    JUNIT_XML=""
    read -r -a _pytest_arg_list <<< "$PYTEST_ARGS"
    for ((_i = 0; _i < ${#_pytest_arg_list[@]}; _i++)); do
        case "${_pytest_arg_list[$_i]}" in
            --junitxml=*) JUNIT_XML="${_pytest_arg_list[$_i]#--junitxml=}" ;;
            --junitxml) JUNIT_XML="${_pytest_arg_list[$((_i + 1))]:-}" ;;
        esac
    done
    RBT_META_FILE="$META_FILE" RBT_JUNIT="$JUNIT_XML" RBT_ARGV="$CMD" \
    RBT_PYTEST_EXE="$(command -v pytest 2>/dev/null || true)" \
    RBT_COMMIT_SHA="$(git -C "$ROOT_DIR" rev-parse HEAD 2>/dev/null || true)" \
    RBT_TESTED_TREE="$(git -C "$ROOT_DIR" rev-parse 'HEAD^{tree}' 2>/dev/null || true)" \
    "${META_PYTHON}" -I - <<'PY'
import datetime
import hashlib
import json
import os
import pathlib
import sys
import tempfile

target = pathlib.Path(os.environ["RBT_META_FILE"])
junit = os.environ.get("RBT_JUNIT") or ""
document = {
    "commit_sha": os.environ.get("RBT_COMMIT_SHA") or None,
    "tested_tree": os.environ.get("RBT_TESTED_TREE") or None,
    "generated_at": datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z"),
    "argv": os.environ.get("RBT_ARGV"),
    "python_version": sys.version.split()[0],
    "platform": sys.platform,
    "pytest_python": sys.executable,
    "pytest_executable": os.environ.get("RBT_PYTEST_EXE") or None,
    "junit": junit or None,
    "junit_sha256": (
        hashlib.sha256(pathlib.Path(junit).read_bytes()).hexdigest()
        if junit and pathlib.Path(junit).is_file()
        else None
    ),
}
target.parent.mkdir(parents=True, exist_ok=True)
handle_fd, tmp_path = tempfile.mkstemp(dir=str(target.parent), prefix=".meta-", suffix=".tmp")
try:
    with os.fdopen(handle_fd, "w", encoding="utf-8", newline="\n") as handle:
        handle.write(json.dumps(document, indent=2, ensure_ascii=False) + "\n")
    os.replace(tmp_path, target)
finally:
    if os.path.exists(tmp_path):
        os.unlink(tmp_path)
print("[OK] wrote %s (commit_sha=%s platform=%s)" % (target, document["commit_sha"], document["platform"]))
PY
fi

if [ $TEST_EXIT_CODE -eq 0 ]; then
    echo ""
    if [ "$HAS_WARNINGS" = true ]; then
        echo "✓ All tests passed ($warnings warning(s) — see warnings summary above)"
    else
        echo "✓ All tests passed"
    fi
fi

# Clean up temporary files
if [ -f ".coveragerc.tmp" ]; then
    rm -f ".coveragerc.tmp"
fi

# Exit based on test results (warnings are reported but do not affect exit code)
exit $TEST_EXIT_CODE
