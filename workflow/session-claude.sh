#!/usr/bin/env bash
# rb-longrun 的每轮会话命令：headless Claude Code，读完 PROMPT.md 做一轮。
set -u
cd "$(dirname "$0")/.." || exit 1
exec claude -p "Read PROMPT.md in the current directory and follow it exactly for one round. Work only on the first failing predicate of bash workflow/integration-gate.sh, then stop." \
  --permission-mode bypassPermissions \
  --model deepseek-v4.1-flash
