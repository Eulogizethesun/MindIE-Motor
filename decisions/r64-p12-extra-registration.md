# p12 rollback extra 全量枚举与 `148c37c9` 准入（第 63 轮 plan-audit A3）

日期：2026-11-17（iteration 64，run 20261115T171346Z-2393d5，plan-audit `1794866822`）

## 背景

`out/gate-p12.json` 此前只登记 `55305926`、`ab0a4ab8` 两条 extra，导致
`commit-set` 无解：`git rev-list d32f2583..5bb17b28` 中还有多个只触
`scripts/**` / 方案文本的提交未登记；其中 `148c37c9`
（`[docs] iteration 48：消费第 48 轮 plan-audit 修订并同步 p12 验收面`）既不是
`[fix-up] 第 N 轮 plan-audit` 形态（第 58 轮 R58-1 原正则），也不能进入
`commits[]`——它是 p12 第二段回滚的 `base`，revert 它等于撤销第 48 轮验收面修订。

第 63 轮 plan-audit 裁决（`workflow/plan-audit/1794866822/decision.md` G1/G3）：
R58-1 **补第二形态** `[docs] iteration N … plan-audit`（与第一式共用同一路径闭集与
禁止项），并要求对区间**全量枚举**后逐条登记。

## 全量枚举与判定

`git rev-list --reverse d32f2583..5bb17b28` 共 32 个提交，其中：

- `[evidence]` 前缀提交 ⇒ 候选集按 PLAN §Phases 第 1 条剔除（14 条）；
- `[feat] p12` / `[fix-up] p12 …` 产品提交 ⇒ 进入 `commits[]`（8 条：
  `f40fe9eb`、`e8c761d6`、`679236b0`、`653bd20f`、`5f46261a`、`9419c2c4`、
  `8d6ca22e`、`5bb17b28`）；
- `[fix-up] p11 gate…`（`0086c2a0`）⇒ 归属 p11，`CAND_FOREIGN` 跳过（不进 p12）；
- `[fix-up] p0 harness R48…`（`c7c48c01`）⇒ 归属 p0，`CAND_FOREIGN` 跳过（不进 p12）；
- 其余 8 条按 `rollback_extra_commits[]` 登记（不进 `commits[]`、不进回滚、
  不改变批数）；`ab0a4ab8` 是既有 extra（位于区间之后的 tail），一并保留：

| sha | 标题 | 准入类 |
|---|---|---|
| `55305926` | `[fix-up] p12_gate：重记分支派生 fixture 基线` | R38-12（仅 `scripts/**`） |
| `ab0a4ab8` | `[fix-up] p0 harness：p12-metrics-golden selftest fixture 对齐` | R38-12（仅 `scripts/**`） |
| `726561b3` | `[fix-up] 第 42 轮 plan-audit…` | R58-1 第一式 |
| `336d3303` | `[fix-up] 第 45 轮 plan-audit…` | R58-1 第一式 |
| `f37a5326` | `[fix-up] 第 42 轮 p0 harness…` | R38-12（仅 `scripts/**`） |
| `d4db23b6` | `[fix-up] r47 p0 gate 重记…` | R38-12（`scripts/**` + `decisions/**`） |
| `467df389` | `[fix-up] p12_rollback：回滚树内使用可迁移的上游测试 helper` | R38-12（仅 `scripts/**`） |
| `148c37c9` | `[docs] iteration 48：…plan-audit…` | R58-1 第二式（第 63 轮新增） |
| `f8194201` | `[docs] iteration 50：…plan-audit…` | R58-1 第二式（第 63 轮新增） |

`f8194201` 不在第 63 轮裁决正文的“至少 8 条”清单内，但全量枚举
（A3 的硬要求）显示它同样落在区间且非候选豁免，故一并登记；这是枚举结果，
不是新的准入放宽。

## `base` 等于已登记 extra

p12 第二段回滚（`out/p12-rollback-seg2.attempt5.log`）的
`rollback_segments[].base = 148c37c9`。PLAN §p12（第 63 轮 A3）明确：
`base` **允许**等于一个已登记为 extra 的 sha——extra 从不被 revert，因此不违反
“`base` ≠ 被 revert 的 sha”。本文件即该情形的落盘说明。

## 同一规则的两处执行面

`scripts/record_phase_gate.sh` 与 `scripts/check_progress_schema.sh` 的
`RULE_LANDING_TITLE_RE` 使用同一正则字面：

```python
RULE_LANDING_TITLE_RE = re.compile(r"(?i)^\[(?:fix-?up|docs)\]\s*(?:第\s*\d+\s*轮|iteration\s+\d+)[^\n]*plan-audit")
```

两式共用同一路径闭集与同一禁止项（`crates/`、`fixtures/`、`capabilities/`、
`parity/`、`tests/`、`build.sh`、`setup.py`、`motor/**` 一律拒绝）；不含
`plan-audit` 的任意 `[docs]` 标题不获准入（两份脚本的 `--selftest` 各含反例）。
