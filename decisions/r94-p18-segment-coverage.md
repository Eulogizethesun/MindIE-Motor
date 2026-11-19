# 第 94 轮：p18 commit-set 与回滚段覆盖（CAND 内 harness 提交）

decision_id: R94-P18-SEGMENT
owner: p18
触发: 第 94 轮记录 `out/gate-p18.json` 时 `record_phase_gate.sh` 的 commit-set 机检报
`CAND commit(s) not registered: ccb4dfad…, 1c15abda…`。

## 事实

`PHASE_BASE["p18"]=00fbd2ff…`（`cda213cc^`）到 `commits[-1]=1d877c86` 的连续区间内，除两批
产品交付提交外还有两个 p18 范围内提交：

| sha | 标题 | 路径 | R58 分类 |
|---|---|---|---|
| `ccb4dfad` | `[p18] R90 两批契约落地：16 项 harness…` | `.gitignore`、`PLAN.md`、`PROGRESS.md`、`decisions/`、`openspec/`、`scripts/`、`out/not-proven-p18.json` | p18-owned，非 evidence-only |
| `1c15abda` | `[fix-up] rust_ci：BASE 枚举加 p18…` | `scripts/rust_ci.sh` | 无 owner，非 evidence-only |

两者都不能走 extra 准入：

- `ccb4dfad` 标题不是 `[fix-up] pN`，也不满足 rule-landing 的 `… 第N轮 … plan-audit` 形态；
  默认 extra 路径集不允许 `openspec/**` 与 `.gitignore`。
- `1c15abda` 虽只改 `scripts/rust_ci.sh`（默认路径集允许），但标题 `[fix-up] rust_ci` 不匹配
  `[fix-up] pN`，且它不是「gate-script-only 的既有交付」——它是 p0 rust_ci 的 BASE 枚举，
  随 p18 harness 同源落地。为保证 commit-set 双向机检（`commits[]` ⊇ CAND 内本 phase/无主提交）
  不靠放宽准入规则，选择登记进 `commits[]`。

## 处置

1. `commits[]` 按时间序追加 `ccb4dfad`、`1c15abda`，位置在 `ba607953` 之后、`7baaafcc` 之前。
2. `scripts/p18_gate.sh` 新增 `P18_SEG1_COMMITS="${P18_BATCH_A_COMMITS} ccb4dfad 1c15abda"`，
   仅用于 rollback drill 与 `rollback_final_ok`；批 A 身份（`P18_BATCH_A_COMMITS`、
   `P18_BATCH_A_SOURCE_HEAD/PRODUCT_TREE`、`--check-batch-order`）保持三 sha 不变。
3. seg1 的 base 仍是 `cda213cc^ = 00fbd2ff…`；逆序 revert 为 `1c15abda, ccb4dfad, ba607953,
   4ba0ff49, cda213cc`，其后 `cargo check --workspace --locked`。冲突白名单已含
   `scripts/record_phase_gate.sh` 等 harness 路径，冲突按 `decisions/r93-p18-final.md` 裁决。
4. 本提交（只改 `scripts/p18_gate.sh` 与 `decisions/`）在 `1d877c86` 之后，位于 CAND 之外，
   按 gate-script-only 登记 `rollback_extra_commits[]`（decision 指向本文件）。

## 影响

- `out/gate-p18.json` 的 `commits[]` 为 8 个 sha（3 批 A + 2 harness + 3 批 B），
  `rollback_segments[]` 仍为 s2 两段（seg1 5 sha / seg2 3 sha），`rollback_verified_for=1d877c86`。
- 因 `scripts/p18_gate.sh` 变更，`--final` 与 `p18-rust-ci` 必须在本轮新树上重跑后记录；
  不得复用第 93 轮 attempt2 的段日志。
