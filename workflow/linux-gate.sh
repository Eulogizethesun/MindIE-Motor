#!/usr/bin/env bash
# Linux 门禁执行面：把当前工作区快照成游离 commit，推到 Linux 机器上跑 cargo。
#
# 用法（在项目根目录或任意目录都行，脚本自己定位 workdir）：
#   bash workflow/linux-gate.sh                      # 默认 check --workspace --locked
#   bash workflow/linux-gate.sh test -p kv-conductor
#   bash workflow/linux-gate.sh test --workspace --locked
#
# 为什么不是 tar / patch：
#   - 工作区快照用临时 index + commit-tree，天然覆盖新增 / 删除 / 改名 / 二进制；
#   - 只推 git 对象增量，第二轮起通常几百 KB；
#   - target/ 由 .gitignore 排除，构建缓存在远端 $TARGET 里，跨轮保留。
#
# 排除项：.omc（agent 会话状态）、workflow（driver 状态目录）、两个 driver marker。
set -u

HOST="root@139.9.119.219"
PORT="41842"
KEY="$HOME/.ssh/id_ed25519"
REMOTE="/srv/workspace/mindie-motor-gate"
WORK="$REMOTE/work"
TARGET="$REMOTE/target"
TOOLCHAIN="1.95.0"
REPO_URL="ssh://$HOST$REMOTE/repo.git"

SSH_OPTS="-p $PORT -i $KEY -o BatchMode=yes -o StrictHostKeyChecking=no"
export GIT_SSH_COMMAND="ssh $SSH_OPTS"

cd "$(dirname "$0")/.." || { echo "linux-gate: cannot enter workdir" >&2; exit 1; }

MODE="cargo"
if [ "${1:-}" = "--exec" ]; then
  MODE="exec"
  shift
  if [ "$#" -eq 0 ]; then
    echo "linux-gate: --exec needs a script path (relative to workdir)" >&2
    exit 64
  fi
elif [ "$#" -eq 0 ]; then
  set -- check --workspace --locked
fi

idx="$(mktemp -u "${TMPDIR:-/tmp}/rb-gate-index.XXXXXX")"
trap 'rm -f "$idx"' EXIT

echo "linux-gate: source_head=$(git rev-parse HEAD)"
echo "linux-gate: exclusions=.omc/ workflow/ .rb-plan-update.md .rb-phase-update.md"
echo "linux-gate: started_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)"

GIT_INDEX_FILE="$idx" git read-tree HEAD || exit 1
# R73-5: `**/.omc/` is ignored by `.gitignore`, and git errors when an exclude
# pathspec names an ignored path. Use a glob exclusion instead (still drops
# every `.omc`, at any depth, from the snapshot).
GIT_INDEX_FILE="$idx" git add -A -- . \
  ':(exclude,glob)**/.omc' \
  ':(exclude,glob)**/.omc/**' \
  ':(exclude)workflow' \
  ':(exclude).rb-plan-update.md' \
  ':(exclude).rb-phase-update.md' || exit 1
GIT_INDEX_FILE="$idx" git rm -r --cached --ignore-unmatch -- \
  .omc workflow .rb-plan-update.md .rb-phase-update.md || exit 1
tree="$(GIT_INDEX_FILE="$idx" git write-tree)" || exit 1
sha="$(git commit-tree "$tree" -p "$(git rev-parse HEAD)" \
        -m "rb-gate-sync $(date -u +%Y-%m-%dT%H:%M:%SZ)")" || exit 1
echo "linux-gate: tree=$tree commit=$sha"
echo "linux-gate: snapshot_tree=$tree snapshot_sha=$sha"

git push -q --force "$REPO_URL" "$sha:refs/heads/gate-sync" || {
  echo "linux-gate: push failed" >&2
  exit 1
}

# shellcheck disable=SC2086
ssh $SSH_OPTS "$HOST" "cd $WORK && git fetch -q origin refs/heads/gate-sync && git checkout -q -f FETCH_HEAD" || {
  echo "linux-gate: remote checkout failed" >&2
  exit 1
}

if [ "$MODE" = "exec" ]; then
  # shellcheck disable=SC2086
  ssh -n $SSH_OPTS "$HOST" "$REMOTE/run.sh bash $*"
else
  # shellcheck disable=SC2086
  ssh -n $SSH_OPTS "$HOST" "$REMOTE/run.sh cargo $*"
fi
