# mindie-motor-master 方案（当前契约版）

## 执行面（2026-11-16 用户裁决）

> **本仓库是本地仓库**：`git remote` 只有从未推送的 GitHub 镜像，没有项目远端、没有 CI 流水线。一切“推送分支 / 开 MR / 触发流水线 /
> job 名 + commit sha / GitCode·atomgit / `refs/merge-requests/*`”**均已作废**，不得以任何形式重新引入为 phase 门禁或验收条件。
> **用户裁决留痕**：`PROGRESS.md` 的 `Next` 与轮次日志必须各有一行 `user-authorized deviation: 本地仓库无 CI，B7 作废（2026-11-16）`；B7 从 `out/not-proven-p0.json` 与 Blocked 表删除。

唯一验收执行面 = 两个**本地**执行面（不得增加第三个）：

| 执行面 | 身份 | 可执行内容 |
|---|---|---|
| `host` | Windows 本机（rustc 1.95.0 / cargo 1.95.0 / Python 3.14） | Python 侧脚本、pytest（`win32` 分片）、`cargo test -p kv-conductor -p motor-conformance --locked`、仓内 harness、wheel 反例。**host 腿必须显式 `PYTHON_BIN` 指向 ≥3.8 解释器**（实操 `python`=3.14；PATH 上的 `python3`=3.7.9 不构成 host 执行面） |
| `linux-gate` | operator 提供的 Linux 门禁机 `root@139.9.119.219:41842`（Ubuntu 22.04.5 / rustc 1.95.0 / Python 3.11.18） | `cargo check/test/clippy --workspace --locked`、`bash workflow/linux-gate.sh --exec scripts/rust_ci.sh`、wheel 与 pytest（`linux` 分片，工具可得时）、**container/image 能力（可选；不可得时相关断言走 `deferred`，不阻塞）** |

- **container/image 能力缺失**：docker/image 不可用不使 p22 blocked；镜像内断言、`cutover_smoke`、`rollback_drill` 整体记 p22 `status=deferred`（A34.3f，五字段 + rerun 命令）；本地可执行子集照常决定 gate rc；`rc 2` 只保留给用法/结构/工具 127。
- **`workflow/linux-gate.sh` 的机制**：临时 index 对工作区 `git add -A` → `git commit-tree` 生成被测快照，
  `git push` 到**门禁机私有裸仓库**作为传输通道，再在远端 `checkout` 后跑 `cargo` 或 `--exec <仓内脚本>`。
  **这不是项目远端**：不产生项目分支/MR、不进入 `git remote`、不构成任何 CI 依据。
- **证据身份三件套**（缺一不可）：`source_head`（派发前 `git rev-parse HEAD`）、`snapshot_sha`
  （`commit-tree` 产物，即实际被测树）、`snapshot_tree`；运行身份 `runner`。
  `snapshot_sha` **不是** phase 提交，不得进入 `commits[]`。
- **被测产品树必须能由 `commits[]` 复现（第 87 轮；第 95 轮改为产品子树判据）**：`PRODUCT_TREE_PHASES = {p18,p20,p21,p22}`
  （PLAN 常量，与 `record_phase_gate.sh:1002` 同字面）；对该集合生效，**p0–p17 与 p19 grandfather 不追溯**
  （p19 的 grandfather 记录由 session 在 p20 记录前写入 `decisions/`）。linux-gate 以 `git add -A` + `commit-tree` 造快照，
  checkout 后 `git status --porcelain` 恒空，故 `P<N>_CLEAN_PRODUCT_TREE=1` 单独不构成证据。gate 记录必须写
  `product_tree_equal:true`：判据 = `git diff --quiet <commits[-1]> <snapshot_sha> -- crates fixtures capabilities parity tests build.sh setup.py`（**p22 判据路径集 = 上述 7 项 + `motor` + `examples`**；`PRODUCT_TREE_PATHS_P22` 按 phase 选择，p18/p20/p21 不变）
  rc0 ∧ 两侧在该路径集上的**产品子树 tree id（40-hex）相等** ∧ `snapshot_tree == git rev-parse <snapshot_sha>^{tree}`。
  **不要求整树相等**（快照排除 `workflow/`，整树必然不同）。任一不成立 ⇒ 该 clean-tree 类 id 无效，须重跑。
- **失败日志不得覆盖**：每次尝试独立落盘 `out/linux-gate-<script>.attempt<N>.log`（同一脚本重复运行 N 递增）。
- **工具/依赖缺失 ≠ FAIL**：rc 126/127、`command -v` 缺失、门禁机缺 pytest/grpcio-tools/protobuf/wheel/libzmq/docker、
  Python 包缺失（`ImportError`/`ModuleNotFoundError`）只能记 `out/not-proven-pN.json` 的 open（`closeable_by=local`，A34.3b），
  **不得判 PASS 或代码 FAIL**；NPU/AI Cube、k8s/集群、容器运行时记 `status=deferred`（A34.3f），不得记 `closed`；
  关单必须满足 A34.3e 的 local 谓词（`missing[]` 清空 + 新 artifact），复用本 phase 功能验收 artifact ⇒ `--check` rc≠0。
- **门禁机依赖由 operator 预置**：`capabilities/runner-deps.txt` 记录工具链可用性与全量套件实际 import 的第三方包
  （至少 `opentelemetry-sdk`/exporter、`kubernetes`、`confluent-kafka`、`tqdm`）。`tests/run_tests.sh` 以
  `MOTOR_TEST_NO_INSTALL=1` 运行，禁止 pip 安装；缺失预检必须覆盖该清单并 rc≠0 打印全部缺失项。
- **被测快照排除集**：`{.omc/, workflow/, .rb-plan-update.md, .rb-phase-update.md}`；变更排除集必须附 `decision.md`
  记录；日志首部必须打印 `source_head` / `snapshot_sha` / `snapshot_tree` / 排除集摘要 / UTC 时间。
- **证据产物协议**：`out/gate-pN.json` / `out/not-proven-pN.json` 引用的 artifact 必须写 `path@sha256:<64hex>`，并进入版本化对象（phase 提交，或 gate / not-proven JSON 记录本身入库）；未版本化（只存在于脏工作区、或被忽略而未入库）的 artifact 不构成验收。
- **产出证据的 harness 必须已入库（R38-2，第 38 轮）**：`git status --porcelain -- scripts/ tools/deploy/` 非空时，由该树产出的任何证据（含 `--record-history` 行与 `out/gate-pN.json`）**不构成版本化证据**。
  轮首硬约束（`--record-history` / `--backfill`）**只允许在 HEAD 上执行**：非空 → 先按 A-21 以 p0 fix-up 提交；提交前 `record_run_terminal.sh` 必须 rc≠0 且不追加 history 行。
  history 行必须带 `harness_sha`（`git rev-parse HEAD:scripts/record_run_terminal.sh`）与 `harness_dirty:false`；`--status DONE` 只在干净 harness 树（`git status --porcelain -- scripts/ tools/deploy/` 为空）上允许成立，否则 rc≠0（A34.10）。

## Goal

把 MindIE-Motor 的运行时主体（`motor/` 302 个 Python 文件 79,335 行 + 启动路径上的 `examples/deployer` 18,797 行）
按进程/协议边界逐组件替换为 Rust。**最终目标态（仅此一个完成定义）**：**发布**运行时镜像
（`capabilities/runtime-images.txt` 逐条枚举的发布镜像；`docker/mindie-motor-vllm/master/` 是 dev 镜像，
**不属于运行时镜像**，按 A35 记 `scope-residual`）内没有可导入的 Motor Python 包/模块、`import motor` 必失败、
所有 Motor 进程均为 `/usr/local/bin/motor-*` 二进制；行为与冻结的 Python 参考实现逐字节/逐字段一致；
每个 phase 都有可执行门禁与可复验回滚。

- **目标达成（done）** = p0–p21 全部 phase 门禁绿 **且** p21 的 provenance / conformance（四零 + 干净检出）/
  fake-engine 性能组全 `PASS` **且** p21 硬件门逐 case ∈ `{PASS, deferred}`（**open hardware == 0**）
  **且** p22 cutover 全绿（= linux-gate 可执行子集 rc 0 ∧ `out/not-proven-p22.json.items[].id == DEFERRED[p22]` 且全部 `status=deferred`）。
  `deferred` 不影响 DONE，但必须逐条列入 `out/run-terminal.json.deferred_not_proven[]`
  （`decision_id`、`decided_at`、`probe_artifact`、`rerun_predicate`、`owner` 五字段齐全），
  且 `reason` 必须含固定句「非生产就绪；deferred/waived 清零前不得上生产」。**DONE 还要求 `out/not-proven-run.json` 不含 open 条目；否则只能 `TERMINATED_BLOCKED`**。run 级终态只有两个：
  `DONE`（目标达成）与 `TERMINATED_BLOCKED`（诚实终止，目标未达成）。

- **进度状态机**：phase `status ∈ {pending, in_progress, blocked, done}`（只允许 `in_progress` 这一种拼写）；
  `done` 要求 `gate_exit==0` 且 not-proven 中不存在 open 的 `closeable_by ∈ {local, hardware, never}`；
  open 的 `closeable_by=phase` 且 `close_by_phase > pN` 是**延迟承诺**、不阻塞 `pN`，`close_by_phase == pN`
  只阻塞该 phase。p21 PASS 要求聚合后 open `local`==0 **且** open `phase`==0 **且** open `hardware`==0
  （`status=deferred` 不计 open；三处同口径：本处、A34.3、§p21 细节）。
  **gate 失效的收口态（第 42 轮；第 45 轮改写为可执行三步）**：`done` 的前提是该 phase 的 `out/gate-pN.json` 满足其现行细节
  （§pN 声明的 acceptance 基础集合齐备、证据形态符合 A9 与 §执行面）。被后续 plan-audit 判为不合规的 gate：
  (i) `gate-invalid:` = 该 phase 的**已提交** `HEAD:out/gate-pN.json` 与现行 §pN 细节的差集；
  (ii) **重记 `out/gate-pN.json` 是该状态下唯一允许的门禁记录动作**（本条不禁止重记；重记后前缀必须清除）；
  (iii) 除该重记外，该 phase 及其依赖方不得新增批次提交；看板 `Next` 必须点名最早的 `gate-invalid:` phase。
  该 phase 记 `in_progress`，`验证结果` 列首行写下列**两种形态之一**（同一行不得同时写两形态）：
  (1) `gate-invalid: acceptance <k>/<n> missing <id,...>; closing <artifact|host>`（缺 id 形态）；
  (2) `gate-invalid: evidence <token>[,<token>...]; closing <artifact|host>`（id 齐备、但证据/记录无效的形态；
  `<token>` 取自闭集 `rollback`/`feature-gating`/`fixtures-manifest`/`target-lists`/`commit-set`/`rust-ci`/`harness`/
  `evidence-tree`/`gate-wrapper`/`product-tree`（后者只对 `PRODUCT_TREE_PHASES` 生效；`product-tree` 必须进 `EVIDENCE_TOKENS` 闭集，且 `_tokens_for_phase()` 必须实现该分支，`--selftest` 反例“gate 缺 `product_tree_equal` ⇒ `product-tree`”；p20 已提交 gate 两字段齐备，不重记）。第 55 轮新增后两项：`evidence-tree` = `HEAD:out/gate-pN.json` 缺失，或该文件在工作树
  被改写/移走（`git status --porcelain -- out/gate-pN.json` 非空）而 phase 为 `done`/已记录 `in_progress`；
  `gate-wrapper` = 该 phase ∈ `WRAPPER_PHASES`（= `AUDITED_PHASES` = `{p9..p21}`，入口映射见 §p21 细节：p9–p20 = `scripts/pN_gate.sh`，p21 = `tools/deploy/p21_gate.sh`）且 `out/gate-pN.json` 已记录，但 `git cat-file -e HEAD:<入口>`
  失败（门禁入口只存在于 `out/` 或一次性日志）。
  **两形态的优先级与 `closing` 取值（第 57 轮）**：缺 id 与失效集合**同时非空**时，必须先写形态 (1)（缺 id 时不列
  token）；重记补齐 `BASE[pN]` 后若失效集合仍非空，再按形态 (2) 列 token（排序、去重）；两者都清空才允许回 `done`。
  `closing` 的取值由该 phase 已提交 `pN-not-proven-check`/`pN-resolution-audit` 两项 `acceptance[].evidence` 的前缀
  **唯一确定**（两项均为 `artifact:` ⇒ `artifact`；含 `host:` ⇒ `host`）；写 id、裸路径或与两项前缀不符 ⇒ FAIL。
  **p0 的例外（第 58 轮）**：p0 的 `acceptance[]` 是 G1–G12，**没有** `p0-not-proven-check`/`p0-resolution-audit`，
  故上述“前缀唯一确定”规则对它不可判定；p0 的 `closing` **固定为 `artifact`**（p0 的关闸证据是 linux-gate
  `out/r56-p0-rust-ci.attempt4.log` 与 `out/r56-p0-pytest.attempt2.log`）。`check_progress_schema.sh` 必须在形态 (1)
  与形态 (2) 上**都**对 p0 断言 `closing == artifact`（当前对 `gate-invalid: evidence …` 提前返回，`:260-265`，
  导致 p0 的关闸 token 完全不被校验）；反例“p0 写 `closing host` ⇒ FAIL”进 `--selftest`。
  由 `check_progress_schema.sh` 机检：
  - 形态 (1)：`<k>/<n>` 必须与 `HEAD:out/gate-pN.json` × §pN 基础集合一致；`closing` token 必须与
    `^p\d+-(not-proven-check|resolution-audit)$` 的 evidence 形态一致；
  - 形态 (2)：`<token>` 必须**逐项等于**由 `HEAD:out/gate-pN.json`、其登记的 tracked artifact 与
    `acceptance_selftest.sh --dump-base`（含每 phase 基础集合与 phase base）**独立重算**出的失效集合（排序、去重）：
    `rollback` = 回滚 artifact 违反 A9 回滚纯度；`feature-gating` = 已存在 gate 但该 id 的 artifact 缺 `[OK]`；
    `fixtures-manifest` = 缺 §pN 规定的 `P<N>_MANIFEST_MODE` 取值（p12–p14 = `refresh`；p16/p19 见各自 §pN 细节，p19 允许 `first|refresh`；p17 见 §p17 细节，允许 `first|refresh`（**按夹具路径判定**：first = 本分片首建；refresh = 真实再生成且在 `decisions/` 记分片 sha 变化）；p15 无 fixtures-manifest id，见 §p15 细节）；`target-lists` = `P<N>_LIST` target 集合 ≠ 该 phase §pN 细节
    固定的具名 target 集合（p12 = 12 项；p15 = 5 项；p17 = 5 项（`api_surface`/`readiness`/`middleware`/`precision_sampling`/`register_cli`）；p13/p14/p19 见各自 §细节；p19 = `{manifest_golden, port_conflict, config_tool_golden, engine_golden, nodeport_allocator}`）；
    `commit-set` = §Phases 提交集合双向机检不成立；`rust-ci` = `pN-rust-ci` 缺失，或其 artifact 缺
    `[OK] rust_ci.sh completed`，或缺**行首** `AUDIT_SUMMARY phases=<n> errors=0 skipped=<m>`（独立等式见
    §Acceptance·质量门 第 1 条；`<n>` 必须等于该 phase 的 `AUDIT_PHASES_COUNT` 允许值：p9–p14 ∈ {6,13}，p15–p20 ∈ {12,13}，p21 = 13（历史 gate 不重记），**不得**用 `--dump-base`
    的现算结果），或含**行首** `AUDIT_SKIP=<本 phase>` 且其 reason 与 `HEAD:out/gate-pN.json.audit_skip_form`
    不符（`first` = `never-recorded`；`rerecord` = `gate-invalid-pending-rerecord`；`final` = 无本 phase 自跳过；
    见 §Acceptance·质量门 第 3 条，第 63 轮），或本 phase 自跳过 >1 条；
    `harness` = §p0 第 52 轮 fix-up (v) 的 p0 harness 判定成立；`evidence-tree` = 已提交 gate 被删除/改写（A9(c)），
    `gate-wrapper` = `git cat-file -e HEAD:<入口>` 失败**或**其 `--selftest` 未被
    `scripts/acceptance_selftest.sh` 调用（入口同上：p9–p20 = `scripts/pN_gate.sh`，p21 = `tools/deploy/p21_gate.sh`），且该 phase 已有 gate 记录（`phase ∈ WRAPPER_PHASES`）。
    该重算对 `AUDITED_PHASES`（`{p9..p21}`）中**已记录 gate** 的 phase 与 p0 的 `harness` 生效；
逐 id token（`target-lists`/`fixtures-manifest`/`feature-gating`/`rollback`）只对 `TOKEN_PHASES`
（PLAN 常量，当前 `{p12,p13,p14,p15,p17,p18,p19,p20}`；`p20` 与 §p20 常量同提交落地）生效；**例外**：`ROLLBACK_RECOMPUTE_PHASES = {p21,p22}` 是 `rollback` token 的**追加**重算集（p21/p22 必须有非空 `rollback_reverted[]`）；p12–p20 的 `rollback` 由 `_segment_errors()` 的 `rollback_segments`/`rollback_log` 谓词承担，p9–p11 grandfather；其余 token（`evidence-tree`/`gate-wrapper`/`rust-ci`/`commit-set`）对全部 `AUDITED_PHASES` 生效；
`BASE[pN]` 仅在
    §pN 明列逐 id 基础集合时参与形态 (1) 的计数；p1–p8 的既有 gate 按 A9(c) grandfather；p9–p11 的 `pN-rust-ci` 只断言 `[OK] rust_ci.sh completed`
与自跳过 ≤1 条，**不要求** `AUDIT_SUMMARY` 等式行（grandfather，不追溯重记；`AUDIT_SUMMARY_PHASES = {p12..p21}`）；

  - **义务机检与状态转移（第 52 轮；第 55 轮消歧）**：`in_progress`/`done` 行且 `HEAD:out/gate-pN.json` 存在时，若其
    `acceptance[].id ⊉ BASE[pN]` 或上述失效集合非空，则该 phase 行**必须改为 `in_progress`**（`done` → `in_progress`
    是唯一合法转移，见上一段），并在 `验证结果` 首行带 `gate-invalid:` 前缀；看板级 `Next` 必须点名最早的带前缀 phase；
    缺前缀、状态仍为 `done`、或前缀 token/计数与重算结果不一致 ⇒ FAIL（本轮 p12 的 29/30 与“30/30 但回滚证据无效”
    都是该类反例）。**清除前缀的唯一条件（两项同时完成）**：(i) `out/gate-pN.json` 已按现行 §pN 细节重记且
    `gate_exit=0`；(ii) 该 phase 的回滚演练已按 A9 在**重记后的树**上重跑并绑该树。清除后状态回 `done`。
  - **`Next` 优先级（第 55 轮；第 57 轮改为单值判定）**：令 `TARGET` = 按 `blocked`（其解锁动作）> 带
    `gate-invalid:` 前缀的 phase（其重记动作）> `in_progress` > `pending` 的顺序、同一优先级内按 phase 编号升序
    取得的**第一个** phase。看板级 `Next` 的**首个被点名的 phase** 必须等于 `TARGET`（其后可以写后续步骤作为描述）；
    `blocked` 存在时**不要求** `Next` 再点名 `gate-invalid:` phase，也不得因此判红。首个点名 != `TARGET` ⇒ FAIL。
    反例（进 `--selftest`）：同时存在 `blocked` 与 `gate-invalid:`、`Next` 只指 `blocked` phase ⇒ 必须**接受**；
    `Next` 首个指 p15 而 p12 带前缀 ⇒ FAIL；`Next` 不点名任何 phase（只写“无”或末尾追加“最后 p15 批 1”）⇒ FAIL。
  - `done` 行不得带该前缀（与上一段不矛盾：带前缀的行在同一时刻必然不是 `done`）；反例进 `--selftest`：
    “写 artifact 实为 host → FAIL”“in_progress + 已提交 gate 缺 base id 但无前缀 → FAIL”
    “`done` 行带前缀（未先改 `in_progress`）→ FAIL”“前缀 token 与重算集合不一致 → FAIL”
    “存在带前缀的行但 `Next` 指向 `in_progress`/`pending` → FAIL”。
  - **行内 `Next`（第 58 轮）**：`in_progress` 行（尤其带 `gate-invalid:` 前缀）的**行内** `Next` 列不得为
    “无/已清偿/完成/done”，必须点名本 phase 的清偿动作（重记 `out/gate-pN.json` / 按 §pN 重跑回滚 / 清前缀），
    且其首个点名的 phase 必须等于看板级 `Next` 的 `TARGET`。`in_progress` 行的行内 `Next` 写“无/已清偿/完成/
    done” ⇒ FAIL。反例（进 `check_progress_schema.sh --selftest`）：`in_progress` + 前缀 + 行内
    `Next=无（已清偿）` ⇒ FAIL；行内 `Next` 点名另一 phase ⇒ FAIL；`done` 行的行内 `Next` 写“无”⇒ 必须接受。
  `gate-invalid:` 前缀的 `in_progress` **不占**「同一时刻最多一个 `in_progress`」的交付槽（无该前缀仍 ≤1）。
  **生效边界（第 45 轮；p12 批 1 `f40fe9eb`/`e8c761d6` 已 grandfather，见 `decisions/p12-batch1-grandfather.md`）**：其 gate 记录在最早
  `gate-invalid:` 前缀清除前不得记录、批 2 不得开工/提交。**依赖方语义（第 45 轮；第 55 轮定界）**：`Depends` 中存在 `gate-invalid:`
  时，已 `done` 的依赖方（如 p9 gate-invalid 期间的 p10）**grandfather 保持 `done`**，只禁止其新增提交；未 `done` 的
  依赖方不得记录 gate 或提交新批次。**第 55 轮明确**：`依赖方` = `Depends` 列**直接列出**的 phase，**不做传递闭包**
  （p0 的直接依赖方只有 p1；p14 的直接依赖方为 p15）。传递读法会让任一 phase 的 `gate-invalid:` 冻结全部后续交付，
  与“同一时刻最多一个 `in_progress`”的串行设计冲突，故不采用；需要更强的冻结时，只能在看板 `Next` 上体现，
  不得把 `依赖方` 解释成闭包。**本条不改变 A34.10 的 DONE 谓词**（DONE 不引用依赖方 gate 有效性）。
  任何 `blocked` phase 的每个阻塞项必须是机读条目 `{id, closeable_by, status:open}`；缺字段/非法枚举是
  **schema 违规**（rc≠0），不是“未分类”。**`blocked` 只阻塞其依赖图上的后继**：Depends 已全部 `done` 的
  phase 可在某 phase `blocked` 期间按依赖顺序继续推进（同一时刻仍只有一个 `in_progress`）。若要改成全序阻塞，
  必须把 `Next` 写成 `HUMAN_REQUIRED` 并停止交付任何后续 phase；两种语义不得混用。
  `Next` 永远指向**最早 `blocked` phase 的解锁动作**（`HUMAN_REQUIRED: <证据>`），且其 not-proven 枚举必须与
  `out/not-proven-pN.json` 的**全部 open 集合**一致（不随 `T` 收窄）。
- **blocked 解锁优先（R38-10，第 38 轮）**：若最早 `blocked` phase 的每个阻塞项前置均已满足
  （`close_by_phase` 指向的 phase 已 `done`，或 `missing[]` 已解除），**下一轮的第一个交付动作必须是该 phase 的收口**
  （重跑通用收尾 (a)(c) → `record_phase_gate.sh` → 转 `done`）；在其转 `done` 或重新 `blocked` 之前，看板级 `Next`
  必须指向它，**不得新开或推进其它 phase**。`check_progress_schema.sh` 断言：存在 `blocked` 行时，看板级 `Next`
  必须指名最早 `blocked` phase；无 `blocked` 行时才允许指向 `in_progress`/`pending`；反例（p11 可解锁 + Next 指 p9 → FAIL）。

- **终止类集合 `T`（唯一一次定义）** = (a) `out/not-proven-p{0..22}.json` 中 `status=open` 且
  `closeable_by ∈ {local, hardware, never}` 的条目；(b) `out/not-proven-run.json` 中 `status=open` 且带**可获取**
  外部证据指针的 run 级缺口；(c) 用户经 `--terminate-by-decision <id>` 明确裁决。`closeable_by=phase` 恒不进 `T`；
  `waived` 不属于 open；`status=deferred` 不属于 open、不进 `T`、不阻塞任何 phase `done` / p21 PASS / p22 / DONE。
  **终止条件** = `T` 非空 ∧ 其稳定 hash 在最近 2 个不同 iteration 相同 ∧ 本轮无新门禁证据；
  **`T` 为空 ⇒ 不构成任何终止条件**（`--status TERMINATED_BLOCKED` rc≠0 且不写文件，`rounds_same=0`）。
  hash 只取 `(id, status, closeable_by, close_by_phase, hardware_case_id, evidence_pointer)`，排除散文。
- **计数口径**：`rounds_same` = 按 `iteration` 去重后、从当前轮向前连续满足
  `event=="round" ∧ predicate_version==当前 ∧ open_hash==当前 ∧ eligible_count>=1` 的不同 iteration 数
  （含当前轮、不得 `+1`）；同一 `(run_id, iteration, event="round")` 最多一行；`migration`/`terminal_invalidated`
  行不计数；`previous_open_hash` 取上一条不同 `event=="round"` 行。
- **history v2（append-only，旧行不重写）**：`{schema, run_id, iteration, event, predicate_version, open_hash,
  eligible_count, terminal_ids[], previous_open_hash, rounds_same, generated_at, harness_sha, harness_dirty,
  migration:{...}}`；
  编码/枚举改名不得重置计数；谓词迁移必须追加 `event="migration"` 行并带可解析 `migration.decision` 与
  `migration.plan_commit`；`harness_sha` = `git rev-parse HEAD:scripts/record_run_terminal.sh`（40-hex）、
  `harness_dirty` 恒为 `false`（追加字段不改变 `predicate_version`、不重置 `rounds_same`；R38-2）。
  **轮首硬约束**：每轮第一个动作（消费 marker / 写任何交付之前）必须执行
  `bash scripts/record_run_terminal.sh --record-history`（或 `--backfill`），**且只允许在 HEAD 上执行**
  （`git status --porcelain -- scripts/ tools/deploy/` 必须为空；非空 → 先提交 p0 fix-up，否则 rc≠0 且不追加行）。
- **`out/run-terminal.json` 存在性不变量**：存在 **⇔** 终止条件成立 ∨ `DONE` 条件成立
  （`status=DONE`：A34.10 的 DONE 谓词全部成立）。不成立时该文件**必须不存在**；stale 文件由
  `--clear-terminal --reason <text>` 留痕删除（先追加 `event="terminal_invalidated"`），`--record-history` 遇 stale
  文件 rc=4 且不追加 history；禁止裸 `rm`。driver 消费需 operator 授权，其 `failed` / `test_rc` / exit code
  **都不是终止输入**。
- **范围边界（不改变最终目标）**：“整体迁移” = 运行时 + 启动路径；`examples/features/**` 等非运行时样例的仓库级 Python 清零是 post-cutover 独立 change（A-01），不并入 p22。
- **既有 `kv-conductor` 的裁决**：package 名与源码路径不变（A1）；bin target 改名为 `motor-kv-conductor` 并安装到 `/usr/local/bin/motor-kv-conductor`（A11），**不改写 Goal 句**；vLLM 解码严格性由 p7 参考夹具证明（`p0-b6` 已关闭）。

## Acceptance

### 行为对拍

- `motor-conformance` 在冻结语料上 `divergences_required==0`、`unmapped_required==[]`（**数组，判空；禁写 `==0`**）、`fixtures_drift==0`、`fixtures_missing==0`、`min_corpus_ok==true`；期望值只来自 tag `python-reference`（`fixtures/MANIFEST.json.git_commit` 必须等于 `git rev-parse python-reference^{commit}`；`git cat-file -t python-reference` 必须是 `tag`）。`record.py --check` 在**干净检出**（`git archive HEAD` 导出目录）上必须退 0。
- **夹具“未变”的证据**：运行期/索引漂移用 `test -z "$(git status --porcelain -- fixtures/)"` **且** `git diff --exit-code HEAD -- fixtures/`；本 phase 承诺新增分片时白名单只允许 `fixtures/manifests/p<N>.json` 与总表对应行。
  **append-only**：`python -I scripts/check_manifest_append_only.py --at <commit> --path fixtures/manifests/p<N>.json` 必须 rc 0（既有条目逐字段相同、顺序不变、新增全为追加、`min_corpus` 不下降、`allowlist` 不放松；其它 phase 分片任何改动 → FAIL）。`git diff --exit-code -- fixtures/`（不带 `HEAD`）不得单独作为通过证据。
- **语料不可变协议**：`fixtures/MANIFEST.json` 只以 **append-only 分片**（`fixtures/manifests/pN.json`）扩展，总表登记每片 sha256；p21 只用 `check_manifest_append_only.py --history --path fixtures/manifests/` 断言“已提交分片未被改写”，不得再把 `git log --diff-filter=M` 的非空与否当唯一判据。首个合法实例：p1 分片 3 contract → 3 contract + 1 http 的纯追加。
- **`parity/baseline/**` 同样不可变**：只由拥有它的 phase 更新；每 phase 收尾 `git diff --exit-code HEAD -- parity/baseline` 为空；重新生成必须在 `decision.md` 留记录；p21 不得用“重新生成的基线”证明未漂移。
- **resolution 到期证据（第 21 轮）**：对每条 `resolve_by_phase <= pN` 的 `[[python_import_resolution]]`，`bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase pN` 必须退 0（目标 crate 已交付、`deps-allowlist.toml [packages].<to>.phase <= pN`）。该门禁**不以“Python import 边消失”为通过条件**；且**先于/独立于 `--current-phase`** 必须满足 A2 的可行性不变量 `phase(resolve_by_phase) >= phase([packages].<to>.phase)`，违反即 rc≠0（schema 违规，与“到期未 audit”分开报错）。

### 接口/协议兼容

- ZMQ 双向（Python↔Rust）+ 逐字节、3 个 topic（含 `agent_status`）、>1024B 分帧；每 `request_type` ≥2 帧。
- HTTP 路由集合与 FastAPI 反射全集精确相等；错误体按分支（`{"detail"}` vs `{"error"}`）全表匹配。
- SHM 布局 / ABI 3 / schema 5 两侧一致且混版本大声失败；ETCD checksum 双向 ≥200 条互读
  （两个方向各自的命令与 artifact 见 §p4 细节）；probe/prestop 退出码矩阵逐行相等。

### 性能阈值
- fake engine 下 py-vs-py 噪声比 ≤1.02、`loadgen_saturated==false`、`achieved_rps>=floor`（默认 floor=49 @ rps 50）、端到端 p99 ≤ Python×1.05 或绝对增量 ≤50ms、进程内 op p99 增量 ≤5ms、输出吞吐 ≥ Python×0.95。
- **噪声比口径（唯一）**：两次独立 Python run 的 `taken.e2e_p99_ms`（`--take median`、`repeat>=3`）的 max/min；run 内 repeat 的 max/min 只作诊断字段 `noise.repeat_p99_ratio`，不参与判定。
- **真机吞吐不在本门禁**（第 21 轮 R21-9e；第 28 轮改 deferred）：登记为 p21 的 `status=deferred` 条目（`closeable_by=hardware`、`hardware_case_id=real-device-throughput`、五字段齐全，由 `write_not_proven.sh --from-register out/blocked-hardware.json` 生成），**不阻塞 p21 PASS / p22 / DONE**；不得由 fake-engine 性能门代偿。
- **唯一数据源与生产者** `out/perf-summary.json`（schema 增 `noise.repeat_p99_ratio`、`checks{target_rps_50,noise_ok,loadgen_ok,floor_ok,p99_ok,internal_ok,tok_ok}`、`provenance{runner,source_head,snapshot_sha,snapshot_tree,argv,inputs[{path,sha256}]}`），由 `tools/bench/summarize.sh --check` 生成/复核并打印 `P21_PERF=ok|failed|invalid`、`P21_RPS`；`status=PASS` 定义为 `all(checks)`，`INVALID` 只留给噪声超限；禁止直接读两份原始文件做断言。
- **gate 义务**：`status=PASS` 之外还必须断言 `loadgen_saturated==false`、两侧 `achieved_rps>=floor`、p99 双阈值、内部 op 增量、tok 比；p21 gate 必须在自己的 linux-gate 快照上重跑 bench（不得复用 `out/r102-*`），`--check` 重算 `provenance.inputs` 的 sha256。
- **`INVALID` 映射**：噪声比 >1.02 → `status=INVALID`，`summarize.sh --check` rc1，p21 门禁 `exit 1`，本轮性能结论作废，必须重校准后重跑；`INVALID` 不得计入 `BLOCKED`、不得写进 `not-proven` 抵账。

### 质量门

- `scripts/rust_ci.sh`（fmt / clippy `-D warnings` / test / license header / 依赖 DAG / wheel / sync / lock / progress schema / acceptance audit）退 0。
  **执行面（第 52 轮；第 55 轮可执行化；第 57 轮独立等式）**：`rust_ci.sh` 必须实际调用
  `bash scripts/check_progress_schema.sh` **与** `bash scripts/acceptance_selftest.sh --audit`，并按下列**独立等式**
  判定 `AUDIT_SUMMARY`（期望值 = 本节与四脚本同提交写死的字面量，不得由 `--dump-base`/`--audit` 现算；`<n>` 允许而且必须等于本次 `AUDITED_PHASES` 大小，由独立断言校验）：
  1. **`BASE` 与审计集合常量**：`BASE` 的历史枚举必须恰为 `{p9,p10,p11,p12,p13,p14}`（6 个 phase，不追溯重记）；
     另有两个 PLAN 常量：`AUDITED_PHASES = {p9..p21}`（13 个，`--audit` 的审计面）与
     `WRAPPER_PHASES = AUDITED_PHASES`（`gate-wrapper` 的判定面）、`COMMIT_SET_PHASES = {p12..p21}`（第 100 轮加 p21）。
     这些枚举**不是** `acceptance_selftest.sh --dump-base` 的现算结果；增删任一集合必须在**同一提交**修改本节、
     `scripts/check_progress_schema.sh`（`BASE_PHASES`/`TOKEN_PHASES`/新增三常量与早退）、
     `scripts/acceptance_selftest.sh` 的 `EXPECTED_BASE_PHASES`/`EXPECTED_AUDITED_PHASES` 与
     `scripts/rust_ci.sh` 的期望常量，否则 `acceptance_selftest.sh --selftest` 与
     `check_plan_roadmap_sync.sh` 判 FAIL（双向相等断言）。
     **`BASE[p19]` = §p19 细节 的 17 项；`BASE[p15]` = §p15 细节 的 14 项**（p15 已 `done`，其“同一提交”要求只作历史说明）。
`BASE` 的非历史项是 `BASE_EXTRA_PHASES = {p15,p17,p18,p19,p20,p21,p22}`、`BASE_REQUIRED_EXTRAS = {p15,p17,p18,p19,p20,p21}`（`EXPECTED_BASE_PHASES` 仍为 6 项；p22 为预注册——`BASE[p22]` 9 项与 `BASE_ID_COUNTS["p22"]=9` 先落地，`PHASE_BASE["p22"]` 与 9 个 `p22-*` marker 在 p22 首批落地；`p22-rollback` 是 `_p22_exempt_errors()` 强制的**附加** acceptance 项，**不扩 `BASE[p22]` 计数**）；`BASE[p15]` 的 `--selftest` 三反例见 `acceptance_selftest.sh`。**`BASE[p17]` 的落地义务（第 78 轮；第 85 轮按 R81-12 口径改写）**：p17 记录时，`scripts/acceptance_selftest.sh` 的 `BASE["p17"]`（§p17 细节 的 23 项）、`PHASE_BASE["p17"]` 与 `BASE_ID_COUNTS["p17"] = 23` 只要求（i）记录时 **HEAD 中存在**、（ii）**出现在 `out/gate-p17.json` 的 provenance 先行提交中**；**不要求**与 gate JSON 同一提交（常量已在 gate 之前入库不构成失效）。`"p17"` 必须在 `BASE_EXTRA_PHASES`/`BASE_REQUIRED_EXTRAS` 内。`--selftest` 加“缺 `BASE[p17]`”“缺 `PHASE_BASE[p17]`”“`BASE[p17]` 少一项/空数组”三反例；`PHASE_MARKERS[p17]` 的每个 id 必须至少一条行首 regex，**空数组 id 视为缺失**（`detail_prereq_errors()` 与 `acceptance_marker_errors()` 同口径，且 `record_phase_gate.sh --selftest` 中 `{"p17-x": []}` 的接受性正例必须改为拒绝性反例）。
**p16 的处置（grandfather，不补 `BASE[p16]`）**：p16 的 12 个已提交 id 仅人工复核，`decision: decisions/p16-base-grandfather.md` 登记残余风险；`--audit` 不对 p16 做形态 (1) 计数，其余 token 照常重算。
  2. **等式**：`AUDIT_SUMMARY` 行必须**行首**匹配 `^AUDIT_SUMMARY phases=<n> errors=0 skipped=<m>$`
     （`errors` 必须为 0；`<n>` = 第 1 项的 `AUDIT_PHASES_COUNT` 允许值：p9–p14 ∈ {6,13}、p15–p20 ∈ {12,13}、p21 = 13；`<m>` ∈ 0..`<n>`）。`phases=5`/`phases=7`、缺该行、或该行不在行首 ⇒ 该 phase 的
     `pN-rust-ci` acceptance **无效**。
  3. **自跳过的形态绑定与前缀清除闭环（第 58 轮；第 63 轮改为形态标记）**：`out/gate-pN.json` 必须带
     `audit_skip_form ∈ {first, rerecord, final}`，由 `record_phase_gate.sh` 在**记录开始时**按两个信号共同写入
     （gate JSON 不存在 ⇒ `first`；存在且看板行带 `gate-invalid:` ⇒ `rerecord`；存在且看板行无前缀 ⇒ `final`），
     **不得**只按单一信号推断。artifact 内的自跳过必须与标记一致：`first` ⇒ **恰一条**
     `AUDIT_SKIP=<本 phase> reason=never-recorded`；`rerecord` ⇒ **恰一条**
     `AUDIT_SKIP=<本 phase> reason=gate-invalid-pending-rerecord`；`final` ⇒ **零条**本 phase 自跳过。
     自跳过 >1 条、reason 与标记不符、缺标记且存在本 phase 自跳过、或出现任何其它 reason ⇒ 该 `pN-rust-ci` 无效。
     历史 gate（本修订前记录、无该字段）只做「自跳过 ≤1 条」与第 2 条等式（grandfather）。其它 phase 的
     `AUDIT_SKIP` 不使本 id 无效——SKIP 只表示“该 phase 本轮不重复审计”，其 token 仍由
     `check_progress_schema.sh` 重算（A9(c) 第 57 轮口径）。**闭环（旧规则在此自锁，必读）**：`rerecord` 是
     **历史合法态**、本身**不产出 `rust-ci`**——重记成功后失效集合为空即可清除前缀并回 `done`（`done` +
     `audit_skip_form=rerecord` **不得**判红；这是唯一出口）；`final` 是**终态要求**：(i) 前缀清除后必须用
     **已提交、无前缀**的看板再跑一次 `bash scripts/rust_ci.sh`（`--audit` 覆盖本 phase，artifact 无本 phase
     自跳过），并把 `audit_skip_form=final` 重记进 `out/gate-pN.json`（只触 `out/**` 与 `PROGRESS.md`）；
     (ii) 任一更早的 `BASE` phase 仍为 `rerecord` 时，其后继 `BASE` phase 的 `pN-rust-ci` 记录**无效**
     （p13 要求 p12 已 `final`；p14 要求 p13 已 `final`）；(iii) p14 转 `final` 是 p15 gate 记录的前置条件。
     **补偿控制**（不变）：重记提交内 `check_progress_schema.sh` 在本 phase **新 gate** 上的失效集合必须为空，
     否则前缀不得清除（§Goal 清除前缀的两项条件）。反例（进两脚本 `--selftest`）：`done` + `rerecord` + 恰一条
     合法自跳过 ⇒ **必须接受**；`final` + 任一本 phase 自跳过 ⇒ `rust-ci`；`first` +
     `gate-invalid-pending-rerecord` ⇒ `rust-ci`；两条本 phase 自跳过 ⇒ `rust-ci`；p12 仍 `rerecord` 时 p13 的
     记录成功 ⇒ **必须拒绝**。
  4. **artifact 必须同时含** `[OK] rust_ci.sh completed` **与**第 2 条的等式行；缺任一 ⇒ 该 id 无效。
  5. **三处执行面同一谓词**：记录时 `record_phase_gate.sh` 的 `ACCEPTANCE_MARKERS["rust-ci"]`、看板重算时
     `check_progress_schema.sh` 的 `_tokens_for_phase()`、门禁入口 `rust_ci.sh` 的断言；任一处放宽 ⇒ FAIL
     （只在 PLAN 里写“由某脚本机检”而该脚本未在执行面被调用 ⇒ 该 phase 的 `pN-rust-ci` 无效，不得以“已写进 PLAN”代偿）。
  6. **反例（进 `acceptance_selftest.sh --selftest` 与 `record_phase_gate.sh --selftest`，全部合成 fixture，
     禁止读 live `out/gate-*`）**：(i) 从 `rust_ci.sh` 删掉 `check_progress_schema.sh` 调用 ⇒ FAIL；
     (ii) 删掉 `--audit` 调用 ⇒ FAIL；(iii) 审计输出 `errors=1` 而 `rust_ci.sh` 仍 rc0 ⇒ FAIL；
     (iv) 日志只有 `[OK] rust_ci.sh completed` ⇒ `pN-rust-ci` 无效；(v) artifact 为
     `AUDIT_SUMMARY phases=5 errors=0 skipped=1` 且绑定 `pN-rust-ci` ⇒ FAIL；(vi) 重记形态 artifact 含
     `AUDIT_SKIP=<本 phase> reason=never-recorded`、或缺 reason 的自跳过、或任何非
     `gate-invalid-pending-rerecord` 的 reason ⇒ FAIL；首记形态含 `reason=gate-invalid-pending-rerecord` ⇒ FAIL；
     而重记形态含**恰一条** `AUDIT_SKIP=<本 phase> reason=gate-invalid-pending-rerecord` ⇒ **必须接受**
     （第 58 轮；这是重记期间的合法态，见 A9(c)）；
     (vii) 从 `EXPECTED_BASE_PHASES` 临时删掉 p14（或常量 5 而 PLAN 仍写 6）
     ⇒ `rust_ci.sh` 必须 FAIL；(viii) `BASE` 整段丢一个 phase（`--audit` 输出 `phases=5`）⇒ FAIL。
  - **看板自洽（第 67 轮；`check_progress_schema.sh` 新增两条机检）**：(i) 某 phase 的看板状态为 `done` 时，其 `### pN ` Stage 表内不得出现 `| in_progress |`（反例：p16 `done` + Stage 7 `in_progress` ⇒ FAIL）；
    (ii) 当前不存在带 `gate-invalid:` 前缀的行时，任何 `done`/`pending` 行的行内 `Next` 或结果列不得写“待…`gate-invalid`…清偿”（反例：p15 行 `Next` 写“待 p0/p12/p13 的 gate-invalid 清偿后开工”且无前缀行 ⇒ FAIL）。
    两条各带反例进 `--selftest`；当前三条漂移行由 session 在同一修复提交内改净。
  **共享门只断言集合一致**：workspace member 集合必须与 `capabilities/deps-allowlist.toml` 登记完全相等；
  p0 的“恰为三包”是 p0 专属断言（G1），不得留在共享脚本里。
- **feature 覆盖（第 35 轮，双向）**：对 `[[feature_gate]]` 中 `owner_phase` 已 `done` 的 feature，`rust_ci.sh` 必须追加
  `cargo test -p <crate> --features <f> --locked` 与 `cargo clippy -p <crate> --features <f> --all-targets --locked -- -D warnings`；
  `gates_code=false` 的豁免必须在 `deps-allowlist.toml` 逐条登记理由 + `review_by_phase`，否则 FAIL。
  **第 55 轮口径（写死，不再依赖实现默认）**：`gates_code=false` 且 `reason` 声明为负向测试开关的 feature，
  `rust_ci.sh` **只跑** `cargo clippy -p <crate> --features <f> --all-targets --locked -- -D warnings`，
  **不得**跑正向 `cargo test --features <f>`（该 feature 的设计就是让同名测试非零退出，跑正向必然假红）；
  其非零断言只在**该 phase gate** 内执行（p14 = `p14-obfuscation-negative`，见 §p14 细节）；`check_feature_gating.sh` 同口径。
  反例：对 `gates_code=false` 的 feature 强行跑正向 test ⇒ 该步 FAIL（不得把“测试失败”记成绿）。
  **声明必须真正 gate 代码**：新增 `scripts/check_feature_gating.sh`（owner p0 批 2 fix-up）对每个 `gates_code=true` 的
  feature 断言 (i) crate 根有 `#[cfg(feature = "<f>")]` 门控至少一个 `mod`/`pub mod`；(ii)
  `cargo check -p <crate> --no-default-features --locked` 与 `--features <f>` 两档都 rc0。已知违例必须在同一提交修复：
  `crates/motor-rt/src/lib.rs` 的 `pub mod etcd;` 改为 `#[cfg(feature = "etcd")]` 门控。
  `check_deps_dag.sh --stage features` 只查声明，**不**构成本项证据；`workflow/round-gate.sh` 同口径（operator 资产，由 operator 同步）。
  反例（`gates_code=true` 但根模块无 `cfg`、`--no-default-features` 失败）进 `--selftest` 与 `acceptance_selftest.sh`。
- **被 feature 门控模块的集成测试必须同等门控（第 98 轮）**：若 `tests/*.rs` 引用 `#[cfg(feature = "f")]` 的模块，该文件必须带
  `#![cfg(feature = "f")]`，或由 `Cargo.toml` 的 `[[test]] required-features = ["f"]` 声明（二者择一，禁止两套并存）。
  唯一机检：`cargo test --workspace --locked`（默认 features）与 `cargo clippy --workspace --all-targets --locked` 均 rc0
  （`scripts/rust_ci.sh`），任一红 ⇒ 任何 `pN-rust-ci` 不得记录；反例 = `crates/motor-deployer/tests/{log_collect,patch_apply}.rs`
  未门控时的 E0433。批级门禁不得以 `--features <f>` 腿的绿替代默认 features 的 workspace 测试。
- **依赖 DAG 七档**（A2）：`structure / python-imports / resolution-audit / cargo-exact / features / reexports / plan-edges`。
  `python-imports` 是 **p0 快照不变量**；到期由 `resolution-audit --current-phase pN` 判定；
  `cargo-exact` 只对已存在 crate 双向精确比对。
- **wheel 门禁**：`bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json [--wheel-dir dist]`；
  `required_members` 只做精确成员路径匹配（`motor/kv_conductor/bin/motor-kv-conductor`），禁止 `'/'` 后缀兜底；
  传了 `--expect` 但 `required_members` 为空 → 必须 rc=1。p22 用 `capabilities/wheel-expect-p22.json`：
  `required_members` = `.data/scripts/motor-*` 全部 ELF 路径（**权威精确集合 = `wheel-expect-p22.json` 的 10 条带版本字面**，成员集合相等），`forbidden_member_prefixes:["motor/"]`，
  `forbidden_suffixes:[".py"]`；**p22 不再继承 p0 的 `motor/kv_conductor/bin/...` 成员路径**（继承会在
  site-packages 造出 `motor/` 目录，PEP 420 仍可 import）。该“不继承”语义必须在**同一提交**改写 `roadmap.md`
  的 A11 行与 `capabilities/wheel-expect.json` 的 notes（现仍写“继承 `required_members`”，是冲突源）；前缀拒绝由 p22 的
  `check_wheel_layout_p22.py` 承担（`wheel_gate.sh` 只做精确成员/后缀），反例“wheel 含 `motor/x.pth` ⇒ FAIL”进其 `--selftest`。
p0–p21 共用同一份 `capabilities/wheel-expect.json`，各 phase 按其 §pN 在**同一提交**追加精确成员
（p6/p7/p8/p19 先例；“不变”只指文件名与既有成员不被改写，**不是**禁止追加）；p22 改用
`capabilities/wheel-expect-p22.json`。
  打包门必须在本地执行面跑 `bash scripts/rust_ci.sh --require-wheel`；无 wheel 时 `NOT-RUN` 不算通过，p0 收尾视为 FAIL。
- `Cargo.lock` **已入库**；`cargo check/test --workspace --locked` 全程退 0；每 phase 结束
  **`git diff --exit-code HEAD -- Cargo.lock` 为空**（挂到 `rust_ci.sh`）；禁止手改 lock 版本号凑绿。
- **pytest 类门禁统一为“按平台基线的 new failures == 0”**：`pytest --junitxml out/pytest-pN.xml` → `python -I scripts/check_pytest_baseline.py --junit ... --platform <platform> --meta out/pytest-pN.meta.json` → `python -I tools/parity/check_skips.py --junit ...`；**禁止裸 pytest rc**；host junit 无 meta 或 meta 与被测树不符 → FAIL。
  基线为 append-only 平台分片 `parity/baseline/pytest-baseline.<platform>.json`（字段至少 `platform/python_version/total/collection_errors/failures[nodeid]/phrase`），由 host（`win32`）或 linux-gate（`linux`）首次采集时新增，采自 **0 collection error** 的运行；分片只覆盖其 `source_scope`。`testcase` 总数 ≥ 基线 `total`、`<testsuite errors>==0`；p0 完成只要求“已采集分片”的 new failures==0。
- **覆盖子集门禁（第 27 轮，R27-5/R27-17）**：门禁可以在**超集**目录集合上运行——运行目录集合必须 ⊇ 该平台分片的 `source_scope`，差集**只允许**是本 phase 自有交付目录（如 p4 的 `tests/contract/common/`）。此时 `testcase` 总数为 `total + 本 phase 新增`（只增不减），`failures ⊆ baseline.failures`、`collection_errors==0`、`--meta` 与 `git`/snapshot 绑定不变。这是比“同 scope 新分片”更强的断言（超集零新增失败），**不得**为同一目录集合新建分片。
  `source_scope` 为描述性字段；`check_pytest_baseline.py --scope <dir>` 的机检由 p0 harness fix-up 落地（见 A12.10a 与 §p4 细节 (a)），p4 起即可用；不使用 `--scope` 的门禁仍按整分片判。
  **phase 自有新契约目录（第 35 轮）**：`tests/contract/<component>/`（及其子目录）这类 phase 新交付目录必须先**以超集方式**执行（`tests/config tests/common <新目录>`）+ `--junitxml`/`--meta` + `check_pytest_baseline.py --scope <新目录>` + `check_skips.py --platform <linux|win32>`；**只跑新目录、以裸 pytest rc0 判绿不构成 pytest 类门禁**。p8 起一律按本条执行（p7 的旧形态缺陷已按 §p7 细节 重记）。
- **全量“零回归”只按 A12.10b 差分判据**（nodeid + 失败指纹 + skip 集合），主机与门禁机同谓词；全量 junit 只作诊断与差分输入，不写基线、不要求绝对 rc 0；`tests/contract/` 或 covered 子集不得冒充全量。
- `skipped==0`，或 skip 集合 ⊆ `fixtures/skip-baseline.json`（逐 nodeid、按平台；只能 append-only 增加平台分片）。`#[ignore]` 测试必须由**本地命令**执行并断言 `ran>0`；0 个测试的 crate 不得判绿——**具名 `--test` 不能证明非空**，必须 `cargo test -p X --test T -- --list` 后断言计数 ≥1。
- **每 phase 证据必须机读**：`bash scripts/record_phase_gate.sh --phase pN --gate-rc <rc> --rollback-rc <rc> --env <host|linux-gate> --artifact <path>... [--failure-artifact <path>@sha256:<hex>] --commit <sha>...` 写入 `out/gate-pN.json`；schema 见 A9。p21 用 `bash scripts/write_gate_summary.sh --out out/gate-summary.json` 汇总 p0–p21。PROGRESS 是**人读看板**，p21 的 all-green **不**解析 PROGRESS 散文。
- 每 phase 在 `out/not-proven-pN.json` 写入符合 A34 schema 的条目并跑 `bash scripts/write_not_proven.sh --phase pN --check`；p21 只产出**一个** `out/gate-summary.json` 与**一个** `out/not-proven.json`（聚合）。
- **PROGRESS schema**：表头必须含 `Phase | 名称 | Wave | 状态 | 验证结果 | commit_sha | rollback_verified | skip_baseline | not_proven_status | Next`；状态列只允许 `{pending,in_progress,blocked,done}`；门禁 `bash scripts/check_progress_schema.sh`。
  `验证结果` 列只允许**一组**当前 `commits N` 与 `rollback_segments M`（历史计数只进轮次日志与 `decisions/`），且必须等于 `HEAD:out/gate-pN.json` 的数组长度（对 `SUMMARY_PHASES={p0,p12,p13,p14}` 生效）；出现第二组、或任一数值不符 ⇒ rc≠0。**看板级 schema 非 0 时**：`Next` 首名必须是清偿该错误的动作，且该时刻不得记录任何新的 `out/gate-pN.json`（`rust_ci.sh` 会因 schema 红而无效）。反例进 `--selftest`：重记后残留旧摘要句 ⇒ FAIL；新句与 gate 数字不符 ⇒ FAIL。
- **run 终态必须机读**：`out/run-terminal.json` 由 `scripts/record_run_terminal.sh` 写入；`DONE` 与 `TERMINATED_BLOCKED` 之外不得出现第三种表述；存在性不变量见 §Goal。文件内 `open_not_proven[]` 只能列终止类条目；`closeable_by=phase` 的 open 条目只能出现在 `phase_commitments[]`；`status=deferred` 条目只能出现在 `deferred_not_proven[]`；`waived` 条目只能出现在 `waived_not_proven[]`。三类都必须完整列出并计数，字段不全 → `--status DONE` 拒绝。

### 最终态

> 每条断言必须标 `env:`（本机 / linux-gate 必跑并决定 gate rc）或 `deferred:`（带五字段与 rerun 命令）；
> **不存在「无 env 也无 deferred」的断言**（离面断言 = 假绿）。

- `python3 -P -c 'import motor'` 非零（`-P` 不把 CWD 加入 `sys.path`）→ **env: linux-gate（venv 内，cwd=$TMP）**，acceptance `p22-wheel-import-fail`；真镜像内同一命令 → **deferred**（`p22-image-import-fail`）。
- staged 副本（`cp -a` venv，**不设 `PYTHONPATH`**）：`<staged>/bin/python -P -c 'import motor'` 非零 ∧ `! -e <staged site-packages>/motor` ∧ staged `sys.path` 扫描清洁 → **env: linux-gate**，acceptance `p22-pythonpath-staged`（历史名，语义 = staged 副本）；真 `/opt/motor` → **deferred**。
- 任何 `sys.path` 根下无 `motor/` 目录（含 `site-packages/motor/`）→ **env: linux-gate**（venv 的 `sys.path` 扫描），acceptance `p22-syspath-clean`；镜像内 `sys.path` 扫描 → **deferred**。
- wheel 内 0 个 `.py`（zipfile 独立复核）+ `find_packages()==[]`（AST 解析 `setup.py`，不读 wheel RECORD）→ **env: linux-gate**，acceptance `p22-wheel-no-py` / `p22-find-packages`。
- venv `bin/motor-*`（**必须逐字含 `motor-kv-conductor` 与 `motor-kv-shim`**；p7 的 aux 面若未进 wheel，本断言即 FAIL）**基名集合 == `capabilities/wheel-expect-p22.json.required_members` 基名集合**（打印 `P22_BINARIES_MEMBERS=exact`）、存在、`readelf -h` 正控制、`readelf -d`/`ldd` 无 libpython、`--version` rc0 → **env: linux-gate**，acceptance `p22-binaries-no-libpython`；`/usr/local/bin` 安装态同一组 → **deferred**（`p22-image-binaries`）。
- 零 Motor 自有 Python 进程（strict，采样 ≥60s）**且**命中 Motor 二进制的进程数 >0（`--require-motor-binary`，先启动 wheel 内 ELF 的本地 standalone smoke）→ **env: linux-gate**，acceptance `p22-no-python-process`；allowlist 只允许第三方载荷（A17）。
- `cutover_smoke.sh` 的 liveness / readiness / 一次 chat / `/metrics` 指定 family → **deferred**（`p22-image-smoke`）；`motor-* --version` 的本地等价形态（wheel 内 ELF 逐个 `--version`，逐字含 `motor-kv-conductor`）→ **env: linux-gate**，acceptance `p22-binaries-version`。
- 镜像 tag 回退 RTO ≤120s 且 5 项断言全过 → **deferred**（`p22-image-rollback-rto`）；本地回滚腿 = `git revert` → `bash build.sh` → 干净 venv 装旧 wheel → `import motor` **成功**且 `motor-*` 不存在 → **env: linux-gate**。
- Rust 写 → Python 读的 ETCD 反读（linux-gate 单节点 etcd 3.5.17，与 p4-b1 同执行面）→ **env: linux-gate**，acceptance `p22-etcd-readback`；镜像对（IMG×IMG_PY）反读 → **deferred**（`p22-image-etcd-readback`）。
- **反向断言必须先有正控制**：`command -v python3 readelf ldd pip` 任一缺失 → 该组记 **rc 2 + `local` open**，不判 PASS、不判代码 FAIL；随后正向证明解释器/工具可用（`python3 -c 'import sys'`、`readelf -h <bin>` rc0），最后才断言「`import motor` 失败 / 无 libpython / 无 motor 包」。工具缺失导致的“失败即通过”不构成验收。`-P` 也必须正控制：`"${PYTHON_BIN}" -P -c 'pass'` rc0，否则 `P22_LOCAL_OPEN=python-P` 且 rc 2（不支持 `-P` 的 rc2 不得冒充 import 失败）。
- **A7 四进程拓扑的承载（第 90 轮）**：`daemon(1)+mgmt(1)+obs(1)+infer(N)` 的进程数 / 逐 worker `SO_REUSEPORT` / SHM 名含 PID / `ppid` 判活**不在 p22 重验，也不新增 p22 id**；唯一承载是 p18 的 `p18-standalone-smoke`（`P18_SMOKE_ROLES=daemon=1,obs=1,mgmt=1,infer=2` + `P18_SMOKE_PIDS>=5` + `P18_NO_PYTHON_COORDINATOR=1` + `P18_DAEMON_EXE=motor-coordinator`）与 `p18-provenance`（四角色行）。p18 gate 必须 `gate_exit==0` 才允许 cutover；p22 的 `p22-no-python-process` 仍只要求「命中 Motor 二进制的进程数 >0」。

### 不构成验收

- 任何“实现完成 / 已迁移 / 看起来一致 / 应该等价”的措辞；任何 `BLOCKED` / `NOT RUN` / `not-proven` 折算为完成。
- `#[ignore]`/skip 代替执行、0 个测试通过、0 个进程也通过；未记录 `out/runtime_provenance.json` 的“绿”，
  或声称必须跑 Rust 却未显式置 env 且未断言组件/角色行 `actual=="rust" and degraded==false and binary_sha256`。
- `deferred` 折算为 PASS/`done`/已 cutover，或用其吸收 `FAIL`/`RESTORATION_FAILED`/传输与接线实现缺失；
  缺五字段、`decision_id` 只在未跟踪 `workflow/**`、`probe_artifact` 无 `@sha256` 的条目；
  `deferred` 未清零时声称生产就绪（投放门禁 `write_not_proven.sh --check --require-zero-deferred`）。
- 手改 `Cargo.lock`、只跑不带 `HEAD` 的 `git diff`；缺工具（127）导致的“反向断言通过”；只存在于脏工作区、未版本化的证据；`env` 不在 `{host, linux-gate}`、linux-gate 行缺 artifact/sha256。
- 人工解冲突/白名单外 `CONFLICT_RESOLVED`/缺 `decision=` 当作 `revert_rc=0`；只在 PLAN 声明“由某脚本机检”而该脚本未在执行面被调用；旧/子集/固定 junit 冒充本轮 pytest；裸 pytest rc 充当全量零回归；为全量套件新建或修改 `parity/baseline/**`。

## Phases

> 依赖拓扑见下表；**第 21 轮仅新增一条依赖边 `p20 → p19`**，其余不变。所有 `cargo test -p <crate>` 依赖该 phase 交付的 crate。
> **提交集合约定**：表中的 `<pN-sha>` 表示该 phase 的提交集合——单批 phase 为 1 个提交；多批 phase（p0 的 3 批；**p3/p4/p6/p7/p8/p9/p10/p11/p12/p14/p15/p17/p18/p19/p20 的双批**）按批各 1 个提交；
> **PLAN 修订导致的已交付批次 fix-up 提交不新增批次**（批数不变，`commits[]` 按时间序记录，回滚仍按逆序）。**同一批内允许多次交付提交**（第 50 轮；例：p12 批 2 先有 `679236b0` 的六个纯逻辑模块，后有 `scheduler_client`/`scheduler_server` 与两个 test target 的提交）：这些 sha 全部按时间序进入 `commits[]`，回滚时**同一批的全部 sha 归入该批的 `rollback_segments` 段**（逆序 revert），**不得**把批内交付提交登记成 `rollback_extra_commits[]`（R38-12 的豁免只对脚本/文档-only fix-up，以及第 65 轮 R65-1 的 phase-owned gate/evidence fix-up 开放）。
> **批结构以 roadmap Phase 表为准**（PLAN 与 roadmap 的批数不一致 → `check_plan_roadmap_sync.sh` 的 `batch_errors()` 判红，第 35 轮）；`batch_errors()` 必须从 roadmap 每个 `### Phase N:` 块的「批结构」行反推多批集合并与本节枚举**双向**比对（roadmap 双批而本节未列 → FAIL），反例进 `--selftest`（第 42 轮）；
> 已交付的 p6/p7 各 3 个 gate commits = 2 批 + 1 个 fix-up，p11 的 3 个 gate commits 同此（2 批 + 1 个 fix-up），不得据此声称“三批”。
> p9 的批归属与第 40 轮 fix-up 提交见 `out/gate-p9.json`（批数仍为 2）。
> 集合以 `out/gate-pN.json.commits[]` 为准，回滚 = **按逆序** `git revert --no-edit <各个 sha>`。
> **gate-script-only fix-up 的准入（R38-12，第 38 轮）**：只在 `scripts/**`、`decisions/**`、顶层 `*.md` 改动的 fix-up 可按 A9 的 `rollback_extra_commits[]` 登记（给出不可进 `commits[]` 的具体原因）；触及 `crates/`、`capabilities/`、`fixtures/`、`parity/`、`tests/`、`build.sh`、`setup.py` 的提交**不得**走该豁免。
> **规则落盘类提交（第 58 轮 R58-1；第 63 轮补第二形态）**：标题匹配以下两式之一——(i) `\[fix-?up\] 第 \d+ 轮 plan-audit`（同时接受 `[fix-up]` 与 `[fixup]` 两种拼写）；(ii) `\[docs\]\s*iteration\s*\d+` **且**同一标题含 `plan-audit`（ASCII 大小写不敏感；= plan-audit 修订消费提交，首例 `148c37c9` `[docs] iteration 48：… plan-audit …`）——**且** diff 路径闭集 ⊆ {`scripts/**`, `decisions/**`, `openspec/changes/mindie-motor-master/**`, `PLAN.md`, `PROGRESS.md`, `out/not-proven-*.json`, `out/not-proven-history.json`, 顶层 `*.md`} 的提交，同样可按 `rollback_extra_commits[]` 登记（必须给出 `reason` 与可解析的 `decision`）；
> 该提交**仍不得**触及 `crates/`、`fixtures/`、`capabilities/`、`parity/`、`tests/`、`build.sh`、`setup.py`、`motor/**`。两式**共用同一路径闭集与同一禁止项**：第 (ii) 式只补命名形态，**不放宽任何路径准入**；不含 `plan-audit` 的任意 `[docs]` 标题**不**获准入。已发生的 `726561b3`/`148c37c9` 属该类（p12 已按 `decisions/` 登记）。
> `_extra_path_ok` 必须在 `scripts/record_phase_gate.sh` 与 `scripts/check_progress_schema.sh` 中实现同一闭集与**同一**正则字面：
> `RULE_LANDING_TITLE_RE = re.compile(r"(?i)^\[(?:fix-?up|docs)\]\s*(?:第\s*\d+\s*轮|iteration\s+\d+)[^\n]*plan-audit")`
>
> **phase-owned gate/evidence fix-up 的准入（第 65 轮 R65-1；与 R38-12/R58-1 并列，不替换它们）**：标题匹配 `PHASE_FIXUP_TITLE_RE = re.compile(r"^\[(?:fix-?up|fixup)\]\s+p(\d+)\b")`（**与 `_commit_owner` 同一字面**，只匹配**行首**；`@ [fix-up] p20 …` 不匹配；必须 `\s+`，不得放宽成 `\s*`）**且**捕获的 `pN` 等于**正在记录的 phase** 的提交，可按 A9 的 `rollback_extra_commits[]` 登记。
> 其 diff 路径闭集 ⊆ {`scripts/**`, `out/**`, `decisions/**`, 顶层 `*.md`}，且**不得**触及 `crates/`、`fixtures/`、`capabilities/`、`parity/`、`tests/`、`motor/**`、`build.sh`、`setup.py`（与 R38-12/R58-1 同一禁止项）。登记必须给出 `reason` 与可解析的 `decision`；`reason` 必须写明对象是“gate 脚本/证据日志 fix-up，不作为交付物回滚”。
> 本类提交**不得**同时进 `commits[]`、**不计入批数**、**不新增回滚段**；`OWNER` 为本 phase 之外的 `[fix-up] pM`（M≠N）**不**获准入，且仍须按 R58-2 打印 `CAND_FOREIGN=<sha> owner=<pM>`。`out/**` 的准入**只**放宽“不被 revert”的登记面，**不授予**任何写入/覆盖能力：被引用的 gate artifact 仍受 A9「被引用日志的不可改写范围」与 `evidence-tree` 复算约束；标题为 `[evidence]` 的提交只走 `evidence_commits[]`，不得降级为本类 extra。
> 两执行面必须实现**同一闭集、同一正则字面与同一 phase 参数**：`record_phase_gate.sh` 的 `extra_commit_path_errors(sha, phase)` 与 `check_progress_schema.sh` 的 `_extra_path_ok(phase, sha)`；分支顺序为 phase-fixup → rule-landing → R38-12 回退，**匹配即封闭**（进入某类后路径不合就在该类内报错，不得回落到更宽的类）。
> 反例（两脚本 `--selftest`，除真实 sha 外用合成 fixture）：`[fix-up] pM`（M≠本 phase）⇒ FAIL；触及 `crates/**`/`fixtures/**`/`tests/**`/`build.sh`/`setup.py` ⇒ FAIL；同一 sha 同时在 `commits[]` 与 extras ⇒ FAIL；缺 `reason` 或 `decision` 不可解析 ⇒ FAIL；`[fixup] p14`（无连字符）⇒ **接受**；`[fix-up]p14`（无空格）⇒ FAIL（与 `_commit_owner` 同字面）；`extra_commit_path_errors("85cbc79a", phase="p14")` **必须非空**（真实产品提交）；`"e8833f98"`/`"657b04ef"`/`"748c5fc6"` 以 `phase="p14"` **必须为空**。
> `scripts/acceptance_selftest.sh` 必须断言两脚本的该正则**逐字相等**（避免单侧重放；与 `PLAN.md:858-860` 的“两个执行面同一谓词”同口径）。
> **提交集合的派生、尾窗与双向机检（第 52 轮；第 57 轮给尾窗定界；R38-12 的可执行化）**：记 `H = commits[-1]`、
> `B = <phase-base>`（取 §pN 明列的基线字面值：p12=`d32f2583`、p13=`da202f74`、p14=`f9d0e68a^`；其余 phase 以其首个
> 交付提交的父提交为 `B`，由 `acceptance_selftest.sh --dump-base` 的 `base` 字段导出）。
> 1. **候选集** `CAND = git rev-list B..H`，剔除 (a) 标题以 `[evidence]` 开头的提交；(b) diff 路径集 ⊆
>    {`out/**`, `PROGRESS.md`, `workflow/**`, `decisions/**`, `openspec/**`, 顶层 `*.md`} 的提交。
>    **`scripts/**` 不在剔除集内**：scripts-only fix-up 必须显式登记 `commits[]` 或 `rollback_extra_commits[]`
>    （R38-12 的用途），不得被当作 trivial 静默略过。
>    **归属过滤（第 58 轮 R58-2；第 63 轮补交付标题形态；第 95 轮定标题语法）**：`OWNER(c)` 只解析
>    **行首** `[pN]`/`[fix-up] pN`/`[fixup] pN`/`[feat] pN`。**标题第一个字符必须是 `[`**；任何前缀（含 `@ `）
>    使 `OWNER(c)=None`，该类提交**不得**进 `commits[]`（只可按 R38-12/R58-1/R65-1 进 extras）。规则自 p20 起机检；
>    p18 的 `@ ` 提交由 session 在 p20 记录前写入 `decisions/` 的逐 sha grandfather 记录（不重记）。
>    `[feat]` 后**必须**紧跟 `p<数字>`，无 phase 号仍为 `None` 并 fail-closed。**必须登记集**
>    `CAND_fail = {c ∈ CAND | OWNER(c) ∈ {本 phase, None}}`；`OWNER(c)` 为其它 phase 的提交跳过并打印
>    `CAND_FOREIGN=<sha> owner=<pM>`（记录时与 `check_progress_schema.sh` 重算时都打印）。
>    理由：`B..H` 是**连续区间**，后续 phase 的交付会落在其内；要求本 phase 登记它们会把别 phase 的
>    `crates/**` 拉进 `commits[]`，回滚即 revert 别 phase 的产品代码。反例见第 6 条。
> 2. `record_phase_gate.sh` 必须机检：(i) `CAND_fail ⊆ commits[] ∪ rollback_extra_commits[]`（漏登记 ⇒ 记录无效）；
>    (ii) `commits[] ⊆ CAND`（不得收录候选外提交），且 `commits[]` 中**不得**出现 `OWNER(c)` 为其它 phase 的提交
>    （反向污染 ⇒ 记录无效）；(iii) 每个 `rollback_extra_commits[]` 的 sha ∈ `B..HEAD` 且满足 R38-12 路径准入
>    （含第 58 轮的规则落盘类与第 65 轮 R65-1 的 phase-owned gate/evidence fix-up 类）。
> 3. **尾窗（iv，第 57 轮定界——不得因后续 phase 的正常提交误伤）**：`TAIL = git rev-list H..HEAD`，按
>    **归属声明**分类：归属 = 标题前缀 `[pN]`/`[fix-up] pN`/`[fixup] pN`/`[feat] pN` 中的 phase 号（大小写与半角括号固定）；
>    - `TAIL` 中出现归属 == 本 phase、且 diff 触及产品路径（`crates/**`、`fixtures/**`、`capabilities/**`、
>      `parity/**`、`tests/**`、`build.sh`、`setup.py`）的提交 ⇒ **`commit-set`**（必须先重记、把该 sha 纳入
>      `commits[]` 并推进 `H`，或给出豁免并登记 decision）；
>    - `TAIL` 中归属为**其它** phase 的产品提交 ⇒ **不**使本 phase 记录失效（否则任一后续 phase 交付都会永久污染
>      前面所有 phase 的记录，p14 之后 p15 一开始就会红）；
>    - 归属缺失但触及产品路径的提交 ⇒ “无主产品提交”，fail-closed 记入编号最小的**已启用 `commit-set` 机检**
>      且未 `done` 的 phase（`COMMIT_SET_PHASES = {p12..p21}` 中编号最小的一个；p0–p11 不在该列——
>      `record_phase_gate.sh` 的 `commit_set_check` 与 `check_progress_schema.sh` 的 `_commit_set_errors()`
>      对 p12–p20 生效，落到 p0 等于不检查）；若不存在
>      这样的 phase ⇒ 直接 FAIL（提交纪律违规），不得静默忽略。反例：“无主产品提交而承载 phase 的 `commit-set`
>      未含它 ⇒ FAIL”进 `--selftest`；
>    - `[evidence]` 提交只需覆盖 `B..H`；`H..HEAD` 的 `[evidence]` 提交不强制登记。
> 4. **两个执行面同一谓词**：记录时 `record_phase_gate.sh`、看板重算时 `check_progress_schema.sh` 的
>    `_commit_set_errors()`（后者当前以 `commits[0]^` 作 base、并把 `scripts/` 当 trivial，必须改为本节 `B`
>    与本节剔除集，并实现尾窗归属扫描）。
> 5. **已发生的两条处置（第 57 轮）**：`85cbc79a` 属 p14、`6f7b9e78` 属 p13，均须登记进各自 `commits[]`（不得走 R38-12 豁免）。
> 6. 反例（进 `record_phase_gate.sh --selftest`）：漏一个批内提交 ⇒ FAIL；收录候选外提交 ⇒ FAIL；
>    `TAIL` 有本 phase 归属的产品提交而 `H` 未推进 ⇒ FAIL；`TAIL` 只有后续 phase 的产品提交 ⇒ **必须接受**
>    （不得判红）；`scripts/`-only fix-up 未登记 ⇒ FAIL；**`B..H` 含 `OWNER` 为后续 phase 的产品提交而本 phase
>    未登记 ⇒ 必须接受**（且必须打印 `CAND_FOREIGN=<sha> owner=<pM>`）；**`commits[]` 收录 `OWNER` 为其它 phase
>    的提交 ⇒ FAIL**（反向污染，回滚会 revert 别 phase 的产品代码）；**规则落盘类提交（标题
>    `[fix-up] 第 N 轮 plan-audit` 或 `[docs] iteration N` 且含 `plan-audit`，+ 闭集路径）登记为 extra ⇒ 必须
>    接受；同标题但触及 `crates/**` ⇒ FAIL**；**`[feat] pM`（M≠本 phase）的产品提交出现在 `TAIL` ⇒ 必须接受
>    （打印 `owner=pM`）；`commits[]` 含 `OWNER` 为其它 phase 的 `[feat] pM` ⇒ FAIL（反向污染）**；`[feat]` 后
>    无 phase 号的产品提交 ⇒ 仍按无主提交 fail-closed 记入编号最小的 `commit-set` phase。
>    只对新记录生效，不追溯 p0–p11。
> 所有 phase 通用的三条收尾动作（不在每行重复）：**(a)** `bash scripts/write_not_proven.sh --phase pN --check`；
> **(b)** `bash scripts/record_phase_gate.sh --phase pN --gate-rc <rc> --rollback-rc <rc> --env <env> --artifact <path>... --commit <sha>...`；**(c)** `bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase pN`（目标 crate 已交付；到期未 audit → FAIL）。
> **(a)/(c) 的证据形态（R38-7，第 38 轮；第 42 轮补执行面）**：二者必须由**该 phase 在交付表登记的单一门禁入口**调用（p0–p20 = `scripts/pN_gate.sh`；p21 = `tools/deploy/p21_gate.sh`；p22 = `tools/deploy/cutover_gate.sh`；同一 phase 不得登记第二个门禁入口），
> 各自落 `out/pN-closing-a.attempt<N>.log@sha256:<hex>` 与 `out/pN-closing-c.attempt<N>.log@sha256:<hex>`，并作为该 phase gate `acceptance[]` 的具名项 `pN-not-proven-check` / `pN-resolution-audit`；日志缺失或 rc≠0 ⇒ gate 记录无效。
> 两项的 evidence 必须是 linux-gate `artifact:`（不得 `host:`）；日志身份行或「并入主日志」形态见 A9；p1–p8 的存量
> `host:` closing 指针 grandfather，不追溯重记。
> **gate 自检必须被执行（R38-7）**：每个 `scripts/pN_gate.sh --selftest` 必须由 `scripts/acceptance_selftest.sh`
> 执行（p5/p6/p7 已有先例），日志含 `P<N>_SELFTEST_RC=0`，并作为该 phase gate 的 acceptance artifact；
> 只提供 `--selftest` 入口而不执行不构成证据。
> **`pN-rust-ci` / `pN-gate-selftest` 的产生命令（第 45 轮；基础集合含该 id 的 phase 必跑）**：
> `bash workflow/linux-gate.sh --exec scripts/pN_gate.sh --selftest | tee out/pN-gate-selftest.attempt<N>.log`
> 并断言 `P<N>_SELFTEST_RC=0`；`bash workflow/linux-gate.sh --exec scripts/rust_ci.sh | tee out/pN-rust-ci.attempt<N>.log`
> 并断言 `[OK] rust_ci.sh completed`。二者都是 linux-gate `artifact:`，由 `record_phase_gate.sh` 校验对应 marker；
> p9/p10 已记录的等价命名（如 `out/r45-p9-gate-selftest.attempt1.log`、`out/r45-p9-rust-ci.attempt2.log`）有效。
> p17 的 `p17-gate-selftest` **只由本行**承担（artifact `out/p17-gate-selftest.attempt<N>.log`）；
> `scripts/acceptance_selftest.sh` 内对 `scripts/p17_gate.sh --selftest` 的调用是 harness 自检，**不**构成该 id 的
> acceptance 指针；`record_phase_gate.sh` 的 p17 批行匹配只认 `--batch a|--batch b|--final`，`--selftest` 行不计入批行。
> p11（A20）与 p12（§p12 细节）同此。
> **已交付 gate 的重记（R40-5/R40-11，第 40 轮）**：p9 与 p11 的门禁在 fix-up 后必须重记 `out/gate-p9.json` /
> `out/gate-p11.json`（新 artifact、`commits[]` 追加 fix-up、回滚按逆序重跑）。p9 的 features 收口顺序见 §p9 细节；
> p11 的纯度三步模板见 A20/A30/A31。重记是 phase 内 fix-up，**不新增批次**。
>
> **统一回滚验证谓词（第 16 轮；第 21 轮补执行面与 p5 例外）**：适用于下表所有以 `git revert` 为回滚动作的行（p2/p3/p4/p5/p11/p12/p14/p16/p19；p21/p22 的 revert 行只用 (a)(b)）。回滚 = 按 `commits[]` 逆序 `git revert --no-edit <sha>`，验证必须在 **revert 之后的树**上可执行——禁止把 `cargo test -p <本 phase 新建的 crate>` 当作回滚验证。四个断言缺一不可：
> **(a)** 每个 `git revert` rc=0；
> **(b)** workspace member 集合（`cargo metadata --no-deps`）与 `Cargo.lock` 均**不再含**该 phase 新增的 crate / 产物，且 `cargo check --workspace --locked` 仍 rc=0（**p5 不新增 crate，不适用 (b)**：`mindie-workload-shm` 是 p0 既有成员，回滚后仍在 member/lock，`.so` 仍由 `build.sh` 从既有 crate 产出）；
> **(c)** 该 phase 的**上游** crate 测试仍绿（命令见各行，带 `--locked`）；**(d)** 涉及 Python 的 phase：covered junit 经 `check_pytest_baseline.py --meta` 判 new failures==0。
> **执行面（第 21 轮，R21-4）**：任何含 `-p motor-conformance` 的验证命令**必须在 linux-gate 执行**（host 的 `config_parity` 是平台性红：`/mnt/...` POSIX 绝对路径 vs `ntpath`）；若在 host 演练树执行，必须显式 `--skip corpus_matches_frozen_python_dump` 并把被排除 nodeid 写进 decision，日志登记为 `host:` 指针或 linux-gate artifact；**不得静默判绿**。
> 回滚日志必须落 `out/pN-rollback-drill.attempt<N>.log`（或 §pN 明列的规范名）并作为该 phase gate 的 artifact 登记（`path@sha256`）。**两种合法记录形态（第 57 轮并列；按批结构选择，选错 ⇒ `rollback_verified=true` 无效）**：**`MULTI_BATCH_PHASES = {p18,p20}` 是唯一的 s2 集合**（PLAN 常量，与 `record_phase_gate.sh:279` 同字面）。
> **(s1) 单段**（单批 phase；多批 phase 的批 1 收口在 `commits[]` 仅含批 1 时同样允许 s1，批 2 收口重记必须改 s2；**§pN 明列单份 `--drill` 的 phase（当前 p19）按 s1 覆盖其全部 `commits[]`，不受批结构约束**）：gate 记 `rollback_log:{path,sha256}`（或 §pN 明列的单份日志指针），并机检：该 path 被 `git ls-files --error-unmatch` 解析、sha256 与磁盘一致、日志内每个被 revert 的 sha 都有 `revert_rc=0`、`rollback_verified_for == commits[-1]`、`rollback_reverted[]` 按 `commits[]` 逆序完整覆盖；`rollback_segments` **允许为空**。
> **(s2) 分段**（仅 `MULTI_BATCH_PHASES`，或单批但因后续 phase 冲突必须分段）：gate 记 `rollback_segments:[{commits,base,log_artifact}]`，每段以 `git merge-base --is-ancestor` 绑定、`base` 不得等于被 revert 的 sha，并**逐段**复核 (s1) 的四项。**比较前 `base` 与 `commits` 必须归一化为完整 40-hex**（`_full_sha()`）；短/全混写（`base` 40-hex、`commits` 短 sha，或反之）不得绕过该断言。
> `record_phase_gate.sh::validate_rollback_registration()` 与 `check_progress_schema.sh::_segment_errors()` 必须实现同一归一化，并各补反例：“`commits:["d9d04c6d"], base:"d9d04c6d5d30…"` ⇒ 必须产出 `rollback`”。
> `check_progress_schema.sh` 的 `_segment_errors()` 必须按“该 phase 的批结构 + 记录里实际存在的键”判定：单批且仅有 `rollback_log` ⇒ **不得**产出 `rollback`；声明了 `rollback_segments` ⇒ 逐段校验；两者皆空 ⇒ `rollback`。反例（进 `--selftest`）：单批 phase 的合法单份日志 ⇒ 不得产出 `rollback`；某段缺 `revert_rc=0` ⇒ `rollback`；`base == 被 revert 的 sha` ⇒ `rollback`；`rollback_log` 指向未跟踪文件或其 sha256 不符 ⇒ `rollback`。
> 启动级回滚（p6–p10、p17、p18、p20）继续用其 Python 模式契约验证，不受 (b)(c) 约束；p19 自第 73 轮起属于上面的 revert 行集合，其 `(b)`（新 crate `motor-deployer` 从 member/`Cargo.lock` 消失 + `cargo check --workspace --locked` rc0）与 `(c)` 由 `scripts/p19_rollback.sh --drill` 承担。
> p0 的验证形态是 (a)+(d)；其中 `(d)` 由 p0 的**首次** rollback drill（`out/r47-p0-rollback-drill.attempt1.log` 形态：回滚树跑 `tests/config tests/common` + `check_pytest_baseline.py --meta` + `check_skips.py`，并打印 `P0_ROLLBACK_PYTEST_RC=0`）承担；§p0 (v) 的 harness fix-up **增量段只要求 (a)**，复用旧 `(d)` 日志必须在段日志与 decision 内说明，且该日志仍须是被 gate 引用的未改写 artifact（A9「被引用日志的不可改写范围」）。不新增 p0 acceptance id，G1–G12 不变。

| Phase | Goal | Acceptance（关键可执行门禁；完整命令见下方 §Phase 细节与 roadmap §Phase N） | Depends | Rollback（动作 + 验证） |
|---|---|---|---|---|
| p0 | 基座：workspace / 构建路径修复 / 门禁执行面 / 夹具 harness / 基线快照 —— 零业务逻辑，产出可执行尺子与冻结基线（**3 批，见 T0**） | G1–G12（见 §p0 细节）：三包精确断言、`cargo check --workspace --locked`、`rust_ci.sh`、`acceptance_selftest.sh`（按**门禁类别**覆盖）、wheel 三层精确成员、`record.py --check`（工作区 + 干净检出，`$TMP` 已定义）、`git status --porcelain -- fixtures/` 空、tag commit 绑定、`fixtures/manifests/p0.json`、依赖 DAG 七档（含 `resolution-audit` 与 `--allow-empty-python`）、pytest 平台基线分片、`record_run_terminal.sh`、sync 路径存在性、not-proven 门禁、PROGRESS schema、gate 记录（`env`/`evidence[]` schema）、**B1/B2/B3 本地命令（host / linux-gate）** | - | 按 `out/gate-p0.json.commits[]` 逆序 `git revert --no-edit`；验证：干净 worktree 回滚后 `bash tests/run_tests.sh tests/config tests/common --junitxml out/pytest-rb.xml` + `check_pytest_baseline.py` 无新增失败（tag 保留），并 `record_phase_gate.sh --phase p0 --rollback-rc 0`，回滚日志按 A9 登记为 artifact（`(d)` 由首次 drill 承担，见 §Phases 统一回滚谓词末句） |
| p1 | 双运行时开关 + fake 组件 + 契约套件骨架 + **启动分派器**（`scripts/motor-run`） | 见 §p1 细节：python 契约全绿；covered 子集平台分片 new failures==0；**全量“零回归”只按 A12.10b 差分**；STRICT 三态、非法角色非零、角色不变量负控、四份契约测试、`dispatcher_contract`、`capabilities/runtime-dispatch.json`（唯一映射源）、`assert_runtime_matrix.sh`、角色级 provenance schema 初始化、`fixtures/manifests/p1.json`；gate schema 3 重记要求（第 17 轮）不变 | p0 | `unset MOTOR_RUNTIME MOTOR_RUNTIME_STRICT; git revert <p1-sha>`；验证 `bash tests/run_tests.sh tests/contract/` 退 0（python 模式） |
| p2 | 类型与线协议（motor-types、motor-protocol） —— DTO/枚举/常量 + HTTP msg + ZMQ 帧，字节级冻结 | `cargo test -p motor-types -p motor-protocol`；`--test dto_golden`/`zmq_encode`/`topics`/`conductor_query`/`http_error_body`/`metric_types`/`image_header`；`test -z "$(cargo tree -p motor-types --edges normal --prefix none \| tail -n +2 \| grep '^motor-')"`（日志登记为 `p2-cargo-tree`）；`check_deps_dag.sh --stage cargo-exact`（`p2-cargo-exact`）；`--stage resolution-audit --current-phase p2`（`p2-resolution-audit`）；acceptance id 清单固定为 7 个具名 `--test` + `p2-types-protocol-tests`/`p2-workspace-check`/`p2-golden-fixtures`/`p2-manifest-append-only`/`p2-rollback-seg1`/`p2-rollback-seg2`/`p2-cargo-tree`/`p2-cargo-exact`/`p2-resolution-audit` | p1 | `git revert <p2-sha>`（逆序）；验证按「统一回滚验证谓词」：`motor-types`/`motor-protocol` 已从 member 集合与 `Cargo.lock` 消失，且 `cargo test -p kv-conductor -p motor-conformance --locked` 退 0（**linux-gate**） |
| p3 | 日志与配置模型（motor-log、motor-config） —— 日志格式化/文件命名先于配置；配置模型/默认值/校验顺序 + role SHM 常量 | 批 A：`cargo test -p motor-log` + `--test log_format --test log_anchors --test file_naming --test process_names`（每个 target `--list` ≥1）；`test -z "$(cargo tree -p motor-log --edges normal --prefix none \| tail -n +2 \| grep -E '^motor-(config\|rt)( \|$)')"`（日志登记为 artifact）。批 B：`cargo test -p motor-config` + `config_parity`（26/26 diff 0；26 份配置登记 `fixtures/manifests/p3.json` 并由 `check_manifest_append_only.py --at <commit> --path fixtures/manifests/p3.json` 机检）/`config_defaults`/`unknown_keys`/`config_negative`（≥8 类）/`role_shm_constants`；`MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 bash tests/run_tests.sh tests/contract/config/`（linux-gate + junit artifact；win32 执行须 `check_skips.py --junit --platform win32` 且 skip 已登记）；批 A/批 B 各一条 evidence 行、各绑自己的 `snapshot_tree`；`check_deps_dag.sh --stage cargo-exact` 与 `--stage resolution-audit --current-phase p3` | p2 | `git revert <p3-sha>`（按批逆序）；验证按「统一回滚验证谓词」：`motor-log`/`motor-config` 已从 member 集合与 `Cargo.lock` 消失 + `cargo test -p motor-types -p motor-protocol -p kv-conductor -p motor-conformance --locked` 退 0 + `bash tests/run_tests.sh tests/config`（基线差分 new failures==0） |
| p4 | 公共运行时（motor-rt、motor-sys、motor-api-client） —— tracing/etcd/http/TLS/alarm/端口 + 共享 HTTP 客户端 | 批 A：`cargo test -p motor-rt --test app_lifecycle`/`-p motor-sys`/`-p motor-rt --test log_collector_zmq`/`-p motor-rt --test config_watch`（本 phase 所有 `<crate>` 一律 `motor-rt`，由 A2 唯一确定；**归属说明**：crate 归属记录在 `decisions/p4-crate-map.md#p4-crate-map`，这是**描述性引用，不是 acceptance 证据**；归属相关的验收证据必须是具名 `cargo test -p motor-rt ...` 日志，且日志须逐字含 `-p motor-rt`）。批 B：`cargo test -p motor-rt --test etcd_checksum_parity`/`-p motor-rt --test etcd_lease_lock`/`-p motor-rt --test http_faults`/`-p motor-rt --test cert_validation`/`-p motor-rt --test key_encryption`/`-p motor-rt --test port_allocator`/`-p motor-rt --test alarm_sink`/`cargo test -p motor-api-client`；**每个具名 `--test` 与 `cargo test -p motor-api-client` 必须有 `-- --list` 计数 ≥1（A12.11）**；**`tests/contract/common/` 是本批交付物**（已交付 6 主题文件；覆盖断言见 §p4 细节），其执行形态为 `MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 bash tests/run_tests.sh tests/config tests/common tests/contract/common/ --junitxml out/p4-contract.xml --meta out/p4-contract.meta.json` + `python -I scripts/check_pytest_baseline.py --junit out/p4-contract.xml --platform linux --meta out/p4-contract.meta.json --scope tests/contract/common/`（linux-gate；`--scope` 只比较该目录 nodeid 的 new failures、**跳过** `total>=baseline.total`，仍要求 `<testsuite errors>==0`、meta 新鲜度、skip ⊆ 基线；acceptance 记 `env:MOTOR_RUNTIME_STRICT=1` 与 `env:MOTOR_TEST_NO_INSTALL=1`，junit/meta/checker 日志是 gate artifact；junit 中 `tests.contract.common` 下 ≥6 个模块、每模块 ≥1 testcase）；**purity（直接边，A20 三步模板）**：`cargo tree -p motor-api-client --edges normal --depth 1 --prefix none` 单独落盘并断言 rc0，过滤 `^motor-`、去版本/路径/`(*)`、`sort -u` 后与 `motor-config motor-protocol motor-rt motor-types` **集合相等**（`diff -u` 为空），再对完整树做负枚举 `^motor-(deployer|coordinator|controller|node-manager|scheduler|router|metrics)`；日志分别登记 `p4-api-client-tree` / `p4-api-client-purity-direct` / `p4-api-client-purity-forbid`；`python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json`（`p4-record-check`）；`fixtures/manifests/p4.json`（`git_commit`/`cmd`/`sha256`/`provenance`；模板见 §p4 细节）；`check_deps_dag.sh --stage cargo-exact` 与 `--stage resolution-audit --current-phase p4`；批 A 与批 B **各一条 evidence 行、一行一树** | p2 p3 | `git revert <p4-sha>`（按批逆序）；验证按「统一回滚验证谓词」：`motor-rt`/`motor-sys`/`motor-api-client` 已从 member 集合与 `Cargo.lock` 消失 + `cargo test -p motor-types -p motor-protocol -p motor-log -p motor-config -p kv-conductor -p motor-conformance --locked` 退 0（**linux-gate**）；**约束**：p4 内 `motor-conformance` 不得新增 `motor-rt`/`motor-api-client` dev-dependency（跨 crate 组合测试属 p21/后续 phase，A19），否则 revert 树不可编译、本回滚谓词须先修订 |
| p5 | Workload SHM rlib + C ABI 冻结（mindie-workload-shm） —— 安全 Rust API，ABI 3 / schema 5 冻结，零内部依赖 | `layout`/`cas_aba`/`mixed_version`/`shm_cross_read`；纯度按 A20 三步模板（`cargo tree` rc0 + `--prefix none` 无 `^motor-` + 负枚举，日志 `p5-purity`）；**单一门禁入口** `bash workflow/linux-gate.sh --exec scripts/p5_gate.sh`（内部：`rm -f` 打包 `.so` → `SKIP_WORKLOAD_SHM_BUILD=0 SKIP_KV_CONDUCTOR_BUILD=0 bash build.sh` → 日志含 `workload-shm library ready (cargo-built)` → 打包 / `target/release` / wheel 内成员三者 sha256 相等 → `WORKLOAD_SHM_LIB` 指向刚重建的 `.so` → `cargo test -p motor-conformance --test shm_cross_read --locked`；见 §p5 细节）；`bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist`；文档清理按 §p5 细节 的 grep 集合（含 `schema-4` / `SCHEMA_VERSION 4`，4 个 Python 文件 + `layout.rs:14`） | p1 | `git revert <p5-sha>`；验证（**第 27 轮重写**）：`rm -f` 打包 `.so` 后 `SKIP_WORKLOAD_SHM_BUILD=0 SKIP_KV_CONDUCTOR_BUILD=0 bash build.sh` rc0，日志含 `cargo-built` 且 `.so` 重新产出（**不得**断言该产物消失）+ `cargo test -p mindie-workload-shm --locked` rc0 + `cargo test -p kv-conductor -p motor-conformance --locked` rc0（在 linux-gate 执行）；**p5 不新增 crate**，不适用统一谓词 (b) 的“新增 crate 消失”条款 |
| p6 | NodeManager 主链路 —— 管理 API/daemon/native engine/监督/心跳注册；启动路径经分派器可选中 `motor-node-manager` | `cargo test -p motor-node-manager` + `argv_golden`/`supervisor`/`services_registry`/`no_residual_engine`；`MOTOR_RUNTIME_NODEMANAGER=rust MOTOR_RUNTIME_STRICT=1 bash tests/run_tests.sh tests/contract/node_manager/` 且 provenance 组件行断言；`wheel_gate`（本 phase 扩展 `bin/motor-node-manager`）；`scripts/motor-run --component node-manager --print-entry` 选中 Rust | p3 p4 | `MOTOR_RUNTIME_NODEMANAGER=python` + 重启（未发布则 `git revert <p6-sha>`）；验证 python 模式契约退 0 |
| p7 | NodeManager 辅助面（FT / virtual / KV launcher / yuanrong / DP 代理） —— 引擎 FT、virtual inference、KV 生命周期由 Rust launcher 启动 | `cargo test -p motor-node-manager --features aux --locked` + 具名 `--test kv_launcher_argv`/`--test yuanrong_lifecycle`/`--test kv_shim_supervision`（每个 target `-- --list` ≥1）；**`motor-kv-shim` 必须进发布件**：`build.sh` 的 node-manager 构建加 `--features aux`、`setup.py` 打包 `motor/node_manager/bin/motor-kv-shim`、`capabilities/wheel-expect.json.required_members` 增精确成员 `motor/node_manager/bin/motor-kv-shim`（三者同一提交），且 `bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist` 退 0；`bin/motor-kv-shim --kind memcache-ls --print-argv` 必须取自 **wheel 内 ELF**（venv 安装或 `unzip -p`），不得取自 `target/release`；`! grep -rn 'motor_shims' ...` 0 命中；`MOTOR_KV_STORE_PYTHON=/nonexistent bin/motor-kv-shim --kind memcache-ls` 非零；**`cargo test -p kv-conductor --test vllm_event_map_golden`（Python 参考夹具）**；**契约腿三件套（`tests/contract/node_manager/ft/` 是 p7 交付物）**：`MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 bash tests/run_tests.sh tests/config tests/common tests/contract/node_manager/ --junitxml out/p7-contract-rust.xml --meta out/p7-contract-rust.meta.json` → `python -I scripts/check_pytest_baseline.py --junit out/p7-contract-rust.xml --platform linux --meta out/p7-contract-rust.meta.json --scope tests/contract/node_manager/` → `python -I tools/parity/check_skips.py --junit out/p7-contract-rust.xml --platform linux`，python 回滚态同三件套（`out/p7-contract-python.*`）；**rust-only 证据（A8）**：`GATE_START_EPOCH=$(date +%s)` 后跑门禁 → `python -I -c 'import os,sys;sys.exit(0 if os.stat("out/runtime_provenance.json").st_mtime>=float(sys.argv[1]) else 1)' "$GATE_START_EPOCH"` → 断言 `components["node-manager"].actual=="rust" and degraded==false and binary_sha256`，并用 `record_phase_gate.sh --env-evidence MOTOR_RUNTIME_NODEMANAGER=rust --env-evidence MOTOR_RUNTIME_STRICT=1 --env-evidence MOTOR_TEST_NO_INSTALL=1` 重记（acceptance `p7-provenance-node-manager`）；**单一门禁入口** `scripts/p7_gate.sh`（`--selftest`，入库）；`check_deps_dag.sh --stage features --current-phase p7`；**关闭 `p0-b6` 的顺序（第 21 轮，R21-10）**：跑 p7 命令 → `record_phase_gate.sh --phase p7`（`gate_exit=0`）→ 在 `out/not-proven-p0.json` 把 `p0-b6` 置 closed（证据用 p0 `write_not_proven.sh --phase p0 --check` 的日志 artifact）→ 重记 gate-p7 把该 acceptance 纳入；**禁止以 `gate: p7` 作为唯一关闭证据** | p6 | `MOTOR_RUNTIME_NODEMANAGER=python` + 重启；验证 python 模式契约退 0 |
| p8 | Controller 核心（含 bin/motor-controller） —— 19 条迁移/Observer/EventPusher/ETCD/主备；启动路径经分派器可选中 | 逐条可执行（完整命令见 §p8 细节）：具名 `cargo test -p motor-controller --test state_machine_matrix`/`--test heartbeat_guard`/`--test event_pusher`/`--test api_contract`（批 1）与批 2 的 `--test etcd_restore`/`--test observability`/其余具名 target，**每个 target `-- --list` ≥1**（A12.11）；`etcd_restore` **只在 linux-gate 真跑**（单节点 etcd 3.5.17，started-or-reused），**skip ⇒ FAIL**，缺 etcd → `out/not-proven-p8.json` 的 `closeable_by=local` open + p8 `blocked`；**`tests/contract/controller/` 是 p8 交付物**（p9 的 `tests/contract/controller/ft/` 归 p9），契约腿 = 超集 `tests/config tests/common tests/contract/controller/` + `--junitxml`/`--meta` + `check_pytest_baseline.py --scope tests/contract/controller/` + `check_skips.py`（rust 态与 python 回滚态各一套）；rust-only 需 provenance 新鲜度（`mtime >= GATE_START_EPOCH`）+ `components["controller"]` 行 + `--env-evidence`；`bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist`（`required_members` 增精确成员 `motor/controller/bin/motor-controller`，与 `setup.py` 同一提交；roadmap 禁止 `unzip -l | grep -q bin/...` 子串匹配）；上游冻结回归 `cargo test -p motor-types -p motor-protocol --locked`；`fixtures/manifests/p8.json` + `check_manifest_append_only.py --at <p8-baseline>`（`appended` = 本 phase 新增条目数）；`bash scripts/motor-run --component controller --print-entry` 选中 Rust；单一门禁入口 `scripts/p8_gate.sh`（`--selftest`，入库） | p4 | `MOTOR_RUNTIME_CONTROLLER=python` + 重启；验证 python 模式契约退 0 |
| p9 | Controller 故障证据层 —— 真实 watch 传输适配器 + Node/ConfigMap 会话 / ConfigMap 两代键名 / FaultLevel 证据链 / FaultManager 运行时接线（两批；传输与接线为第 40 轮 fix-up，不新增批次） | 见 §p9 细节：`cargo test -p motor-controller --features k8s --locked --lib` + 具名 `--test configmap_golden`/`--test watch_replay`/`--test fault_manager`/`--test watch_transport`/`--test fault_runtime_wiring`，**每个具名 target `-- --list` ≥1**（**不重跑 p8 的 `etcd_restore`**）；契约三件套（超集 `tests/config tests/common tests/contract/controller/ft/` + `--junitxml`/`--meta` + `check_pytest_baseline.py --scope tests/contract/controller/ft/` + `check_skips.py`，rust 与 python 回滚态各一套）+ 真实 junit 过 `scripts/p9_check_contract_themes.py`；provenance 新鲜 + `components["controller"]` 行 + `--env-evidence`；feature 收口顺序（gate-p9 已存在后重跑 features，断言 `[OK] feature gate motor-controller/k8s`）并重记 gate-p9；acceptance id 基础集合见 §p9 细节；单一门禁入口 `scripts/p9_gate.sh`（`--selftest` 含主题与 provenance 反例）；`check_deps_dag.sh --stage features --current-phase p9` | p8 | `MOTOR_RUNTIME_CONTROLLER=python` + 重启；验证 python 态契约三件套 rc0 + `components["controller"].actual=="python"`；另按批做 `git revert` 演练（每段独立 `out/p9-rollback-seg{1,2}.attempt<N>.log`，`rollback_segments` 各绑自己的 artifact）；回滚后 `cargo test -p motor-controller --locked --lib` + p8 非 etcd 具名 targets（`--test state_machine_matrix --test heartbeat_guard --test event_pusher --test api_contract --test api_routes --test observability --test assembler --test observer_contract`）与 `cargo check --workspace --locked` 仍 rc0 |
| p10 | Controller 策略层 —— 8 个策略 + DP scale-down 事务 + ServingOverlay + can_serve（默认 feature，消费 `fault_types`） | 见 §p10 细节：`cargo test -p motor-controller --locked --lib` + 具名 `--test strategy_matrix`/`--test dp_scale_down_txn`/`--test serving_overlay`/`--test can_serve_convergence`，**每个具名 target `-- --list` ≥1**（**不重跑 p8 的 `etcd_restore`**）；契约三件套（超集 `tests/config tests/common tests/contract/controller/` + `--scope tests/contract/controller/`，rust 与 python 回滚态各一套）；provenance 新鲜 + `components["controller"]` 行 + `--env-evidence`；`out/not-proven-p10.json` 只允许真实 NPU/k8s 执行动作，`write_not_proven.sh --phase p10 --check` 日志登记；双批 commits 与分段落回滚；单一门禁入口 `scripts/p10_gate.sh`（入库后；`--selftest` 接入 `acceptance_selftest.sh`） | p9 | `MOTOR_RUNTIME_CONTROLLER=python` + 重启；验证 python 态契约三件套 rc0；revert 后 `cargo metadata` 的目标集合不再含 `strategy_matrix`/`dp_scale_down_txn`/`serving_overlay`/`can_serve_convergence`，`crates/motor-controller/src/policy/` 不存在，且 `cargo test -p motor-controller --locked --lib` + p8/p9 非 etcd 具名 targets（`--test state_machine_matrix --test heartbeat_guard --test event_pusher --test api_contract --test api_routes --test observability --test assembler --test observer_contract --test configmap_golden --test watch_replay --test fault_manager`）+ `cargo check --workspace --locked` rc0（每批独立日志，`rollback_segments` 各绑自己的 artifact） |
| p11 | Coordinator 领域层 —— domain/request/workload/agent hint + 下沉 TokenizerManager、精度采样与 `unhit_prefill_workload`，纯逻辑无 IO | `domain`/`request_manager`/`tokenizer_manager`/`precision_sample`；`refresh_validation`/`workload_calc`/`agent_hint_states`/`request_id_golden`；纯度按 A20 三步模板（`cargo tree` 单独 rc0 + `--depth 1` 直接边集合 + 负枚举 `^tokio\|reqwest\|hyper\|zmq\|openssl\|rusqlite`；`mindie-workload-shm` 不在 `[allowed]` 闭包内） | p2 p3 p5（p5 仅为 workspace 构建顺序/夹具，代码零依赖；**收口 (c) 需 p8 交付 `motor-controller`**，见 §Goal「p11 的收口前置」与 §Phase 依赖注记；不新增依赖边） | `git revert <p11-sha>`；验证按「统一回滚验证谓词」：`motor-coordinator-domain` 已从 member 集合与 `Cargo.lock` 消失 + `cargo test -p motor-types -p motor-protocol -p motor-log -p motor-config -p mindie-workload-shm -p kv-conductor -p motor-conformance --locked` 退 0（linux-gate） |
| p12 | 调度运行时（ZMQ / SHM 绑定 / session / agent hint / dp_stats / scheduler metrics / client·server） —— 阻塞 ZMQ 独占线程，SHM 走单一 rlib | 见 §p12 细节：批 1 `cargo test -p motor-scheduler --features runtime --locked --lib` + 具名 `--test zmq_bindings`/`msgpack_frames`/`shm_binding`/`instance_version_seq`；批 2 默认 feature `cargo test -p motor-scheduler --locked --lib`（`p12-lib-default`）+ 具名 `--test session_affinity`/`agent_hint_lifecycle`/`agent_hint_metrics`/`dp_stats`/`kv_usage`/`scheduler_metrics`/`scheduler_client`/`scheduler_server`/`domain_reuse`（每个 target `-- --list` ≥1；逐文件归属、30 项基础集合与 `P12_*` marker 见 §p12 细节）；`bash scripts/zmq_interop.sh --direction both --require-bytes --out out/zmq_interop.json`（p12 交付）+ JSON 机读断言；`bash scripts/check_frozen_refs.sh --path motor/coordinator/scheduler/runtime/workload_shm --expect fixtures/frozen-files.sha256`（p12 交付清单）；`bash scripts/check_deps_dag.sh --stage features --current-phase p12`；`fixtures/manifests/p12.json` 纯追加；单一门禁入口 `scripts/p12_gate.sh`（入库后；`--selftest` 接入 `acceptance_selftest.sh`）；两批各自独立提交 | p4 p5 p11 | 按批逆序 `git revert --no-edit <各 sha>`；验证按「统一回滚验证谓词」：`motor-scheduler` 已从 member 集合与 `Cargo.lock` 消失 + `cargo check --workspace --locked` rc0 + `cargo test -p motor-rt -p motor-sys -p motor-api-client -p motor-coordinator-domain -p mindie-workload-shm -p kv-conductor -p motor-conformance --locked` 退 0（不删 Python SHM 包装；linux-gate）；两批各自落 `out/p12-rollback-seg{1,2}.attempt<N>.log`，`rollback_segments[]` 每段绑定自己的 artifact；回滚树主谓词由 `scripts/p12_rollback.sh --main` 产出（`motor-scheduler` 不在 member/`Cargo.lock`、`cargo check --workspace --locked` rc0、上游 7 crate `cargo test --locked` rc0）并打印 `P12_ROLLBACK_MAIN=0`，`rollback_verified=true` 绑定该日志，不绑 python 回滚态 |
| p13 | 调度策略与仲裁 —— 4 策略 + factory + scoring + 两路径仲裁（`unhit_prefill_workload` 只调用 domain 实现） | 见 §p13 细节：`policy_replay`（≥1000 条到 `(instance_id,endpoint_id)`）/`arbitration_replay`/`affinity_scoring`/`dynamic_bucket`/`tokenizer_equivalence`（每个 target `-- --list` ≥1）；`p13-*` 基础集合 12 项；单一门禁入口 `scripts/p13_gate.sh`（`--selftest`、`--rollback`，入库、交付表登记） | p4 p11 p12 | `git revert <p13-sha>`；验证 `cargo test -p motor-scheduler --locked` 退 0；重记时回滚演练按 A9 在重记后的树上重跑并绑该树（日志 `out/p13-rollback.attempt<N>.log@sha256:<hex>`） |
| p14 | 路由协议层（adapters / stream / upstream_error / render） —— 逐帧 SSE、按分支错误体、render/derender | 见 §p14 细节（两批；批次归属、19 项 `p14-*` 基础集合、逐 id `P14_*` marker 均在彼处）：批 1 `prefill_body_golden`/`stream_transcript`/`error_mapping`（每个 target `-- --list` ≥1，A12.11）+ 负向 `cargo test -p motor-router --features obfuscation-reject --test obfuscation_fail_closed` **必须 rc=86 且 stderr 逐字含** `obfuscation-reject: fail-closed negative test (ai-asset-obfuscate has no Rust implementation)`（第 21 轮：仅 rc≠0 不算通过——crate 未声明该 feature 时 cargo 自身失败也会非零，属空过）；批 2 `render_tokenization`/`render_client`/`derender_stream`/`render_normalization`/`token_only`（每个 target `-- --list` ≥1）；单一门禁入口 `scripts/p14_gate.sh`（`--selftest`，入库、交付表登记）；feature 登记见 A5/A39 | p4 p11 | 按批逆序 `git revert --no-edit <各 sha>`；验证按「统一回滚验证谓词」：`motor-router` 已从 member 集合与 `Cargo.lock` 消失 + `cargo test -p motor-rt -p motor-sys -p motor-api-client -p motor-coordinator-domain --locked` 退 0；两批各自落 `out/p14-rollback-seg{1,2}.attempt<N>.log`（各含 `REVERT_OK` 与 `revert_rc=0`），gate 记 `rollback_segments[]` 每段绑定自己的 artifact，`rollback_verified=true` 只绑主谓词日志（`scripts/p14_rollback.sh --main`） |
| p15 | 路由派发层 —— 选类/503/metaserver 回调/rescheduler，补齐 replay 差分门 | 见 §p15 细节（两批、14 项 `p15-*` 基础集合与逐 id marker）：`cargo test -p motor-router` + 具名 `--test router_selection`/`coordination_mode`/`metaserver_callbacks`/`rescheduler_plans`；`cargo test -p motor-conformance --test dispatch_replay`（503 body 与 p14 矩阵一致）+ `bash tests/run_tests.sh tests/contract/coordinator/router/`（python 模式）。**p15 不交付 `bin/motor-coordinator`（p17 才交付），禁止 p15 使用 rust-only 门禁** | p13 p14 | 按批逆序 `git revert --no-edit <各 sha>`；验证：p15 面已消失（5 个具名 target 不在 `cargo metadata --no-deps`、`lib.rs` 无 `pub mod dispatch`/`pub mod strategies`、p15 源文件与 `src/strategies/` 不存在）+ `cargo check --workspace --locked` rc0 + `cargo test -p motor-router --locked` 跑 p14 既有 target rc0（p15 不新增 crate，(b) 不适用）；两批各落 `out/p15-rollback-seg{1,2}.attempt<N>.log`（各含 `revert_rc=0`），gate 记 `rollback_segments[]` 每段绑自己的 artifact |
| p16 | 指标层（motor-metrics） —— /metrics 五视图、聚合、派生指标、桶边界 | `cargo test -p motor-metrics` + `prometheus_text`（≥5 组归一化定序后逐字节）/`labels`（family/label/桶边界全等） | p4 p11 | `git revert <p16-sha>`；验证按「统一回滚验证谓词」：`motor-metrics` 已从 member 集合与 `Cargo.lock` 消失 + `cargo test -p motor-rt -p motor-sys -p motor-api-client -p motor-coordinator-domain --locked` 退 0 |
| p17 | 服务面（mgmt / obs 角色 + inference 路由表（api_surface）+ api clients + coordinator FT + motor-register） —— 逐批翻转 obs→mgmt，交付 user CLI | 见 §p17 细节（23 项基础集合、逐 id `P17_*` marker、构建前置与 `P17_ROLE_BIN`、五个具名 target 的 `-- --list`、四条契约腿三件套、按批 provenance 与新鲜度、role drill、wheel 精确成员、`fixtures/manifests/p17.json`、closing a/c）：批 A `ROLE=obs` + `MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1` + 角色行 provenance；批 B 同法 `mgmt`；`scripts/p17_gate.sh` 单一入口（`--batch a|b|final`；批 A 是一条产品路径与 `e168f15c` 逐字节相同的重放行（`source_head` = 重放树提交 `S`），批 B 与 `--final` 行在含 `0438f5b2` 的记录树上且 `snapshot_tree` 相同，批 A 行与记录树不同；`out/gate-p17.json` 只在 `--final` 后开始记录，按 §质量门 第 3 条 `first` → `final` 两次记录）；`wheel_gate`（`bin/motor-coordinator` 与 `bin/motor-register`） | p4 p12 p13 p15 p16 | 逐批：先 `MOTOR_RUNTIME_COORDINATOR_ROLE=python` 回 mgmt、再回 obs + 重启 daemon；验证回滚树 `--main` 谓词（p17 面消失 + `cargo check --workspace --locked` rc0 + 上游 crate 测试 rc0 + 仅既有 `tests/config tests/common` 的 python 四角色行 `actual=="python"`；obs/mgmt 契约三件套归 `p17-contract-python`，不得混入 revert 日志）；两批各落 `out/p17-rollback-seg{1,2}.attempt<N>.log`（真实 revert、逐 sha `revert_rc=0`），主谓词由 `scripts/p17_rollback.sh --main` 产出 `P17_ROLLBACK_MAIN=0` |
| p18 | 进程模型与二进制组装 —— 多进程拓扑、逐 worker REUSEPORT、role SHM writer、三阶段终止、infer 翻转 + daemon 接管 | 见 §p18 细节（两批；16 项基础集合与逐 id marker）：批 A = 5 个具名 target + crate 级 `orphan_ppid`（`P18_ORPHAN_LIST>=1`）+ infer ingress（整 crate 测试，不进 `P18_LIST`）+ infer 翻转；批 B = daemon 接管 + 四角色 provenance（A8.4 派生）+ standalone smoke（真实 200 / 无 Python coordinator / `P18_INFER_501` 登记）；`scripts/p18_gate.sh --batch a|b|final --check-batch-order`，`out/gate-p18.json` 只在 final 记录一次 | p17 | 启动级两段（s2）：批 A/批 B 各落 `out/p18-rollback-seg{1,2}.attempt<N>.log`（逐 sha `revert_rc=0`）+ 主谓词 `out/p18-rollback-main.attempt<N>.log` 打印 `P18_ROLLBACK_MAIN=0` 并断言四角色行 `actual=="python"`（`MOTOR_RUNTIME_COORDINATOR=python` 且 `MOTOR_RUNTIME_COORDINATOR_ROLE=python`）；`rollback_verified_for == commits[-1]` |
| p19 | Deployer 主链与清单生成 —— deploy/docker/slurm、端口冲突、9 模板 YAML 逐字节、config_tool；接收 render.sh/instance_config 类资产 | 见 §p19 细节（批 1 已含 wheel 接线、`scripts/p19_gate.sh`、`scripts/p19_rollback.sh`、`tests/contract/deployer/`；17 项基础集合与逐 id `P19_*` marker 在彼处）：`--no-default-features`、5 具名 target（`manifest_golden`/`port_conflict`/`config_tool_golden`/`engine_golden`/`nodeport_allocator`）、`MOTOR_RUNTIME_DEPLOYER=rust MOTOR_RUNTIME_STRICT=1` + provenance、`wheel_gate`（wheel 精确成员 `motor/deployer/bin/motor-deploy`，与 `build.sh`/`setup.py`/`capabilities/wheel-expect.json` 同一提交）、`check_deps_dag.sh --stage features --current-phase p19`；单一门禁入口 `scripts/p19_gate.sh`（入库后） | p3 p4 | `MOTOR_RUNTIME_DEPLOYER=python`；按「统一回滚验证谓词」由 `scripts/p19_rollback.sh --drill` 在合成 base 上按 `commits[]` 逆序 revert（逐 sha `revert_rc=0`）、断言 `motor-deployer` 不在 member/`Cargo.lock` 且 `cargo check --workspace --locked` rc0、上游 crate `cargo test --locked` rc0，并在**同一**日志 `out/p19-rollback-drill.attempt<N>.log@sha256:<hex>` 打印 `P19_ROLLBACK_MAIN=0`；python 参考态腿 = §p19 步骤 9 的三件套 + `components["deployer"].actual=="python"` |
| p20 | Deployer 工具与 Pod 钩子 —— probe/prestop 退出码矩阵、startup/boot、roles 脚本切换、长尾工具 | 批 A：`cargo test -p motor-deployer --features tools`；`bin/motor-probe --check-exit-matrix`；`bin/motor-prestop --check-exit-matrix`；`pod_hooks`；启动路径资产清单（路径/处置/owner，判据见 §p20 细节）；ConfigMap `.py` 集合 == A17 豁免集合（集合相等）；`roles/**` + `yaml_template` 0 处直连 `python -m motor.*`（仅 `scripts/motor-run` 可 emit）；probe/prestop/deployer provenance；`kv_conductor.sh` 切到 `/usr/local/bin/motor-kv-conductor`；**wheel 精确成员** `motor/deployer/bin/{motor-probe,motor-prestop,motor-tools}`（与 `build.sh`/`setup.py`/`capabilities/wheel-expect.json` 同一提交，`wheel_gate` rc0）。批 B（收口记录）：`cargo test -p motor-deployer --features tools --test log_collect --test patch_apply`（`scope-residual` 豁免腿）或 `--features tools,kafka --test ccae_reporter`（否则腿；分支由 §p20 细节 按 matrix 运行时决定）；`check_deps_dag.sh --stage features --current-phase p20` | p3 p4 p19（第 21 轮补 p19：门禁测试的 `motor-deployer` 由 p19 交付；同 W5，不改 Wave） | `MOTOR_RUNTIME_DEPLOYER=python`（probe/prestop 走 Python）；验证退出码矩阵与夹具一致 |
| p21 | 全链路双栈对拍 + 性能门 + 硬件门 —— 唯一授权门；provenance/对拍/性能/硬件门（deferred 感知）/not-proven/汇总 | 见 §p21 细节：单一门禁脚本 `tools/deploy/p21_gate.sh`，返回 **0=PASS 或 DEFERRED / 1=FAIL 或 INVALID / 3=BLOCKED（缺 probe）/ 2=用法或工具错误**；provenance all-rust（含角色行）、conformance 四零 + 干净检出 parity、A12.10b 差分、`verify_no_python_process.sh ... --require-motor-binary`、`perf-summary.json` 双阈值（以上**不可 deferred**）、硬件 6 状态（A33）与 `out/blocked-hardware.json` 输入寄存器、not-proven 聚合不变量（`--p21-status PASS` 时 open `local`/`phase`/`hardware` 全为 0，`deferred` 不计 open）、`write_gate_summary.sh` all-green（仅 PASS 分支，且读取 not-proven 聚合）；真机吞吐登记 `status=deferred` | p7 p10 p18 p19 p20 | 按 `commits[]` 逆序 revert（含路由交付提交；保留 `out/*.json` 证据）；验证 `git status --porcelain` 无产品代码残留 + `cargo check --workspace --locked` rc0 + 路由探针回到 pre-p21（501），并 `record_phase_gate.sh --phase p21 --rollback-rc 0` |
| p22 | Cutover：移除 Python 运行时 —— 删 Motor Python 与启动路径 `.py`（减 A17 显式豁免集），wheel 布局换代、Dockerfile 去源码化、产物与镜像收口 | 见 §p22 细节（单一入口 linux-gate；`BASE[p22]` 9 项 + 必需附加 `p22-rollback`）：正控制先行；`p22-*` 本地必跑断言（venv 装 wheel、`import motor` 失败、`sys.path` 干净、wheel 0 `.py`、`find_packages()==[]`、venv/bin ELF 无 libpython、`wheel-expect-p22`、`check_dockerfiles.py`、删除集合、`--require-motor-binary`、ETCD 反读）；`cutover_gate.sh` 默认无镜像即可 rc0，`--image` 可选；镜像内断言与 tag 回退 RTO 记 `deferred`（**docker 缺失不 blocked**） | p21 | 本地回滚腿 = 按 `commits[]` 逆序 `git revert`（含 `4c577976` 与删除提交）→ `bash build.sh` → 干净 venv 装旧 wheel → `import motor` 成功且 `motor-*` 不存在；`tools/deploy/cutover_gate.sh --rollback-local --from-sha <每个 p22 提交> --out out/p22-rollback-local.attempt<N>.log` 逐 sha `REVERT_OK <sha> revert_rc=0` 并含 `P22_ROLLBACK_MAIN=0`；镜像 tag 回退腿 = `deferred`（同一 not-proven 条目）；旧镜像 readiness/chat 断言同属 deferred |

### 交付脚本与 owner（本方案引用的、当前尚不存在的脚本）

> 规则：**缺失脚本一律先交付、后作为门禁**；交付项的 phase 即 owner。禁止在任何 phase 门禁里引用未登记的脚本。
> **同一能力只允许一个门禁入口路径**；其余路径必须是显式登记为 forwarder 的别名，且不得出现在门禁命令里。
> **gate wrapper 位置（第 35 轮）**：phase 门禁的包装脚本必须是该 phase 在交付表登记的单一入口（p0–p20 = `scripts/pN_gate.sh`，
> p21/p22 = `tools/deploy/{p21_gate,cutover_gate}.sh`；版本化、带 `--selftest`，不得为同一 phase 再登记第二个入口）；
> **禁止**把门禁入口留在 `out/`（`out/` 只放日志与 JSON 证据，**也不承载证据复跑命令**；`*.log` 被 `.gitignore`
> 忽略时需 `git add -f`）。gate 记录里的 host 证据 `command` 必须指向已入库的 `scripts/**` 入口（或本表登记的交付项）。
> 已交付 phase 的 `out/r3x-*gate*.sh` 在 fix-up 中迁移为 `scripts/pN_gate.sh`（p6/p7 = 新增 `scripts/p6_gate.sh`/
> `scripts/p7_gate.sh` 并入库；`out/r32-p6-gate.sh` 现为未跟踪，属缺陷）；新 phase 直接以 `scripts/pN_gate.sh` 起步。
> 未登记的 `out/*gate*.sh` 不得作为 `rerun_predicate` 的唯一入口。
> **登记反向机检（R40-9，第 40 轮）**：树内存在的每个 `scripts/pN_gate.sh`、以及 PLAN/roadmap 门禁命令引用的每个
> `scripts/pN_gate.sh`，都必须出现在本表（owner 与用途非空）。`scripts/check_plan_roadmap_sync.sh` 增加
> `gate_script_registration_errors()` 与反例（树内新增未登记 `scripts/p99_gate.sh` → FAIL）；owner = p0 批 2 fix-up。

| 脚本 | owner phase | 用途 | 首次作为门禁 |
|---|---|---|---|
| `scripts/check_plan_roadmap_sync.sh` | p0 | A40 权威源/同步机检（锚点 token 双向 + 命令块路径存在性 + 断言集合 + 约束单元格 A 引用 + Depends 列 + 禁词（含 `文件上限`/bash 块 `jq`）） | p0 G10 |
| `scripts/check_progress_schema.sh` | p0 | PROGRESS 列/状态枚举/禁自由文本/Next↔not-proven 一致性 | p0 G11 |
| `scripts/check_pytest_baseline.py` | p0 | **唯一权威实现**：按平台基线的 new failures == 0 + 总量/collection error/commit 绑定 + `--meta` 新鲜度断言 + `--scope` 作用域模式（第 28 轮） | p0 G6 |
| `tools/parity/check_pytest_baseline.py` | p0 | **forwarder**（兼容别名；契约由 `scripts/` 拥有；不得作为门禁入口） | 不作为门禁 |
| `scripts/record_phase_gate.sh` | p0 | 写 `out/gate-pN.json`（gate_rc/rollback_rc/env/evidence/artifacts/commits）+ `--failure-artifact` + `snapshot ⊇ commits` 断言 + `env:` 证据校验 | p0 收尾 |
| `scripts/record_run_terminal.sh` | p0（批 3） | 写 `out/run-terminal.json` + `--record-history`/`--backfill`/`--clear-terminal`；只对 `T` 求 hash、`T` 空拒绝终止 | run 终止时 / 每轮轮首 |
| `scripts/write_gate_summary.sh` | p0 | 聚合 `out/gate-p*.json` → `out/gate-summary.json`；all_green 读 not-proven 聚合 | p21 |
| `scripts/check_pytest_diff.py` | p0（批 3） | A12.10b 全量差分（nodeid + 失败指纹 + skip 集合），唯一差分入口；`--reference-meta` | p1 / p21 |
| `scripts/check_manifest_append_only.py` | p0（批 2） | `fixtures/manifests/pN.json` 纯追加判定 + `--phase`/`--at`/`--history` | p1 / p21 |
| `scripts/check_deps_dag.sh`（七档 + `--allow-empty-python` + `--selftest`） | p0 | 七档 DAG + 到期 audit + 注册期可行性不变量 + 反例自检 | p2/p7/p9/p19/p20/p22 |
| `scripts/p0_pytest_gate.sh` | p0 | pytest 基线门包装（venv 注入 + `run_tests.sh --junitxml/--meta` + `check_pytest_baseline.py` + `check_skips.py`）；p0 gate 的唯一 pytest 入口 | p0 收尾 |
| `scripts/p0_host_checks.sh` | p0（fix-up） | p0 host 证据的复跑入口（从 `out/r44-p0-host.sh` 迁入；G1/G4/G5/G7/G8 的 host 检查）；`out/` 不再承载复跑命令 | p0 重记 |
| `scripts/p5_gate.sh` | p5 | §Phases p5 命令的**单一包装**（强制重建 cdylib/wheel + 具名 test + `shm_cross_read` + 纯度模板 + docs grep）；**不得新增断言** | p5 |
| `scripts/p6_gate.sh` | p6（fix-up） | §Phases p6 命令的单一包装（当前入口为未跟踪的 `out/r32-p6-gate.sh`） | p6 |
| `scripts/p7_gate.sh` | p7（fix-up） | §Phases p7 + §p7 细节 的单一包装（aux 构建 `--features aux`、wheel 内 ELF、契约三件套、provenance、p0-b6 关闭顺序）；`--selftest` | p7 |
| `scripts/p8_gate.sh` | p8 | §Phases p8 + §p8 细节 的单一包装（具名 target/`--list`、契约超集、`etcd_restore` 执行面、wheel 精确成员、provenance、fixture）；`--selftest` | p8 |
| `scripts/p9_gate.sh` | p9 | §Phases p9 + §p9 细节 的单一包装（k8s 具名 target/`--list`、watch 传输回放、运行时接线、契约三件套、主题 checker、provenance/env evidence、feature 收口顺序、closing a/c）；`--selftest` 含主题与 provenance 反例 | p9（第 40 轮 fix-up 重记） |
| `scripts/p10_gate.sh` | p10 | §Phases p10 + §p10 细节 的单一包装（四个具名 target/`--list`、契约三件套、provenance/env evidence、not-proven `--check`、双批回滚）；`--selftest`；**入库前不得出现在任何门禁命令里** | p10（首次） |
| `scripts/p11_gate.sh` | p11 | §Phases p11 + A20 三步纯度模板的单一包装（domain/conformance 具名 target、tree/直接边/负枚举、closing a/c）；`--selftest` | p11（第 40 轮 fix-up 重记） |
| `scripts/wheel_internal_bin.sh` | p7（fix-up） | 从 wheel 内提取指定成员 ELF 到临时目录并执行（`--wheel <path> --member <wheel 成员> -- <args>`）；用于 `motor-kv-shim` 的 wheel 内 `--print-argv`/`--version`，**禁止**用 `target/release` 冒充发布件 | p7 |
| `scripts/check_feature_gating.sh` | p0（批 2 fix-up） | `[[feature_gate]].gates_code` 的 `cfg` 门控机检（A39/质量门） | p7 起（首个 done feature） |
| `tests/contract/controller/` | p8 | p8 交付的 Controller 契约目录（**未来交付物路径**，供 A40 ④ 路径存在性登记；当前不存在） | p8 |
| `tests/contract/controller/ft/` | p9 | p9 交付的 Controller 故障证据契约目录（**未来交付物路径**） | p9 |
| `tests/contract/coordinator/router/` | p15 | p15 交付的 Coordinator 路由派发契约目录（**未来交付物路径**，供 A40 ④ 路径存在性登记；当前不存在） | p15 |
| `fixtures/p15/dispatch_replay.json` | p15 | p15 交付的外置回放语料（`dispatch_replay` golden；必须由 `fixtures/manifests/p15.json` 登记） | p15 |
| `fixtures/manifests/p15.json` | p15 | p15 夹具分片登记（`record.py --check` 与 `check_manifest_append_only.py --at <p15-base> --path fixtures/manifests/p15.json`） | p15 |
| `tests/contract/coordinator/obs/` | p17 | p17 批 A 交付的 Coordinator obs 角色契约目录（**未来交付物路径**，供 A40 ④ 登记） | p17 |
| `tests/contract/coordinator/mgmt/` | p17 | p17 批 B 交付的 Coordinator mgmt 角色契约目录（**未来交付物路径**，供 A40 ④ 登记） | p17 |
| `scripts/p4_etcd_interop.sh`（+ `scripts/p4_etcd_interop_peer.py`） | p4 | 实机 etcd 双方向互读与 lease/lock：`--direction {rust-to-python,python-to-rust,lease-lock}` + `--selftest`；p21 复用 | p4 |
| `scripts/p4_contract_gate.sh` | p4 | **forwarder**（p4 批 B 契约腿的兼容入口；契约与命令由 §p4 细节 拥有，不得作为门禁入口） | 不作为门禁 |
| `scripts/motor-run` | p1 | 启动路径分派器（component/role → python 入口或 Rust bin；只读 `capabilities/runtime-dispatch.json`） | p6/p8/p17/p18 |
| `capabilities/runtime-dispatch.json` | p1 | 唯一映射源（schema 见 A8），p1 一次冻结 | p6/p8/p17/p18 |
| `scripts/assert_runtime_matrix.sh` | p1 | provenance 全量矩阵断言（组件 + 角色行） | p21 |
| p2 golden 生成器（`fixtures/manifests/p2.json.cmd` 指向的脚本） | p2（fix-up） | 从冻结 Python 生成 `fixtures/p2/golden.json`；必须入库 | 不作为门禁 |
| `scripts/zmq_interop.sh`（+ `scripts/p12_zmq_interop_peer.py`） | p12 | ZMQ 双向（py-to-rs / rs-to-py）逐字节、每 `request_type` ≥2 帧、`--out out/zmq_interop.json`；`--selftest` 正/负控制 | p12 |
| `scripts/gen_p12_frames.py` | p12 | dev-only 期望值生成器（`fixtures/p12/frames.json`）；必须入库、只读冻结语料、不得被门禁调用（A10） | 不作为门禁 |
| `scripts/gen_p12_metrics_golden.py` | p12 | dev-only 期望值生成器（`fixtures/p12/metrics-golden.json`：`agent_hint_metrics`/`dp_stats`/`kv_usage`/`scheduler_metrics` 数值）；必须入库、只读冻结语料、不得被门禁调用（A10） | 不作为门禁 |
| `fixtures/p12/metrics-golden.json` | p12 | 批 2 数值 golden（**未来交付物路径**，由 `scripts/gen_p12_metrics_golden.py` 生成并经 `fixtures/manifests/p12.json` 纯追加登记） | 批 2 门禁 |
| `scripts/gen_p12_batch2_goldens.py` | p12 | dev-only 期望值生成器（`fixtures/p12/{session_affinity,agent_hint_metrics,kv_usage,dp_stats,agent_hint_lifecycle}_golden.json` 五份附加语料）；必须入库、只读冻结语料、**不得被门禁调用**（A10）；不新增 acceptance id | 不作为门禁 |
| `fixtures/p12/*_golden.json`（上述 5 份） | p12 | 批 2 **附加语料**（已由 `fixtures/manifests/p12.json` 以 `conformance-golden` 纯追加登记，`min_corpus.conformance-golden=7`）；不新增 acceptance id | 批 2 附加 |
| `scripts/p12_rollback.sh` | p12 | p12 回滚主谓词生产者：`--segment {1,2}` 产出规范名 revert 日志（`REVERT_OK`/`revert_rc=0`），`--main` 在统一谓词 (a)(b)(c) 全 rc0 后打印 `P12_ROLLBACK_MAIN=0`；`--selftest` | p12 |
| `scripts/check_frozen_refs.sh` | p12 | 冻结 Python 参考目录 sha256 清单核查（`--path <dir> --expect <file>`；缺参/清单不存在 = rc2）；p12 起作为门禁 | p12 |
| `scripts/p12_gate.sh` | p12 | §Phases p12 + §p12 细节 的单一包装（批 1+批 2 具名 target/`--list`、默认 feature `--lib`、interop JSON 断言、frozen refs、features、feature-gating、三条负控与 `P12_*` marker、fixture append-only 与基线祖先断言、closing a/c、`--selftest`）；**入库后**才可作为门禁入口 | p12（首次） |
| `scripts/p13_gate.sh` | p13 | §Phases p13 + §p13 细节 的单一包装（五个具名 target 各 `-- --list` ≥1、`cargo test -p motor-scheduler --locked`、`p13-*` marker、closing a/c、`--rollback`、`--selftest`）；**入库后**才可作为门禁入口；当前缺失 ⇒ p13 记 `gate-invalid: evidence gate-wrapper; closing artifact` 并重记 | p13（第 55 轮 fix-up 重记） |
| `scripts/p14_gate.sh` | p14 | §Phases p14 + §p14 细节 的单一包装（9 个具名 target 的 `--list` 与执行、`P14_*` marker、fixture 纯追加、冻结负控 rc=86、A3 负枚举、closing a/c、`--selftest`）；**入库前不得出现在任何门禁命令里** | p14（首次） |
| `scripts/p14_rollback.sh` | p14 | p14 回滚主谓词生产者：`--segment {1,2}` 产出规范名 revert 日志（`REVERT_OK`/`revert_rc=0`），`--main` 在统一谓词 (a)(b)(c) 全 rc0 后打印 `P14_ROLLBACK_MAIN=0`；`--selftest` | p14 |
| `scripts/p15_gate.sh` | p15 | §Phases p15 的单一包装（具名 target/`--list`、契约腿、closing a/c、`--selftest`）；**入库后**才可作为门禁入口 | p15（首次） |
| `scripts/p15_rollback.sh` | p15 | p15 回滚主谓词生产者（第 73 轮补）：`--segment {1,2}` 产出规范名 revert 日志（`revert_rc=0`），`--main` 在回滚树断言 p15 面已消失（5 个具名 target 不在 `cargo metadata --no-deps`；`crates/motor-router/src/lib.rs` 无 `pub mod dispatch`/`pub mod strategies`；`src/{dispatch,dispatch_session,metaserver,rescheduler}.rs` 与 `src/strategies/` 不存在）、`cargo check --workspace --locked` rc0、`cargo test -p motor-router --locked` 跑 p14 既有 target rc0 后打印 `P15_ROLLBACK_MAIN=0`（p15 不新增 crate，统一谓词 (b) 不适用）；`--selftest` | p15 |
| `scripts/p16_gate.sh` | p16（fix-up） | §Phases p16 的单一包装（`prometheus_text`/`labels`、closing a/c、`--selftest`）；第 67 轮按 `gate-invalid: evidence gate-wrapper` 恢复并重记；`--selftest` 必须由 `acceptance_selftest.sh` 执行 | p16（第 67 轮重记） |
| `scripts/p16_rollback.sh` | p16 | p16 回滚主谓词生产者；回滚提交集必须**显式钉住 sha 列表**，禁止按“路径被删除”的历史形态推导 | p16 |
| `scripts/p17_gate.sh` | p17 | §Phases p17 + §p17 细节 的单一包装（模式 `--batch a` / `--batch b` / `--final`；两批角色矩阵、构建前置与 `P17_ROLE_BIN`、五个具名 target 的 `--list`（`--final` 重列全部 5 项）与执行、四条契约腿三件套（python 两条腿分名 marker）、provenance 新鲜度、role drill、wheel 构建与成员、批序断言、closing a/c、`--selftest`）；**入库后**才可作为门禁入口 | p17（首次） |
| `scripts/p17_rollback.sh` | p17 | p17 回滚主谓词生产者：`--segment {1,2}` 按显式钉住的 sha 列表在合成 base 上真实 `git revert` 并打印 `REVERT_OK <sha> revert_rc=0`；`--main` 在**两段都 revert 后**的树上断言 p17 面消失、`cargo check --workspace --locked` 与上游 crate 测试 rc0，并只用既有 `tests/config tests/common` 跑 python 四角色行后打印 `P17_ROLLBACK_MAIN=0`（不恢复 p17 契约目录）；`--selftest` | p17 |
| `bin/motor-coordinator`（`motor-coordinator-api` 的 bin target，精确名） | p17 | 角色二进制（obs/mgmt；`--role infer` 的服务与翻转归 p18）；wheel 精确成员 `motor/coordinator/bin/motor-coordinator`，`build.sh`/`setup.py`/`capabilities/wheel-expect.json` 同一提交；p18 接管 daemon 时不得产生第二个同名 bin target | p17 |
| `bin/motor-register`（用户 CLI，原 `python -m motor.coordinator.register`） | p17 | 15 个参数/默认值/`set|add|del|list` 请求体与冻结 Python 逐字段一致；wheel 精确成员 `motor/coordinator/bin/motor-register` 同一提交登记 | p17 |
| `fixtures/p17/api_surface.json` | p17 | **per-app 期望源**（6 个 app 的 `routes`/`framework_routes` 反射）；append-only 登记，**不得删除或改写**；p1 的 25 条业务路由为其并集子集（机检见 §p17 细节） | p17 |
| `scripts/gen_p17_api_surface.py` | p17 | dev-only 期望生成器（从冻结 Python 参考反射 `fixtures/p17/api_surface.json`）；必须入库、**不得被门禁调用**；`fixtures/manifests/p17.json.cmd` 指向它 | 不作为门禁 |
| `scripts/gen_p17_fixtures.sh` | p17 | p17 夹具生成/复核编排（api_surface + register_cli）；只读冻结参考，**不得被门禁调用** | 不作为门禁 |
| `fixtures/p17/register_cli.json` | p17 | `register_cli` 的冻结期望（15 参数/默认值/四种动作请求体；来自冻结 Python），由 `scripts/gen_p17_register_fixtures.py` 生成 | p17 |
| `fixtures/manifests/p17.json` | p17 | p17 夹具分片登记（`git_commit`/`cmd`/`sha256`/`provenance`；`record.py --check`、`check_manifest_append_only.py --at 18180b7859497b62ca330b519c918b158d53b8d7` 与 `--history` 双机检） | p17 |
| `scripts/p18_gate.sh` | p18 | §p18 细节 的单一包装（`--batch a|b|final`、`--check-batch-order`、5 具名 target/`--list`、infer ingress 整 crate、`P18_ORPHAN_LIST`、fixtures 纯追加、standalone smoke 全 env、四角色 provenance、closing a/c、`--selftest`）；**入库后**才可作为门禁入口 | p18（首次） |
| `scripts/p18_smoke.sh` | p18 | §p18 batch B standalone smoke 的执行体（夹具投影 config + fake engine/scheduler、真实 200、无 Python coordinator、`P18_SMOKE_ROLES/PIDS/ROUTES`、`P18_INFER_501` 探测）；由 `scripts/p18_gate.sh --batch b` 调用 | p18（批 B） |
| `crates/motor-coordinator-api/examples/p18_fake_scheduler.rs` | p18 | smoke 的 fake scheduler 载体（`p18_smoke.sh` 引用）；进 p18 `commits[]`，不得移出交付表 | 不作为门禁 |
| `scripts/p19_gate.sh` | p19 | §Phases p19 + §p19 细节 的单一包装（5 具名 target/`--list`（含 `engine_golden`/`nodeport_allocator`）、按 target 分列的 golden、构建前置（`P19_STEP_RC build=0`）、契约三件套、provenance 双集合、wheel 成员、fixtures 纯追加、closing a/c、`--drill`、`--selftest`）；**入库后**才可作为门禁入口 | p19（首次） |
| `scripts/p19_rollback.sh` | p19 | p19 回滚主谓词生产者（第 73 轮定稿）：`--drill` 在合成 base 上按 `commits[]` 逆序 revert，逐 sha 打印 `REVERT_OK <sha> revert_rc=0`，跑统一谓词 (b)(c)，并在**同一个** `out/p19-rollback-drill.attempt<N>.log` 打印 `P19_ROLLBACK_MAIN=0`（p19 唯一回滚形态：`rollback_log` 绑该日志，s1 覆盖全部 `commits[]`；`--segment {1,2}` 只作附加 evidence）；`--selftest` 含“只有 MAIN 行”“只有 revert 行”两反例 | p19 |
| `scripts/p20_gate.sh` | p20 | §Phases p20 的单一包装（批 A/批 B 门禁、退出码矩阵、closing a/c、`--selftest`）；**入库后**才可作为门禁入口 | p20（首次） |
| `scripts/p21_rollback.sh` | p21 | p21 回滚主谓词生产者：`--main` 在合成 base 上按 `commits[]` 逆序 revert、从 p21 树复制探针后断言 pre-p21 501、逐 sha 打印 `REVERT_OK <sha> revert_rc=0` 与 `P21_ROLLBACK_MAIN=0`；`--selftest` 含“只有 MAIN 行”反例 | p21（首次） |
| `tests/contract/deployer/` | p19 | p19 交付的 Deployer 契约目录（**未来交付物路径**，供 A40 ④ 路径存在性登记；当前不存在） | p19 |
| `scripts/gen_p14_fixtures.py` | p14 | dev-only 期望值生成器（`fixtures/p14/*.json`：批 1 三份 + 批 2 四份）；必须入库、只读冻结语料、**不得被门禁调用**（A10）；`fixtures/manifests/p14.json.cmd` 必须指向它 | 不作为门禁 |
| `fixtures/p14/{derender_stream,render_normalization,render_tokenization,token_only}.json` | p14 | 批 2 golden（**未来交付物路径**，由 `scripts/gen_p14_fixtures.py` 生成并 `fixtures/manifests/p14.json` 纯追加登记；最小语料见 §p14 细节） | 批 2 门禁 |
| `scripts/check_purity.sh` | p21 | A20 三步纯度模板的 helper 化（p21 重构；当前不存在，作为未来交付物登记） | 不作为门禁 |
| `scripts/role_supervision_drill.sh` | p17 | 角色级监督/回滚演练 | p17 |
| `bin/motor-probe` / `bin/motor-prestop` 的 `--check-exit-matrix` | p20 | 退出码矩阵 | p20 |
| `tools/deploy/run_smoke_suite.sh`（改写；A33 **六状态**状态机与真实 case 均归 p21 首批） | p21 | 硬件套组 6 状态 + `--blocked-hardware` 只读归一化 + `raw_status`/`deferred_cases[]`/`counts.deferred`/`warnings[]` + `--selftest`（基础序列 `0/0/3/3/1/1` + 4 反例） | p21 |
| `tools/deploy/p21_probes.py`（新增） | p21 | 生成/校验 `out/blocked-hardware.json`（schema、decision 可解析、probe_artifact 可达） | p21 |
| `tools/bench/summarize.sh` | p21 | py/rs 原始结果 → `out/perf-summary.json` | p21 |
| `tools/deploy/p21_gate.sh`（**新增**；p21 首批交付，交付前不得记录 gate） | p21 | p21 单一门禁（0 PASS/DEFERRED、1 FAIL/INVALID、3 BLOCKED、2 用法/工具）+ `--selftest` 由 `acceptance_selftest.sh` 调用 | p21 |
| `scripts/p21_route_probe.sh` | p21 | 关闭 `p18-b1..b7` 的路由探针（逐 method:path 断言非 501 且与冻结 Python 逐字节相等，打印 `P21_ROUTE_COMMITMENTS=7/7`）；生产 `out/p21-routes.json` 作为关闭证据（gate 侧另断言分母常量 `P21_ROUTE_COUNT=7` 与 `P21_ROUTES_SHA256`） | p21（首次） |
| `tools/deploy/cutover_smoke.sh` / `rollback_drill.sh` | p22 | 终态冒烟（含 `motor-kv-conductor`）/ 回滚演练；无 docker 时整体 deferred | p22（image 可用时） |
| `tools/deploy/cutover_gate.sh`（**新增**） | p22 | 两态：`--local-only` 无镜像完成本地断言（`image_checks:"deferred"`）；`--image` 可选追加 | p22 |
| `tools/deploy/check_dockerfiles.py`（新增） | p22 | Dockerfile 静态门（禁 clone/build/COPY 源码/`pip install -e`；全集−例外==runtime-images.txt；`--selftest` 3 fixture） | p22 |
| `tools/deploy/check_wheel_layout_p22.py`（新增） | p22 | `find_packages()==[]`（AST）+ `wheel-expect-p22` 成员集合相等断言 | p22 |
| `scripts/p22_etcd_readback.sh`（新增） | p22 | linux-gate 单节点 etcd 反读（本地必跑腿） | p22 |
| `scripts/p22_etcd_peer.py`（新增） | p22 | 由 `scripts/p22_etcd_readback.sh` 调用的纯 Python etcd 读端（**不得 import motor**；与 fixture 的 checksum/data/version/timestamp 比对） | p22 |
| `tools/deploy/p22_local_smoke.sh`（新增） | p22 | 启动 wheel 内 ELF 的本地 standalone smoke，供 `verify_no_python_process --require-motor-binary` 使用 | p22 |
| `capabilities/runtime-images.txt`（新增） | p22 | 发布镜像路径显式枚举（当前枚举 36 条，**仅描述、不是冻结分母**；契约是 p22 的集合相等断言；master dev image 不在其中） | p22 |
| `capabilities/wheel-expect-p22.json`（**新增**） | p22 | `.data/scripts/motor-*`（`required_members` 即权威精确集合，10 条带版本字面；`cutover_gate.sh` 断言基名集合相等）+ `forbidden_member_prefixes:["motor/"]`（前缀拒绝由 `check_wheel_layout_p22.py` 实现）+ `forbidden_suffixes:[".py"]`；**不继承 p0 成员路径** | p22 |

> **p0 已交付**：`record_run_terminal.sh`（字段拆分 + DONE 谓词 + selftest）、`check_progress_schema.sh`（deferred 条目复用
> `write_not_proven.sh --check`）、`check_pytest_baseline.py --scope`、`wheel_gate.sh` 的精确成员/后缀匹配。
> **p21 首批交付（deferred 通道；p0 不追溯）**：`run_smoke_suite.sh` 的 A33 第 6 状态与 rc `0/0/3/3/1/1`、
> `write_not_proven.sh` 的 case 级 `DEFERRED` 接受（case 集合 6 值；`--p21-status` 仍 5 值）、`write_gate_summary.sh` 的
> `p21_hardware_overall`/`deferred_count` 与 PASS 分支 `hardware` 不变量、`tools/deploy/p21_probes.py`。
> 改 `HARNESS_FILES` 任一（含 `write_not_proven.sh`/`write_gate_summary.sh`/`run_smoke_suite.sh`；清单见 §p0 (v)）即按 §p0 (v) 重记 p0。

> **operator 资产（已存在，不属任何 phase 的交付物）**：`workflow/linux-gate.sh`（本地门禁执行面）
> 与 `workflow/round-gate.sh`（run 级收敛判据，不是 phase 证据）。owner = operator，不得计入 p0 交付与 A39 批数。

### §p0 细节（3 批；A39 上限内）

批 1 基座与基线（workspace/lock/toolchain、tag、夹具 LF、`fixtures/manifests/p0.json`、`parity/baseline/**`）；
批 2 尺子与 harness（七档 DAG、skip/pytest 基线、not-proven、gate 记录、schema、acceptance selftest）；
批 3 证据路径与结束验收（`rust_ci.sh`、wheel、干净检出 parity、p0 三包、`record_run_terminal.sh`、回滚演练）。

**现行判定**：规则本体见 `§Acceptance`（A12/A17/A33/A34）、`§质量门` 与 A9；本节只保留 p0 专属项：G1–G12、(v) 判定与 closing 固定 artifact（`out/p0-closing-*.attempt<N>.log`）。新增/放宽规则必须改 harness 并重记 p0。

#### p0 第 52 轮 fix-up（现行 harness 判定）
(v) **p0 gate 重记判定**：令 `LAST=$(git show HEAD:out/gate-p0.json | python -I -c 'import json,sys;print(json.load(sys.stdin)["commits"][-1])')`；
`git log "$LAST"..HEAD -- scripts/ tools/deploy/` 触及下列 16 项 `HARNESS_FILES` 任一（本清单是唯一枚举；`check_progress_schema.sh` 的 `HARNESS_FILES` 必须与之双向相等，多/少一项 ⇒ FAIL）：
`scripts/record_phase_gate.sh`/`scripts/acceptance_selftest.sh`/`scripts/check_progress_schema.sh`/`scripts/check_plan_roadmap_sync.sh`/`scripts/write_not_proven.sh`/`scripts/record_run_terminal.sh`/`scripts/p0_host_checks.sh`/`scripts/rust_ci.sh`/`scripts/write_gate_summary.sh`/`scripts/p12_gate.sh`/`scripts/p13_gate.sh`/`scripts/p14_gate.sh`/`scripts/p14_rollback.sh`/`scripts/p21_rollback.sh`/`tools/deploy/run_smoke_suite.sh`/`tools/deploy/p21_gate.sh` ⇒
p0 必须重记并重跑一段回滚（重记前 p0 行标 `gate-invalid: evidence harness; closing artifact`）。**p22 首批提交必须把 `scripts/verify_no_python_process.sh` 与 `scripts/check_deps_dag.sh` 加入 `HARNESS_FILES`**（同提交把 `check_progress_schema.sh` 扩为 18 项；在该提交落地前，本条 16 项枚举与其计数保持不变）。
**收口**：p0 行 `done` → `in_progress`（前缀 + 行内 `Next`）→ 看板 `Next` 点名 p0 → 重记 `out/gate-p0.json` 并重跑一段 `rollback_segments`
`{commits:[F], base:<F^>, log_artifact:"out/r58-p0-rollback-drill.attempt<N>.log@sha256:<hex>"}`（`F` = 最后一个触及 `scripts/` 的提交；段只承担 (a)）→ 前缀清除、状态回 `done`。
#### p0 第 57 轮 fix-up 与 G1–G12 门禁面
G1 三包精确（p0 快照）与 `Cargo.lock` 入库；G2 `rust_ci.sh`（含 `--require-wheel`）、`check_progress_schema.sh`、`acceptance_selftest.sh`、`check_deps_dag.sh`；
G3 `build.sh` + `wheel_gate.sh`（三层精确成员）；G4 `record.py --check`（工作区 + `git archive` 干净检出）与 `git status --porcelain -- fixtures/` 空；
G5 `python-reference` 是 tag 且 `rev-parse ^{commit}` == `MANIFEST.git_commit`；G6 pytest 基线 + `write_not_proven.sh --phase p0 --check`；G7 `git diff --exit-code HEAD -- Cargo.lock`；
G8 kv-conductor bin 改名（metadata + wheel 成员双层）；G10 `check_plan_roadmap_sync.sh`；G11 `check_progress_schema.sh`；
G9 harness 负控：`write_not_proven`/`write_gate_summary`/`record_phase_gate`/`record_run_terminal`/`check_deps_dag`/`check_plan_roadmap_sync`/`check_progress_schema`（`.sh`）与 `check_pytest_baseline`/`check_pytest_diff`/`check_manifest_append_only`（`.py`）逐个 `--selftest` rc0；
G12 `record_phase_gate.sh --phase p0`（3 批 + fix-up，host 与 linux-gate 双执行面），`acceptance[]` **恰为 G1–G12**；命令全文见 `scripts/rust_ci.sh`、`scripts/p0_host_checks.sh` 与 `out/gate-p0.json`。
B1/B2/B3 = 同 G2/G3/G6 的 linux-gate/host 执行面（`workflow/linux-gate.sh` + `--require-wheel` + 平台基线）。

### §p1 细节（含角色级 provenance 初始化）

p1 已 `done`（`out/gate-p1.json`）；完整命令见 roadmap Phase 1 与已记录 artifact。p1 门禁的可执行面由下列八类检查组成，
每类必须在 `out/gate-p1.json` 的 `acceptance[]` 有具名项（缺一 ⇒ 该 phase 的验收不完整）：
`p1-contract-suite`（python 全绿）、`p1-covered-zero-regression`（`tests/config tests/common tests/contract/` + `--junitxml`/`--meta` +
`check_pytest_baseline.py` + `check_skips.py`）、`p1-strict-modes`（`MOTOR_RUNTIME_COORDINATOR=rust` 的 STRICT 1/0 两态 +
`MOTOR_RUNTIME_COORDINATOR_ROLE=bogus` 非零）、`p1-role-invariant`（组件 rust + `ROLE=obs` 时 daemon 入口仍是 Python，
负断言不含 `motor-coordinator`）、`p1-cargo-dispatcher`（`dispatcher_contract` 等四个 `--test`）、`p1-dispatch-map`（文件 ↔
`--print-entry` 逐项相等）、`p1-http-parity`（`scripts/parity.sh --area http` 的 dump/check）、`p1-full-zero-regression`
（A12.10b 差分：`p1_only==[]`、`fingerprint_mismatch==[]`、`p1_only_skips==[]`、`p1_skip_stable is True`）。
### §p4 细节（批 B 验收可执行化）
p4 已 `done`；执行面 = `out/gate-p4.json` + `scripts/p4_etcd_interop.sh` + §Phases p4 行（p4 不在 `BASE`）。

### §p5 细节（证据绑定被测树 + 文档清理范围）
p5 已 `done`；唯一执行面 = `scripts/p5_gate.sh` + §Phases p5 行回滚谓词（p5 不在 `BASE`）。

### §p7 细节（aux 面进发布件 + 证据三件套 + 残余 not-proven）
p7 已 `done`；唯一执行面 = `scripts/p7_gate.sh`（`P7_DEFERRED_COUNT=2` + `--selftest`）+ §Phases p7 行回滚谓词；deferred 见 A34.3f。

### §p8 细节（p8 验收可执行化，仿 §p4 细节）

p8 已 `done`；唯一执行面 = `scripts/p8_gate.sh`（`etcd_restore` 在 linux-gate 真跑，3.5.17）+ §Phases p8 行回滚谓词。

**acceptance id 清单**：15 项基础集合与批 2 追加项见 `out/gate-p8.json` / `scripts/p8_gate.sh`（`p8-state-machine-matrix` … `p8-rollback`，不得删除）；`acceptance_selftest.sh --audit` 断言基础集合 ⊆ 已提交 gate。
**回滚**：`MOTOR_RUNTIME_CONTROLLER=python` + 重启；python 态契约三件套与 upstream 测试 rc0。

### §p9 细节（第 40 轮：watch 传输、运行时接线与门禁可执行化）


**acceptance id 基础集合（第 45 轮定稿：20 项，固定，不得删除；每个新增具名 target 追加 `p9-<target>`）**：
`p9-k8s-tests`/`p9-target-lists`/`p9-configmap-golden`/`p9-watch-replay`/`p9-fault-manager`/`p9-watch-transport`/
`p9-fault-runtime-wiring`/`p9-contract-rust`/`p9-contract-python`/`p9-contract-themes`/`p9-provenance-controller`/
`p9-provenance-python`/`p9-env-evidence`/`p9-features`/`p9-not-proven-check`/`p9-resolution-audit`/
`p9-deferred-not-proven`/`p9-gate-selftest`/`p9-rust-ci`/`p9-rollback`。


### §p10 细节（第 40 轮：策略层验收可执行化；默认 feature）


**acceptance id 基础集合（固定；每个新增具名 target 追加 `p10-<target>`）**：
`p10-strategy-matrix`/`p10-dp-scale-down-txn`/`p10-serving-overlay`/`p10-can-serve-convergence`/`p10-target-lists`/
`p10-contract-rust`/`p10-contract-python`/`p10-provenance-controller`/`p10-env-evidence`/`p10-not-proven-check`/
`p10-resolution-audit`/`p10-rollback`/`p10-rust-ci`/`p10-gate-selftest`/`p10-fixtures-manifest`
（第 45 轮：p10 的 `fixtures/manifests/p10.json` 已交付，故该项为**固定必选**，不再条件式）。
`acceptance_selftest.sh --audit` 断言基础集合 ⊆ 已提交 `HEAD:out/gate-p10.json` 的 `acceptance[].id`。


### §p12 细节（第 48 轮：调度运行时验收可执行化；两批 + 批 2 具名验收）


**acceptance id 基础集合（固定，不得删除；第 48 轮扩为 30 项；每个新增具名 target 追加 `p12-<target>`）**：
`p12-zmq-bindings`/`p12-msgpack-frames`/`p12-shm-binding`/`p12-instance-version-seq`/`p12-lib`/`p12-target-lists`/
`p12-zmq-interop`/`p12-frozen-refs`/`p12-features`/`p12-feature-gating`/`p12-fixtures-manifest`/`p12-not-proven-check`/
`p12-resolution-audit`/`p12-rollback`/`p12-rust-ci`/`p12-gate-selftest`/`p12-purity-tree`/`p12-feature-isolation`/
`p12-frozen-tracked`/`p12-lib-default`/`p12-domain-reuse`/`p12-metrics-golden`/`p12-session-affinity`/
`p12-agent-hint-lifecycle`/`p12-agent-hint-metrics`/`p12-dp-stats`/`p12-kv-usage`/`p12-scheduler-metrics`/
`p12-scheduler-client`/`p12-scheduler-server`。


### §p13 细节（第 55 轮：门禁入口补交与重记；单批）


**`BASE["p13"]`（12 项，固定，不得删除）**：`p13-policy-replay`/`p13-arbitration-replay`/`p13-affinity-scoring`/
   `p13-dynamic-bucket`/`p13-tokenizer-equivalence`/`p13-target-lists`/`p13-fixtures-manifest`/
   `p13-not-proven-check`/`p13-resolution-audit`/`p13-gate-selftest`/`p13-rust-ci`/`p13-rollback`。

### §p14 细节（第 55 轮：两批归属、19 项基础集合、单一门禁入口与逐 id marker）


**acceptance id 基础集合（19 项，固定，不得删除）**：
`p14-prefill-body-golden`/`p14-stream-transcript`/`p14-error-mapping`/`p14-obfuscation-negative`/
`p14-render-tokenization`/`p14-render-client`/`p14-derender-stream`/`p14-render-normalization`/`p14-token-only`/
`p14-a3-error-body-reuse`/`p14-target-lists`/`p14-fixtures-manifest`/`p14-features`/`p14-feature-gating`/
`p14-rust-ci`/`p14-gate-selftest`/`p14-not-proven-check`/`p14-resolution-audit`/`p14-rollback`。

### §p15 细节（第 70 轮新增：路由派发层，两批；14 项基础集合与逐 id marker）



**固定具名 target（5 个）**：`router_selection`/`coordination_mode`/`metaserver_callbacks`/`rescheduler_plans`/`dispatch_replay`；
每个 `-- --list` 计数 ≥1，marker `P15_LIST <target>=<count>`；集合不得多也不得少
（`dispatch_replay` 在 `motor-conformance` 上执行，计数取该 test target）。

**acceptance id 基础集合（14 项，固定，不得删除）**：
`p15-crate-tests`/`p15-router-selection`/`p15-coordination-mode`/`p15-metaserver-callbacks`/
`p15-rescheduler-plans`/`p15-dispatch-replay`/`p15-target-lists`/`p15-contract-python`/`p15-features`/
`p15-rust-ci`/`p15-gate-selftest`/`p15-not-proven-check`/`p15-resolution-audit`/`p15-rollback`。
`BASE["p15"]` 与本段**双向集合相等**；`acceptance_selftest.sh --audit` 断言 `BASE["p15"] ⊆ HEAD:out/gate-p15.json.acceptance[].id`。

**逐 id marker（记录侧与看板侧同一谓词；缺任一条 ⇒ 该 id 无效）**：`p15-crate-tests` = `P15_STEP_RC crate-tests=0`；
五个具名 target 各 `P15_STEP_RC <target>=0`（`<target>` 用下划线名）+ `P15_LIST <target>=<n>`；`p15-target-lists` = `P15_LIST`
集合恰为上述 5 项；`p15-contract-python` = `P15_STEP_RC contract-python=0` + `P15_CONTRACT_PY_BASELINE=ok` + `P15_CONTRACT_PY_SKIPS=ok`
（三件套：`MOTOR_RUNTIME_COORDINATOR=python bash tests/run_tests.sh tests/config tests/common tests/contract/coordinator/router/ --junitxml out/p15-contract-python.xml --meta out/p15-contract-python.meta.json`（**超集**，见 §Acceptance 第 35 轮）→
`check_pytest_baseline.py --scope` → `check_skips.py`）；`p15-features` = `P15_STEP_RC features=0`；
`p15-rust-ci` 走 §Acceptance·质量门 第 1–3 条（`AUDIT_SUMMARY phases=12`）；`p15-gate-selftest` = `P15_SELFTEST_RC=0`；
`p15-not-proven-check`/`p15-resolution-audit` = `P15_STEP_RC not-proven-check=0`/`resolution-audit=0`；`p15-rollback` = `P15_ROLLBACK_MAIN=0`（生产者 = `scripts/p15_rollback.sh --main`，判据见下面「回滚」段）。


**回滚（第 73 轮补生产者）**：`scripts/p15_rollback.sh` 为 p15 交付项并登记交付表。`--segment {1,2}` 两批各落
`out/p15-rollback-seg{1,2}.attempt<N>.log`（各含 `revert_rc=0`），gate 记 `rollback_segments[]` 每段绑自己的 artifact，
`rollback_verified_for == commits[-1]`；`--main` 在回滚树（两段均 revert 后）断言 p15 面已消失（5 个具名 target 不在 `cargo metadata --no-deps`；`lib.rs` 无 `pub mod dispatch`/`pub mod strategies`；`src/{dispatch,dispatch_session,metaserver,rescheduler}.rs` 与 `src/strategies/` 不存在）、`cargo check --workspace --locked` rc0、`cargo test -p motor-router --locked` 跑 p14 既有 target rc0，并打印 `P15_ROLLBACK_MAIN=0`（**p15 不新增 crate，统一谓词 (b) 不适用**，同 §p5 先例；`--selftest` 加“crate 仍在 member/`Cargo.lock` 但 p15 target 消失 ⇒ 必须接受”的合法反例）；
`rollback_verified=true` 绑该主谓词日志（不绑 python 回滚态）。**每段 `base` 必须取被 revert 提交的父提交**（`git rev-parse <sha>^`），**禁止** `base == 被 revert 的 sha`，
比较前 `base` 与 `commits` 归一化为完整 40-hex（A9）。p15 已 `final`；p15 重新 `done` 前 p17 不得记录 gate 或提交新批次。

**p15/p17/p18/p20 的硬前置（第 70 轮；第 73 轮补 p15；第 81 轮改为 HEAD+provenance）**：记录时 **HEAD 必须含**
`§pN 细节 + BASE[pN] + PHASE_BASE[pN] + PHASE_MARKERS[pN]`；四项**允许早于** `out/gate-pN.json` 落地，但必须出现在该 gate
provenance 的先行提交（`commits[]` 或 `rollback_extra_commits[]`）中，否则该 gate 记录无效。由 `record_phase_gate.sh`
在**记录前**断言（`phase ∈ {p15,p17,p18,p20}` 且任一缺失 ⇒ rc≠0；`PHASE_MARKERS[pN]` 每个 id 至少一条行首 regex，
空数组视为缺失），并配反例：“先落 BASE/markers、后记录 gate”必须被**接受**，“HEAD 缺失”必须被**拒绝**。
`gate-wrapper` 仍只承担 wrapper 存在性与 `--selftest` 接入，不得宣称它检查 `BASE`/marker。

### §p17 细节（角色级翻转、两批、23 项基础集合与逐 id marker）
**批序**：批 A（obs）契约绿 + role drill 绿是批 B（mgmt）的进入条件，不得并行；`--role infer` 的翻转归 p18。


**交付 crate 与二进制归属（R78-4）**：p17 交付 crate `motor-coordinator-api`，bin target **精确名 `motor-coordinator`**
（不是 `motor_coordinator`）；`motor-register` 为用户 CLI（`bin/motor-register`）。wheel 精确成员
`motor/coordinator/bin/motor-coordinator` 与 `motor/coordinator/bin/motor-register` 必须在**同一提交**写入
`capabilities/wheel-expect.json.required_members`、`setup.py` 与 `build.sh`。`capabilities/deps-allowlist.toml` 的
`[packages."motor-coordinator-api"].phase` 必须为 `p17`。p18 接管 daemon 时**不得**再产生同名 bin target。

#### p17 具名 target 与 23 项基础集合
**固定具名 target（5 个）**：`api_surface`/`readiness`/`middleware`/`precision_sampling`/`register_cli`；
每个 `cargo test -p motor-coordinator-api --test <t> --locked -- --list` 计数 ≥1，marker `P17_LIST <target>=<n>`；
`P17_LIST` 集合**恰为这 5 项**，由 **`--final` artifact** 承担（批 A 列 3 项、批 B 列 2 项，均不参与 `p17-target-lists`）；

**acceptance id 基础集合（23 项，固定，不得删除）**：
`p17-crate-tests`/`p17-role-bin`/`p17-api-surface`/`p17-readiness`/`p17-middleware`/
`p17-precision-sampling`/`p17-register-cli`/`p17-target-lists`/`p17-fixtures-manifest`/
`p17-contract-obs`/`p17-contract-mgmt`/`p17-contract-python`/`p17-provenance-batch-a`/
`p17-provenance-batch-b`/`p17-role-supervision-drill`/`p17-wheel`/`p17-wheel-member`/
`p17-features`/`p17-rust-ci`/`p17-gate-selftest`/`p17-not-proven-check`/`p17-resolution-audit`/
`p17-rollback`。
`BASE["p17"]` 与本段**双向集合相等**（`acceptance_base_errors()`）；`BASE_ID_COUNTS["p17"] = 23`；
`acceptance_selftest.sh --audit` 断言 `BASE["p17"] ⊆ HEAD:out/gate-p17.json.acceptance[].id`。

**逐 id marker（记录侧与看板侧同一谓词；缺任一条 ⇒ 该 id 无效）**：
`p17-crate-tests` = `P17_STEP_RC crate-tests=0`；`p17-role-bin` = `P17_STEP_RC build=0` +
`P17_ROLE_BIN=<path>` + `P17_ROLE_BIN_FRESH=1`（构建前删除目标二进制，或断言其 mtime ≥ `GATE_START_EPOCH`）；五个具名 target 各 `P17_STEP_RC <target>=0` + `P17_LIST <target>=<n>`；
`p17-target-lists` = `--final` artifact 内 `P17_LIST` 集合恰为上述 5 项；`p17-fixtures-manifest` =
`P17_MANIFEST_BASELINE=18180b7859497b62ca330b519c918b158d53b8d7`（字面常量 = `PHASE_BASE["p17"]` =
pre-p17 起点，即 `e8c06400` 的父提交；**不随批 A 产品 tip 改变**；必须逐字回显）+ `P17_MANIFEST_MODE ∈ {first,refresh}`
（**夹具路径语义，不是记录次数**：`first` = 本分片首建；`refresh` = 真实再生成且在 `decisions/` 记分片 sha 变化。
first→final 两次记录复用同一 artifact 时**两次都是 `first`**；MODE 由 `decisions/` 声明驱动，不得由
`out/gate-p17.json` 是否存在推导）+
`P17_MIN_CORPUS_OK=1`（逐 kind 等式：每个 key == 该分片同 `kind` 的条目数，同 §p19）+
`P17_STEP_RC manifest-append-only=0` + `P17_STEP_RC manifest-history=0` +
`P17_MANIFEST_APPENDED=<n>`（n ≥1）；
`p17-contract-obs` = `P17_STEP_RC contract-obs=0` + `P17_CONTRACT_OBS_SUPERSET=ok` +
`P17_CONTRACT_OBS_BASELINE=ok` + `P17_CONTRACT_OBS_SKIPS=ok`（契约腿目录 `tests/contract/coordinator/obs/`）；
`p17-contract-mgmt` 同形（契约腿目录 `tests/contract/coordinator/mgmt/`）；
`p17-contract-python` = `P17_STEP_RC contract-python-obs=0` + `P17_CONTRACT_PY_OBS_SUPERSET=ok` +
`P17_CONTRACT_PY_OBS_BASELINE=ok` + `P17_CONTRACT_PY_OBS_SKIPS=ok` + `P17_STEP_RC contract-python-mgmt=0` +
`P17_CONTRACT_PY_MGMT_SUPERSET=ok` + `P17_CONTRACT_PY_MGMT_BASELINE=ok` + `P17_CONTRACT_PY_MGMT_SKIPS=ok` +
`P17_CONTRACT_PY_LEGS=2`（两条腿**都在 `--final` 同一 artifact 内**重跑；同名 marker 只出现一次不算通过）；
`p17-provenance-batch-a` = `P17_PROVENANCE_FRESH=ok` + `P17_STEP_RC provenance-batch-a=0` +
`P17_IDENTITY_BASIS=snapshot` + `P17_BATCH_A_EVIDENCE_READY=1`（仅 overall==0 时）+ `P17_BATCH_A_SOURCE_HEAD=<40-hex>` +
`P17_BATCH_A_PRODUCT_TREE=<64-hex>` + `P17_BATCH_A_PRODUCT_TREE_CLEAN=1`（批 A artifact 内）；
`p17-provenance-batch-b` = `P17_PROVENANCE_FRESH=ok` + `P17_STEP_RC provenance-batch-b=0` +
`P17_BATCH_B_DELIVERY=<40-hex>`（字面量 `0438f5b2…`）+ `P17_IDENTITY_BASIS=snapshot` + `P17_BATCH_A_SOURCE_HEAD=<40-hex>` +
`P17_BATCH_A_PRODUCT_TREE_CLEAN=1` + `P17_BATCH_A_EVIDENCE=<path>@sha256:<hex>`（批 A artifact 的 sha256，**解引用**校验）；
`p17-role-supervision-drill` = `P17_DRILL_RESTART_OK=1` + `P17_DRILL_RESTART_COUNT=<n>` +
`P17_DRILL_LOG=<path>@sha256:<hex>`（该日志必须登记为带身份行的 artifact、scp 回传并 `git add -f` 入库；记录侧打开文件重算 sha 并与 marker 相等）；`p17-wheel` = `P17_STEP_RC wheel-build=0` + `P17_STEP_RC wheel=0`；
`p17-wheel-member` = `P17_WHEEL_MEMBER motor/coordinator/bin/motor-coordinator=present` +
`P17_WHEEL_MEMBER motor/coordinator/bin/motor-register=present` + `P17_WHEEL_SHA256=<64-hex>`（`dist/` 恰一个 `motor-*.whl`，其文件 sha256 等于该值；多于一个 ⇒ 该 id 无效）；`p17-features` =
`P17_STEP_RC features=0`；`p17-rust-ci` 走 §Acceptance·质量门 第 1–3 条（`AUDIT_SUMMARY phases=12`），
**并且**：`p17 ∈ BASE_EXTRA_PHASES`，第 3 条 (ii) 的“更早 BASE 仍为 `rerecord`”后继约束**只作用于历史
`BASE = {p9..p14}`**（与 `check_progress_schema.sh` 的 `BASE_PHASES` 同一枚举），p0/p15/p16/p17/p19 不参与；
p17 的 `p17-rust-ci` **不受 p0 的 `audit_skip_form` 影响**（p0 只需按 §p0 (v) **重记**，不要求 `final`）；
`p17-gate-selftest` = `P17_SELFTEST_RC=0`；`p17-not-proven-check`/`p17-resolution-audit` =
`P17_STEP_RC not-proven-check=0`/`resolution-audit=0`；`p17-rollback` = `P17_ROLLBACK_MAIN=0`。

#### p17 执行面要点（p17 已 `done`/`final`；命令与 marker 以脚本与 gate 为准）
唯一入口 `scripts/p17_gate.sh`（`--selftest`，三模式 `--batch a|--batch b|--final`）；回滚生产者 `scripts/p17_rollback.sh`；角色演练 `scripts/role_supervision_drill.sh`。
三模式各落 `out/p17-{batch-a,batch-b,final}.attempt<N>.log`；`out/gate-p17.json` 只在 `--final` 后记录；artifact 必打印 `P17_ENV`/`P17_LIST`（`--final` 恰 5 项）/`P17_IDENTITY_BASIS=snapshot`/`P17_CONTRACT_PY_LEGS=2`/`P17_BASELINE=18180b7859497b62ca330b519c918b158d53b8d7`/`P17_MANIFEST_BASELINE`/`P17_MANIFEST_APPENDED`/`P17_MIN_CORPUS_OK=1`/`P17_WHEEL_SHA256`/`P17_WHEEL_MEMBER motor/`。
批序绑定 `P17_BATCH_A_SOURCE_HEAD`/`P17_BATCH_A_PRODUCT_TREE`/`P17_BATCH_A_PRODUCT_TREE_CLEAN`/`P17_BATCH_A_EVIDENCE_READY=1`/`P17_BATCH_B_DELIVERY`（重放树 `S`，`S^=e168f15c`），细则见 `decisions/r83-p17-batch-order.md`。
wheel 腿 `bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist`；记录时 `--env-evidence MOTOR_RUNTIME_COORDINATOR=rust`/`--env-evidence MOTOR_RUNTIME_STRICT=1`；`build.sh`/`setup.py` 与 `motor/coordinator/bin/motor-coordinator`/`motor/coordinator/bin/motor-register` 同一提交。
回滚：`rollback_segments` 两段（seg1 `0438f5b2`；seg2 `e168f15c`+`e8c06400`），`--main` 打印 `P17_ROLLBACK_MAIN=0`；`rollback_extra_commits[]` = `9f96fd83`/`95842044`/`7580d771` + `[fix-up] p17`。
fixtures：`fixtures/p17/api_surface.json` 与 `fixtures/p17/register_cli.json`，`P17_MANIFEST_MODE` 按夹具路径判 `first|refresh`，`check_manifest_append_only.py --at "$P17_BASELINE"` 与 `--history` 双机检；`p17-fixtures-manifest`/`p17-target-lists`/`p17-gate-selftest` 由 `--final` artifact 承担。
契约腿四条（obs/mgmt × rust/python）：超集 `tests/config tests/common tests/contract/coordinator/{obs|mgmt}/` + `--junitxml`/`--meta` + `check_pytest_baseline.py --scope` + `check_skips.py`；两条 python 腿分别打印 `P17_CONTRACT_PY_OBS_BASELINE=ok`/`P17_CONTRACT_PY_MGMT_BASELINE=ok`。
closing a/c 与 `--env-evidence` 同 §Phases 通用形态；p17 ∈ `AUDITED_PHASES`/`COMMIT_SET_PHASES`/`TOKEN_PHASES`，harness 四文件改动先按 §p0 (v) 重记 p0。
### §p18 细节（四角色翻转 + daemon 接管；两批；16 项基础集合与逐 id marker）
**批结构与收口**：批 A = 进程模型 + infer 翻转（seg1 五个 sha 见回滚段）；批 B = daemon 接管并翻转四角色；每批恰好翻转一个角色（A32）；`--final` 必须在同一次运行组装全部 16 项 marker，`P18_NOT_IMPLEMENTED` 红桩不算通过。


**acceptance id 基础集合（16 项，固定，不得删除；`BASE["p18"]` 与本节双向相等，`BASE_ID_COUNTS["p18"]=16`）**：
`p18-crate-tests`/`p18-process-topology`/`p18-reuseport`/`p18-role-shm`/`p18-shutdown-order`/
`p18-restart-rate-limit`/`p18-orphan-ppid`/`p18-standalone-smoke`/`p18-provenance-batch-a`/
`p18-provenance`/`p18-fixtures-manifest`/`p18-not-proven-check`/`p18-resolution-audit`/
`p18-rust-ci`/`p18-gate-selftest`/`p18-rollback`。
§Phases p18 行的 Acceptance 为摘要；完整集合与 marker 以本节为准，`BASE["p18"]` 与本段双向相等（`check_plan_roadmap_sync.sh` 解析）。
**常量与 harness 的记录时点义务（p18 已完成；p20 由 §p20 细节 自持）**：`BASE["p18"]`（16 项）、`BASE_ID_COUNTS["p18"]=16`、
`PHASE_BASE["p18"]`（`cda213cc` 的父提交，派生值）、`PHASE_MARKERS["p18"]`（16 个 id 各至少一条行首 regex）与
`BASE_EXTRA_PHASES`/`BASE_REQUIRED_EXTRAS` 的唯一枚举是 §Acceptance·质量门 第 1 条 223 行（p20/p21 已落地、各由 §p20/§p21 细节自持，`p16` 仍不得追加；未落地 phase 提前追加时 `acceptance_selftest.sh`
import 期 `SystemExit`）；各项只要求记录时 HEAD 存在 + 出现在 provenance 先行提交（R81-12），抬头须与本节同形。

**固定具名 target（5 个）**：`process_topology`/`reuseport`/`role_shm`/`shutdown_order`/`restart_rate_limit`；
每个 `-- --list` 计数 ≥1，marker `P18_LIST <target>=<n>`；集合**不得多也不得少**——`P18_LIST` 的 exact-5 由
`p18-crate-tests` 承担机检（`scripts/p18_gate.sh --selftest` 内反例化），`EXACT_LIST_TARGETS` **不得**新增 p18 条目、
也不新增 `p18-target-lists` id。`orphan_ppid` 属 crate 级，**不得**为它新增第 6 个具名 target；其非空由
`P18_ORPHAN_LIST=<n>`（n≥1，取自 `cargo test --lib orphan_ppid -- --list`）证明。
`p18-crate-tests` 另须 `P18_CRATE_TESTS=<n>`（n≥1，整 crate 执行的用例数）。
**`infer_ingress` 的归属（不新增 id）**：`crates/motor-coordinator-api/tests/infer_ingress.rs` 只由 `p18-crate-tests` 的
整 crate 测试覆盖，**不得**打印 `P18_LIST`、不得进具名 target 集合；其 Python 参考锚定（路由表 / 状态矩阵 / 转发腿）
由 **p21 conformance** 承担（`unmapped_required==[]` 与 HTTP 反射断言），p18 不另设冻结夹具。

**fake 端点夹具（p18 批 A 交付物）**：`fixtures/p18/fake_endpoints.json` 冻结 `model` 名、四角色端口/端点与
`scheduler.prefill`/`scheduler.decode`，由 `fixtures/manifests/p18.json` 纯追加登记（**禁止改写该夹具**，只允许 gate 侧映射）。
`scripts/p18_gate.sh` 逐字注入 `MOTOR_RUN_STANDALONE_COORDINATOR_SMOKE=1` 与 `MOTOR_STANDALONE_{MODEL,PREFILL_URL,
DECODE_URL,OBS_ENDPOINT,MGMT_ENDPOINT,INFER_ENDPOINT}`（URL 从同一夹具派生，不得手写端口或新增夹具键）。
**冒烟断言（缺一 ⇒ `p18-standalone-smoke` 无效）**：`P18_SMOKE_RC=0`、`P18_SMOKE_REQS>=1`（真实 HTTP 200）、
`P18_SMOKE_ROUTES`（固定 probe 集，含 200/501 各 ≥1，不来自夹具）、`P18_SMOKE_ROLES`（从夹具派生）、
`P18_SMOKE_PIDS>=5`（逐个 `/proc/<pid>/exe` 校验，逐角色计数相等）、`P18_SMOKE_EXE=motor-coordinator`、
`P18_NO_PYTHON_COORDINATOR=1`、`P18_DAEMON_EXE=motor-coordinator`、`P18_INFER_501=<csv>`。
`P18_INFER_501` 非空时必须**不晚于 `--final` 记录**在 `out/not-proven-p18.json` 登记条目（`closeable_by=phase`、
`close_by_phase=p21`、`owner=p21`、`missing[]` = 未实现路由的 `method:path`、`rerun_predicate` = p21 可执行命令）；
空列表即要求 p18 全部实现。**集合绑定（机检）**：smoke 日志的 `P18_INFER_501` 解析为 `method:path` 集合，与全部
open 条目 `missing[]` 的并集**双向相等**，且每条 `rerun_predicate` 非空可执行；判定结果打印 `P18_NOT_PROVEN_FIELDS=ok`。
反例（进 `p18_gate.sh --selftest`）：少登记/多登记一条路由、`missing[]` 为空、`rerun_predicate` 为空 ⇒ 该 id 无效。
冒烟命令**禁止字面占位符**（`<fake-model>`/`<fixed-p>`/`<fixed-d>` 一律作废）。

**逐 id marker（记录侧与看板侧同一谓词；缺任一条 ⇒ 该 id 无效）**：
`p18-crate-tests` = `P18_STEP_RC crate-tests=0` + `P18_CRATE_TESTS=<n>`（n≥1）+ `P18_LIST` **exact-5**；
`p18-process-topology`/`p18-reuseport`/`p18-role-shm`/`p18-shutdown-order`/`p18-restart-rate-limit` 各 =
`P18_STEP_RC <target>=0` + `P18_LIST <target>=<n>`；`p18-orphan-ppid` = `P18_STEP_RC orphan-ppid=0` +
`P18_ORPHAN_LIST=<n>`（n≥1）；
`p18-standalone-smoke` = 上述 `P18_SMOKE_*` 全套 + `P18_NO_PYTHON_COORDINATOR=1` + `P18_DAEMON_EXE=motor-coordinator`
+ `P18_INFER_501=<csv>`；
`p18-provenance-batch-a` = `P18_PROVENANCE_BATCH_A=ok`（`roles.infer=rust` 且 `roles.daemon/obs/mgmt=python`，rust 行
`degraded is false` 且 `binary_sha256` 非空）+ `P18_BATCH_A_SOURCE_HEAD=<40-hex>` + `P18_BATCH_A_PRODUCT_TREE=<64-hex>` +
`P18_BATCH_A_EVIDENCE=<path>@sha256:<hex>` + `P18_BATCH_A_EVIDENCE_TRACKED=1`（log 与 run 文件均须
`git ls-files --error-unmatch` 通过）。`P18_BATCH_A_PRODUCT_TREE` = 产品子树 `git ls-tree -r | sha256sum` 的 64-hex
digest，**不是** §执行面 的 `product_tree_sha`（产品子树 tree id，40-hex），两值不得互换。`P18_BATCH_A_*` 四行
由 `--check-batch-order`（`--batch b`/`--final` 日志）打印并与批 A artifact 绑定；批 A 日志本身只承担
`P18_BATCH_A_SOURCE_HEAD`/`P18_BATCH_A_PRODUCT_TREE`。`--final` 重打 `P18_PROVENANCE_BATCH_A=ok` 前必须 grep 批 A
artifact 的该行，缺则 `P18_PROVENANCE_BATCH_A=failed`。
`p18-provenance` = `P18_PROVENANCE_FRESH=ok` + `P18_ROLE_BIN=<path>` + `P18_ROLE_BIN_FRESH=1` +
`P18_PROVENANCE_ROLES=daemon,obs,mgmt,infer`（四行 `actual=="rust" and degraded is false and binary_sha256`；
派生规则见 A8.4）；
`p18-fixtures-manifest` = `P18_MANIFEST_BASELINE=00fbd2ff9c12f1e0cba1929c3cd2c47613628de4`（= `PHASE_BASE["p18"]`
= `cda213cc` 的父提交，字面常量、必须逐字回显；`P18_MANIFEST_BASELINE_ABSENT` 允许但基线不得漂移）+
`P18_MANIFEST_MODE={first|refresh}` + `P18_MANIFEST_APPENDED=<n>` + `P18_MANIFEST_ANCESTOR=ok` +
`P18_FIXTURE_SHA256=<64hex>` + `P18_MIN_CORPUS_OK=1`（逐 kind 等式，同 §p19 形态）；
`p18-not-proven-check` = `P18_STEP_RC not-proven-check=0` + `P18_NOT_PROVEN_FIELDS=ok`；`p18-resolution-audit` = `P18_STEP_RC resolution-audit=0`；
`p18-rust-ci` 走 §Acceptance·质量门 第 1–3 条（`AUDIT_SUMMARY phases=12`；自跳过与 `audit_skip_form` 同源）；
`p18-gate-selftest` = `P18_SELFTEST_RC=0`；`p18-rollback` = `P18_ROLLBACK_MAIN=0` + 两段回滚证据（见下）。
closing (a)/(c) 日志名 `out/p18-closing-{a,c}.attempt<N>.log`，二者 evidence 必须是 linux-gate `artifact:`。


**provenance 派生（A8.4 的唯一实现；本段是 p18 gate 的口径）**：批 B 起 `coordinator_role_entries.daemon.rust == "rust_bin"`，
四角色行由 Rust daemon 实际拉起的子进程决定（`binary_sha256` 非空、`skips` 为空），`components.coordinator.actual` 由 daemon 行派生；
gate env 固定 `MOTOR_RUNTIME_COORDINATOR=rust`/`MOTOR_RUNTIME_STRICT=1`/`MOTOR_RUNTIME_COORDINATOR_ROLE=daemon`，并由本次运行写出 `out/runtime_provenance.json`。
`--selftest` 反例：四行不全 rust / 缺 `binary_sha256` / provenance 陈旧 ⇒ `p18-provenance` 无效；批 A artifact 出现 `daemon=rust` ⇒ `p18-provenance-batch-a` 无效。

**回滚（启动级；s2 两段；不适用统一谓词 (b)(c)）**：回滚谓词只在**同时**设置
`MOTOR_RUNTIME_COORDINATOR=python` **且** `MOTOR_RUNTIME_COORDINATOR_ROLE=python` 时成立；重启 daemon 后断言
`out/runtime_provenance.json.components.coordinator.roles` 的 `daemon/obs/mgmt/infer` 四行 `actual=="python"`。
记录形态为 **s2**：`rollback_segments[]` 两段（seg1 = `P18_SEG1_COMMITS`：`cda213cc`/`4ba0ff49`/`ba607953` + `ccb4dfad`/`1c15abda`；seg2 = 批 B 全部 sha；各按批内逆序 revert；记录侧回显 `P18_ROLLBACK_SEG1_COMMITS=<5 sha>`），
每段 `base` 为真实祖先且**不得等于**被 revert 的 sha；段日志 `out/p18-rollback-seg{1,2}.attempt<N>.log` 内逐 sha
`REVERT_OK <sha> revert_rc=0`，并打印 `P18_ROLLBACK_SEG<n>_CHECK_RC=0`；主谓词日志
`out/p18-rollback-main.attempt<N>.log` 打印 `P18_ROLLBACK_MAIN=0` + 四角色 python 断言 + `P18_ROLLBACK_HEAD=<sha>`，
`rollback_verified_for == commits[-1]`，`commits[]` 按时间序含两批全部交付提交。
`scripts/p18_gate.sh`（无 `--drill` 参数，drill 由包装在 `--batch b`/`--final` 内调用）是唯一注册命令；
**不得**再写「单批 s1」。反例（进 `scripts/p18_gate.sh --selftest` 与 harness）：两批只给 `rollback_log`、
段 `base` 等于被 revert 的 sha、段内缺任一 `revert_rc=0`、主日志缺 `P18_ROLLBACK_MAIN=0`、
`P18_ROLLBACK_HEAD != commits[-1]` ⇒ 记录无效。

### §p19 细节
**批结构**：批 1 = manifest generator/端口/config_tool + wheel/gate/rollback/contract；批 2 = docker/slurm/lib；同批多提交合法。


**固定具名 target（5 个，第 73 轮）**：`manifest_golden`/`port_conflict`/`config_tool_golden`/`engine_golden`/`nodeport_allocator`；
每个 `-- --list` 计数 ≥1，marker `P19_LIST <target>=<count>`，集合不得多也不得少。
`cli_general_config`/`shell_parsing`/`infer_service_golden` **不在** `P19_LIST` 内，只由 `p19-crate-tests` 覆盖；
不得为它们新增第 6 个具名 target，也不得加入 `TARGET_SETS["p19"]`（否则 17 项集合与 `p19-target-lists` 机检失效）。


**逐 id marker（p19；记录侧逐 id 校验；看板侧只重算 target-lists / fixtures-manifest / feature-gating / rollback /
rust-ci / commit-set / evidence-tree / gate-wrapper / harness；其余 `P19_STEP_RC` id 由记录侧保证。缺任一条 ⇒ 该 id 无效）**：

| acceptance id | 必需 marker（行首） |
|---|---|
| `p19-crate-tests` | `P19_STEP_RC crate-tests=0` + `P19_CLEAN_PRODUCT_TREE=1`（**两条同时必需**；只有 clean-tree 行不构成证据，clean tree 不成立则本 id 无效） |
| `p19-manifest-golden` | `P19_STEP_RC manifest-golden=0` + `P19_LIST manifest_golden=<n>` |
| `p19-port-conflict` | `P19_STEP_RC port-conflict=0` + `P19_LIST port_conflict=<n>` |
| `p19-config-tool-golden` | `P19_STEP_RC config-tool-golden=0` + `P19_LIST config_tool_golden=<n>` |
| `p19-target-lists` | `P19_LIST <target>=<n>` 集合恰为 `{manifest_golden, port_conflict, config_tool_golden, engine_golden, nodeport_allocator}` |
| `p19-contract-rust` | `P19_STEP_RC contract-rust=0` |
| `p19-contract-python` | `P19_STEP_RC contract-python=0` + `P19_CONTRACT_PY_BASELINE=ok` + `P19_CONTRACT_PY_SKIPS=ok` |
| `p19-provenance` | `P19_STEP_RC provenance=0` + `P19_PROVENANCE_FRESH=ok` + `P19_PROVENANCE_COMPONENTS=controller,coordinator,deployer,node-manager` |
| `p19-wheel` | `P19_STEP_RC build=0` + `P19_STEP_RC wheel=0` |
| `p19-wheel-member` | `P19_STEP_RC wheel-member=0` + `P19_WHEEL_MEMBER motor/deployer/bin/motor-deploy=present` |
| `p19-features` | `P19_STEP_RC features=0` |
| `p19-fixtures-manifest` | `P19_MANIFEST_BASELINE=057450008784a31c5eade505fb201d75f5f07d41` + `P19_MANIFEST_APPENDED=[1-9]\d*` + `P19_MANIFEST_MODE=(first\|refresh)` + `P19_MIN_CORPUS_OK=1` |
| `p19-rust-ci` | `[OK] rust_ci.sh completed` + `AUDIT_SUMMARY phases=12 errors=0 skipped=<m>` + 形态自跳过 |
| `p19-gate-selftest` | `P19_SELFTEST_RC=0` |
| `p19-not-proven-check` | `P19_STEP_RC not-proven-check=0` |
| `p19-resolution-audit` | `P19_STEP_RC resolution-audit=0` |
| `p19-rollback` | `P19_ROLLBACK_MAIN=0`（与 `rollback_log` 同一 drill 日志） |


**回滚形态（第 87 轮收口）**：唯一注册命令 `bash scripts/p19_rollback.sh --drill`：合成 delivery base 后按**显式钉住的 sha 列表**
逆序 `git revert`，逐 sha 打印 `REVERT_OK <sha> revert_rc=0`，断言 (b) `motor-deployer` 不在 member/`Cargo.lock` 且
`cargo check --workspace --locked` rc0、(c) 上游 crate `cargo test --locked` rc0，并在**同一个** `out/p19-rollback-drill.attempt<N>.log`
打印 `P19_ROLLBACK_MAIN=0`。`P19_REVERT_COMMITS` 归一化后与 `commits[]` 逆序逐项相等（少/多/乱序 ⇒ `p19-rollback` 无效）；
p19 唯一合法形态 = 单份 `--drill` 的 `rollback_log`（s1）；断言 (d) 由步骤 9 承担。

**单一门禁入口** `scripts/p19_gate.sh`（交付表登记；`--selftest` 由 `acceptance_selftest.sh` 执行）覆盖逐 id 内容 marker（不得只绑 artifact/host 指针）。

**acceptance id 基础集合（17 项，固定，不得删除）**：
`p19-crate-tests`/`p19-manifest-golden`/`p19-port-conflict`/`p19-config-tool-golden`/`p19-target-lists`/
`p19-contract-rust`/`p19-contract-python`/`p19-provenance`/`p19-wheel`/`p19-wheel-member`/`p19-features`/
`p19-fixtures-manifest`/`p19-rust-ci`/`p19-gate-selftest`/`p19-not-proven-check`/`p19-resolution-audit`/`p19-rollback`。
`BASE["p19"]` 与本段**双向集合相等**；`acceptance_selftest.sh --audit` 断言 `BASE["p19"] ⊆ HEAD:out/gate-p19.json.acceptance[].id`；
p19 ∈ `AUDITED_PHASES`、`WRAPPER_PHASES`、`COMMIT_SET_PHASES`、`TOKEN_PHASES`（四处 PLAN 常量 + `BASE[p19]`，
与 `check_progress_schema.sh`/`acceptance_selftest.sh`/`rust_ci.sh`/`record_phase_gate.sh` **同一提交**）；逐 id marker 见上表。

### §p20 细节（Deployer 工具与 Pod 钩子；两批；15 项基础集合与逐 id marker）

**批结构与回滚**：两批（批 A probe/prestop/pod_hooks/启动资产；批 B log_collect/patch），`out/gate-p20.json` 只在批 B 收口后记录一次；分段 sha 只读 `decisions/p20-rollback-segments.md`，段并集与 `commits[]` 双向相等、每段 `base` 为真实祖先且不等于被 revert 的 sha；入口 `scripts/p20_gate.sh`（`--selftest` 接入 `acceptance_selftest.sh`）；`MULTI_BATCH_PHASES` 拒绝单批 s1。

**acceptance id 基础集合（15 项，固定，不得删除；`BASE["p20"]` 与本节双向相等，`BASE_ID_COUNTS["p20"]=15`）**：
`p20-crate-tools`/`p20-probe-matrix`/`p20-prestop-matrix`/`p20-pod-hooks`/`p20-startup-assets`/
`p20-configmap-set`/`p20-role-scripts`/`p20-provenance`/`p20-wheel`/`p20-features`/`p20-rust-ci`/
`p20-not-proven-check`/`p20-resolution-audit`/`p20-gate-selftest`/`p20-rollback`。

**常量与 harness 的同一提交义务（第 90 轮：四项常量由本节自持，不在 p18 落地；第 98 轮扩为 15 项）**：p20 首次记录前，`scripts/acceptance_selftest.sh` 的 `BASE["p20"]`（15 项）、`BASE_ID_COUNTS["p20"]=15`、`PHASE_BASE["p20"]`（p20 批 A 首交付提交的父提交，40-hex，派生值）、`PHASE_MARKERS["p20"]`（15 个 id 各自至少一条**行首** regex）、`BASE_EXTRA_PHASES`/`BASE_REQUIRED_EXTRAS` 追加 `p20`；
上述各项与 `scripts/p20_gate.sh` 只要求记录时 HEAD 中存在、且出现在 gate provenance 的先行提交中，**不要求**与 `out/gate-p20.json` 同一提交（R81-12）；三项常量差一项 `check_plan_roadmap_sync.sh` 即红（`acceptance_base_errors()` 双向相等）。
抬头改为可被 `BASE_MARKER_RE` 解析的 15 项固定段也必须与之同提交（与 p18 同形）。
`p20-resolution-audit` 的 marker = `P20_STEP_RC resolution-audit=0`（`check_deps_dag.sh --stage resolution-audit
--current-phase p20`），evidence 为 linux-gate `artifact:`。


**逐 id marker（记录侧与看板侧同一谓词；缺任一条 ⇒ 该 id 无效）**：
`p20-crate-tools` = `P20_STEP_RC crate-tools=0` + `P20_FEATURES=tools`；
`p20-probe-matrix` = `P20_PROBE_MATRIX=ok`（夹具 `fixtures/p20/exit-matrix.json`，逐行 method/args→rc 相等）；
`p20-prestop-matrix` = `P20_PRESTOP_MATRIX=ok`（同一夹具文件，probe/prestop 两张表分别逐行相等）；
`p20-pod-hooks` = `P20_STEP_RC pod-hooks=0`；
`p20-startup-assets` = `P20_STARTUP_ASSETS=<n>` + `P20_STARTUP_ASSETS_ROWS=<m>` + `P20_A17_EXEMPT_VALID=ok`：
(i) **n 与 m 必须相等，且 m 由 gate 独立重算**（非注释数据行数；只断言 `n>=1` 不构成证据；表 2 行而 marker 写 17 ⇒ 拒绝，
进 `--selftest`）；(ii) 该文件须入库、每行 `path|处置|owner` 三列齐备、机器比较前 `cut -d'|' -f1 | sort -u`；
(iii) 每个 `a17-exempt` 行必须能在 `capabilities/python-exempt.txt` + `capability-matrix.md` 找到同名条目
（精确 argv / 触发配置 / fail-closed 证明 / 可解析 decision）；Motor 自有源码行 ⇒ `P20_A17_EXEMPT_VALID=failed`；
`p20-configmap-set` = `P20_CONFIGMAP_SET=equal`（ConfigMap `.py` 检索面 = `examples/deployer/**/configmap*.y*ml` ∪
`capabilities/startup-assets.txt` 的 `.py` 行；集合等于 A17 豁免集合，非子集）；
`p20-role-scripts` = `P20_ROLE_SCRIPTS=ok`（`roles/**` 与 `yaml_template` 0 处直连 `python -m motor.*`，
只有 `scripts/motor-run` 可 emit）；`p20-provenance` = `P20_PROVENANCE_FRESH=ok`（判据同 §p18：`mtime >= GATE_START_EPOCH`
或 `rm -f` 后重建）+ `P20_PROVENANCE_COMPONENTS=deployer,probe,prestop`；
`p20-wheel` = `P20_STEP_RC wheel-build=0` + `P20_STEP_RC wheel=0` +
`P20_WHEEL_MEMBER motor/deployer/bin/motor-probe=present` + `P20_WHEEL_MEMBER motor/deployer/bin/motor-prestop=present` +
`P20_WHEEL_MEMBER motor/deployer/bin/motor-tools=present`（与 `build.sh`/`setup.py`/`capabilities/wheel-expect.json`
同一提交；成员精确匹配，禁止 `'/'` 后缀或 `unzip -l | grep -q` 兜底；`bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist` rc0）；
`p20-features` = `P20_STEP_RC features=0` + `P20_STEP_RC batch-b=0`（批 B 收口 rc 由本 id 承载）+
`P20_CCA_EXEMPT=(scope-residual:<path>|none)`（与 `record_phase_gate.sh` 同一谓词；豁免 id 只允许出现在这里）；
`p20-rust-ci` 走 §Acceptance·质量门 第 1–3 条（`AUDIT_SUMMARY phases=12`）；
`p20-not-proven-check` = `P20_STEP_RC not-proven-check=0` + `P20_NOT_PROVEN_FIELDS=ok`（`p20-b1` 判据见下段）；
`p20-resolution-audit` = `P20_STEP_RC resolution-audit=0`；
`p20-gate-selftest` = `P20_SELFTEST_RC=0`；
`p20-rollback` = `P20_ROLLBACK_MAIN=0`（主日志 `out/p20-rollback-main.attempt<N>.log`；`revert_rc=0` 行与 MAIN 行
必须同文件）+ `P20_ROLLBACK_SEG1_CHECK_RC=0` + `P20_ROLLBACK_SEG2_CHECK_RC=0` + `P20_SEGMENT_COVERAGE=ok` +
`rollback_verified_for == commits[-1]`。

**回滚与安装态边界**：回滚 = `MOTOR_RUNTIME_DEPLOYER=python` 后重启 probe/prestop，验证退出码矩阵与夹具逐行相等、`components["deployer"].actual=="python"`；

**启动路径资产的两项处置义务（p20 交付，不得静默吸收）**：
- `memcache_meta_service.py`（`a17-exempt` 行）二选一：(i) 按 A17 在 `capabilities/python-exempt.txt` +
  `capability-matrix.md` 登记**精确 argv / 触发配置 / fail-closed 证明**并留 `decisions/` 记录，且必须是第三方载荷；
  或 (ii) 重新处置为 Rust bin（推荐）或 `p22-delete`，并同步 `fixtures/p20/startup-assets.json` 与
  `fixtures/a17-exempt-path-set.txt` 的处置列。Motor 自有源码默认形态豁免 ⇒ `P20_A17_EXEMPT_VALID=failed`。
  启动脚本（`examples/deployer/startup/roles/kv_store_backends/memcache/memcache.sh` 与
  `all_combine_in_single_container.sh`）的拉起方式必须与该处置一致。
- `hccl_tools.py` 的处置以 `fixtures/p20/startup-assets.json` 为准；实机不可执行时按 A34.3f 在 final 前写入
  `out/not-proven-p20.json` 的 `p20-b1`（`closeable_by ∈ {local, hardware}`、`status=deferred`、五字段齐全、
  `decision_id` 指向 final 前入库且可 `git cat-file -e` 解析的 `decisions/` 记录、`rerun_predicate` 给"机器/环境 + 命令 + 期望产物"）；
  否则不新增条目（`out/not-proven-p20.json` 保持 `items: []`），由 `P20_NOT_PROVEN_FIELDS=ok` 机检。

### §p21 细节（单一门禁；0=PASS/DEFERRED，1=FAIL/INVALID，3=BLOCKED，2=用法/工具错误）

**唯一入口** `bash tools/deploy/p21_gate.sh --out out/p21-result.json`；`--selftest` 必须由 `scripts/acceptance_selftest.sh` 调用，且该调用、`BASE[p21]`/`PHASE_MARKERS` 的 16 个 `p21-*` 键（`ACCEPTANCE_MARKERS` 按 id 后缀匹配、无 p21 专属键）与审计常量必须在 `out/gate-p21.json` 记录前**已入库**（可早于记录，不得晚于）。
**本节硬断言即契约**：脚本逐条实现并在 `--help`/`--selftest` 暴露；交付前不得记录 gate；A/A2/B/C/D 是**工作项**（不改变 roadmap 单批语义），`commits[]` 按时间序收录该批全部提交（含 `[fix] p21/...` 的无主产品提交）。
执行顺序：provenance → conformance → pytest 差分 → 进程 → 性能 → 硬件 → 启动资产 → 路由承诺 → 聚合 → gate-summary。

**`BASE[p21]`（16 项，固定，不得删除）**：`p21-provenance`/`p21-conformance`/`p21-pytest-diff`/`p21-no-python-process`/`p21-perf`/`p21-hardware`/
`p21-startup-assets`/`p21-route-commitments`/`p21-aggregate`/`p21-gate-summary`/`p21-gate-selftest`/`p21-not-proven-check`/`p21-resolution-audit`/`p21-rollback`/
`p21-rust-ci`/`p21-venv-bins`。
**逐 id 行首 marker（缺一 ⇒ 该 id 无效）**：
- `p21-provenance` = `P21_PROVENANCE_FRESH=ok` + `P21_ROLES=all-rust`（A8.4 四角色行 + 组件行 `actual=="rust"`）；
- `p21-conformance` = `P21_CONFORMANCE=zero`（四零 + 干净检出 parity）；`p21-pytest-diff` = `P21_PYTEST_DIFF=ok`（A12.10b：`p21_only==[]`、`fingerprint_mismatch==[]`）；
- `p21-no-python-process` = `P21_NO_PYTHON=ok` + `P21_MOTOR_BINARY_PIDS>=1`（A18 命令）；`p21-perf` = `bash tools/bench/summarize.sh --check --out out/perf-summary.json` 打印 `P21_PERF=ok` + `P21_RPS=<min(python.achieved_rps,rust.achieved_rps)，保留 2 位>`（gate 只调用它，禁止在 gate 内复写阈值）；
- `p21-hardware` = `P21_HARDWARE_OVERALL=(PASS|DEFERRED)` + `P21_DEFERRED_CASES=<n>`（= `out/p21-result.json.deferred_cases[]` 长度）；
- `p21-startup-assets` = `P21_STARTUP_ASSETS=ok`（`fixtures/p20/startup-assets.json.assets` 路径 ⊆ 树内；启动路径下未登记 `*.py` 为空；条目数由 gate 独立重算）；
- `p21-route-commitments` = `P21_ROUTE_COMMITMENTS=7/7` + `P21_ROUTES_SHA256=<64hex>`（分母常量 `P21_ROUTE_COUNT=7` 同断言）；
- `p21-aggregate` = `P21_AGGREGATE_COVERAGE=22/22`（分母 22 = p0..p21 的固定份数、不得现算；分子 = 22 份逐一 `write_not_proven.sh --check` rc0 的份数，记录侧只接受 `22/22`）；22 份 `out/not-proven-p{0..21}.json` 必须入库且工作树未改写（`git ls-files --error-unmatch <path>` 通过 ∧ `git status --porcelain -- <path>` 为空，否则该 id 无效）；`p21-gate-summary` = `P21_GATE_SUMMARY=ok`；
- `p21-gate-selftest` = `P21_SELFTEST_RC=0`（artifact `out/p21-gate-selftest.attempt<N>.log`，由 `bash workflow/linux-gate.sh --exec tools/deploy/p21_gate.sh --selftest | tee out/p21-gate-selftest.attempt<N>.log` 产生；`p21_gate.sh --selftest` 自身不落盘，不得用其它日志充作该 id）；`p21-not-proven-check`/`p21-resolution-audit` = `P21_STEP_RC not-proven-check=0`/`resolution-audit=0`（artifact `out/p21-closing-a.attempt<N>.log@sha256`/`out/p21-closing-c.attempt<N>.log@sha256`，linux-gate `artifact:`）；
- `p21-rust-ci` = `[OK] rust_ci.sh completed` + `AUDIT_SUMMARY phases=13 errors=0 skipped=<m>`（§质量门第 2–3 条）；`p21-venv-bins` = `P21_VENV_BINS=ok`（被测 venv 内 `motor-*` ELF 存在且 `--version` rc0，id 以前无承载）；
- `p21-rollback` = `P21_ROLLBACK_MAIN=0`（生产者 `scripts/p21_rollback.sh --main`，owner=p21；主日志 `out/p21-rollback-main.attempt<N>.log`：合成 base 上逆序 revert、逐 sha `revert_rc=0`、从 p21 树复制探针后断言 pre-p21 501、`rollback_reverted[]` 与 `commits[]` 逆序相等）。

**同提交义务（否则 `acceptance_selftest.sh --selftest` 与 `check_plan_roadmap_sync.sh` 判红）**：`scripts/acceptance_selftest.sh` 的 `BASE["p21"]`（16 项，逐项等于 §p21 细节 995 行的字面块）/
`BASE_ID_COUNTS["p21"]=16`/`PHASE_MARKERS` 的 16 个 `p21-*` 键（各至少一条行首 regex）/`BASE_EXTRA_PHASES`；`scripts/record_phase_gate.sh` 的 `PHASE_MARKERS`（同 16 键）与 `ACCEPTANCE_MARKERS`（按 id 后缀匹配，无 p21 专属键）；
`scripts/check_progress_schema.sh`/`scripts/acceptance_selftest.sh`/`scripts/rust_ci.sh`/`scripts/record_phase_gate.sh` 的 `AUDITED_PHASES`/`AUDIT_SUMMARY_PHASES`/`COMMIT_SET_PHASES` 与 `AUDIT_PHASES_COUNT`/`BASE_ID_COUNTS` 同提交加 `p21`（`AUDITED_PHASES` = 13、`BASE[p21]` = `BASE_ID_COUNTS["p21"]` = 16、`AUDIT_PHASES_COUNT["p21"]` = 13）；`AUDIT_PHASES_COUNT` 缺键 fail-closed（删回退 6），`len(EXPECTED_AUDITED_PHASES)==COUNT` 同源断言删除，改为「集合逐项等于字面列表 + `<n>` 等于常量 + 每 phase 允许值」三条独立断言。
`gate-wrapper` 的入口按 phase 唯一映射（p9–p20 → `scripts/pN_gate.sh`，p21 → `tools/deploy/p21_gate.sh`），映射内联在 `check_progress_schema.sh` 的 `WRAPPER_PHASES` 分支，PLAN 不再引入第二常量；`ROLLBACK_RECOMPUTE_PHASES = {p21,p22}` 是 `rollback` token 的追加集（p12–p20 由 `_segment_errors()` 承担，不改 `TOKEN_PHASES`）。
p20 的已记录 gate 未含 `p21-startup-assets`：**不追溯重记**；`p20-startup-assets` 的 `n==m` 仍只指 A17 表行数。

**不可 deferred**：provenance 全 rust、conformance 四零 + 干净检出、A12.10b 差分、fake-engine 性能阈值（含 `loadgen_saturated==false`、
p99 双阈值）、`perf-summary.status==INVALID`（INVALID 还必须重校准后重跑，且不得写进 not-proven 抵账）。`deferred` **只适用于 6 个硬件 smoke case 与真机吞吐**；硬件门 `--results` 的 raw status 只接受 `{PASS,FAIL,BLOCKED,NOT_RUN,RESTORATION_FAILED}`，出现 `DEFERRED` ⇒ rc2（DEFERRED 只由寄存器归一化）。
`write_gate_summary.sh --p21-status PASS --p21-result out/p21-result.json` 用 result 提供 p21 行（**不要求** `out/gate-p21.json` 存在；DONE 另行断言）；`all_green` = p0–p20 行绿 ∧ p21 status PASS ∧ `open hardware==0` ∧ not-proven 不变量——它只是 `out/gate-summary.json` 的字段与 DONE 的一个合取项，**不是** DONE 谓词；DONE 另按 §Acceptance 第 10 条要求已记录 `HEAD:out/gate-p21.json`（`acceptance[].id ⊇ BASE[p21]`）与 `out/gate-p22.json`（`gate_exit==0 ∧ rollback_verified==true`）。
（`--selftest` 反例：聚合含 open hardware + `--p21-status PASS` ⇒ 拒绝；`gate-p21.json` 缺失但 p21-result PASS ⇒ **接受**）。
**`motor-kv-conductor` 的安装路径边界（第 87 轮）**：p21 只断言被测 wheel/venv 内 `motor-*` ELF 存在且 `--version` rc0（id `p21-venv-bins`，marker `P21_VENV_BINS=ok`）；
`/usr/local/bin/motor-kv-conductor` 属 p22 安装态，按 A34.3f 记 `deferred`，**不得**作为 p21 的无条件成功判据；roadmap 的 `test -x` 同一提交删除。
`FAIL|RESTORATION_FAILED` 携带 `deferred_probe` 时忽略 probe、overall 仍 FAIL、rc 1，并在 `out/smoke.json.warnings[]` 写 `{case_id, code:"probe-on-terminal-failure"}`。

**路由承诺关闭（第 95 轮）**：p21 交付 p18 遗留的 7 条路由（`POST /v1/responses`、`POST /v1/messages`、`POST /v1/messages/count_tokens`、
`POST|GET /v1/metaserver`、`POST|GET /agent-status`）并与冻结 Python 逐字节对拍；`p21-route-commitments` = `P21_ROUTE_COMMITMENTS=7/7`
+ 探针 artifact（`out/p21-routes.json@sha256`）；回滚后探针回到 pre-p21（501）。`write_not_proven.sh` 对 `close_by_phase=p21` 的 closed
允许“本次 p21 运行的探针 artifact”；该例外与 `--selftest` 反例由 p21 首批落地。

**roadmap Phase 21 同一提交修正**：目标补“交付并逐字节对拍 p18 遗留 7 条路由（`P21_ROUTE_COMMITMENTS=7/7`）”；批结构维持单批并注明路由交付提交属同一批 `commits[]`；**「硬件五状态」改为「六状态（A33）」**；预估文件补路由实现。

**真机吞吐 not-proven（第 28 轮）**：`out/not-proven-p21.json` 必须含
`{id:"p21-real-device-throughput", phase:"p21", closeable_by:"hardware", hardware_case_id:"real-device-throughput",
status:"deferred", deferred:{decision_id:"<commit>:decisions/2026-11-16-defer-npu-image.md", decided_at:"<ISO8601>",
probe_artifact:"artifact:<path>@sha256:<64hex>", rerun_predicate:"<NPU 910B 机器> → bash tools/deploy/p21_gate.sh --rerun-case real-device-throughput",
owner:"p21"}}`；它不进入 fake-engine 性能门，**不阻塞 p21 PASS / p22 / DONE**，但必须出现在
`out/run-terminal.json.deferred_not_proven[]`。

### §p22 细节

**执行面（唯一）**：p22 全部本地断言在门禁机内执行：`bash workflow/linux-gate.sh --exec tools/deploy/cutover_gate.sh --local-only --out out/cutover.json 2>&1 | tee out/p22-cutover.attempt<N>.log`（host 无 `readelf`/`ldd`/`venv/bin/pip`，不得在 host 执行 `--local-only`）。`cutover_gate.sh` 内部按序调用 `check_wheel_layout_p22.py`、`check_dockerfiles.py`、`check_deps_dag.sh --stage all --current-phase p22 --allow-empty-python`、`wheel_gate.sh`、`p22_local_smoke.sh`、`verify_no_python_process.sh`、`scripts/p22_etcd_readback.sh`（**不得**嵌套 `workflow/linux-gate.sh`），rc = 各步合取，步骤 3–9 由该入口承担。一次运行 = 一棵快照 + 一条 linux-gate evidence 行；`.log` 必须含 wrapper 身份行（`source_head`/`snapshot_sha`/`snapshot_tree`），`out/*.log` 被忽略 ⇒ 记录前 `git add -f`。`readelf -h/-d`、`ldd`、`--version` 断言在 `cutover_gate.sh`（`wheel_gate.sh` 只做成员匹配）。

```bash
# 0) 正控制：command -v python3 readelf ldd pip 与 "${PYTHON_BIN}" -P -c 'pass'；缺任一 ⇒ rc 2 + local open
# 1–2b) 干净 venv 装 wheel（dist 恰 1 个 motor-*.whl，--no-index --no-deps）；import 三断言 + staged 副本三断言（不设 PYTHONPATH）
# 3–8) cutover_gate 内部：wheel 0 .py；find_packages()==[] + wheel-expect-p22 成员集合；Dockerfile 全集−例外==runtime-images；删除集合（motor/** 与 examples/deployer/** 减 A17）
# 9) p22_local_smoke 启动 wheel 内 ELF → verify_no_python_process --strict --require-motor-binary → p22_local_smoke --stop
```

**`BASE[p22]`（9 项，固定，不得删除）**：`p22-wheel-import-fail`/`p22-pythonpath-staged`/`p22-syspath-clean`/`p22-wheel-no-py`/`p22-find-packages`/`p22-binaries-no-libpython`/`p22-binaries-version`/`p22-no-python-process`/`p22-etcd-readback`。

**id → 生产者 → 行首 marker（`BASE[p22]` 9 项固定 + **必需附加** `p22-rollback`；缺一 ⇒ 该 id 无效）**：

| id | 生产者 | 行首 marker |
|---|---|---|
| `p22-wheel-import-fail` | `cutover_gate.sh` | `P22_WHEEL_IMPORT_FAIL=ok` |
| `p22-pythonpath-staged` | `cutover_gate.sh` | `P22_PYTHONPATH_STAGED=ok` |
| `p22-syspath-clean` | `cutover_gate.sh` | `P22_SYSPATH_CLEAN=ok` |
| `p22-wheel-no-py` | `check_wheel_layout_p22.py` | `P22_WHEEL_NO_PY=ok` |
| `p22-find-packages` | `check_wheel_layout_p22.py` | `P22_FIND_PACKAGES=empty` |
| `p22-binaries-no-libpython` | `cutover_gate.sh` | `P22_BINARIES_NO_LIBPYTHON=ok` |
| `p22-binaries-version` | `cutover_gate.sh` | `P22_BINARIES_VERSION=ok` + `P22_BINARIES_MEMBERS=exact` |
| `p22-no-python-process` | `scripts/verify_no_python_process.sh` | `P22_NO_PYTHON_PROCESS=ok:strict=1:require_motor=1` |
| `p22-etcd-readback` | `scripts/p22_etcd_readback.sh` | `P22_ETCD_READBACK=ok` + `P22_ETCD_CASES=<n>`（n≥200） |
| `p22-rollback`（附加） | `tools/deploy/cutover_gate.sh --rollback-local` | `P22_ROLLBACK_MAIN=0` |

**成员与删除集合**：`cutover_gate.sh` 读 `capabilities/wheel-expect-p22.json`，断言 `venv/bin/motor-*` 基名集合 == `required_members`（10 条带版本字面）基名集合，打印 `P22_BINARIES_MEMBERS=exact`；`check_wheel_layout_p22.py` 只做 AST（不读 wheel RECORD）。删除集合 = `git ls-files 'motor/**/*.py'` 为空 ∧ `examples/deployer/**/*.py` 减 `fixtures/a17-exempt-path-set.txt` 为空；`P22_DELETION_SET` 不是任何 id 的 marker。Dockerfile 去源码化由 `cutover_gate.sh` 调 `check_dockerfiles.py --decision <decisions/...>`（dev 镜像例外必须有指名 `docker/mindie-motor-vllm/master/Dockerfile` 的可解析 decision）。

**deferred 登记（`DEFERRED[p22]` 固定 5 项）**：`p22-image-import-fail`/`p22-image-binaries`/`p22-image-smoke`/`p22-image-rollback-rto`/`p22-image-etcd-readback`。`cutover_gate.sh` 只写 `out/cutover.json`（键 `items`，每项五字段）；probe 是**独立** artifact `out/p22-image-probe.attempt<N>.log@sha256:<hex>`（`command -v docker/podman`、`docker image inspect` 原始输出），**不得**复用 gate 的 `--artifact`。登记：`bash scripts/write_not_proven.sh --phase p22 --from out/cutover.json --out out/not-proven-p22.json` → `bash scripts/write_not_proven.sh --phase p22 --check`；`items[].id == DEFERRED[p22]` 且全部 `status=deferred`。

**`out/gate-p22.json` 的唯一产生命令**（记录前 `git add -f` 两个日志；`commits[]` = 全部 p22 归属交付提交，按时间序，含 `4c577976` 与删除提交）：
`bash scripts/record_phase_gate.sh --phase p22 --gate-rc 0 --rollback-rc 0 --env linux-gate --runner linux-gate --host 139.9.119.219:41842 --rustc 1.95.0 --source-head <sha> --snapshot-sha <sha> --snapshot-tree <tree> --started-at <ISO8601Z> --artifact out/p22-cutover.attempt<N>.log@sha256:<hex>`
`--commit <p22-commit-1> ... --commit <p22-commit-k> --rollback-reverted <k> ... <1> --rollback-verified-for <p22-commit-k> --rollback-log out/p22-rollback-local.attempt<N>.log@sha256:<hex> --acceptance p22-wheel-import-fail=artifact:<log>@sha256:<hex> ... --acceptance p22-rollback=artifact:<rollback-log>@sha256:<hex>`（逐条覆盖 9 项 + `p22-rollback`）。

**回滚**：`bash tools/deploy/cutover_gate.sh --rollback-local --from-sha <每个 p22 提交> --out out/p22-rollback-local.attempt<N>.log`，逐 sha `REVERT_OK <sha> revert_rc=0` 并打印 `P22_ROLLBACK_MAIN=0`；`rollback_reverted[]` = `commits[]` 逆序完整覆盖；`HEAD == commits[-1]` 时直接在 HEAD 上 revert，否则用 `git worktree` 合成 base（同 p21）。记录后断言 `out/gate-p22.json.gate_exit==0 ∧ rollback_verified==true`；`--local-only` rc0 但未记录 gate ⇒ p22 不计绿。

p22 ∈ `PRODUCT_TREE_PHASES`（`record_phase_gate.sh:1002` 与 `check_progress_schema.sh:129` 同字面），判据路径集 = 7 项 + `motor` + `examples`；`--audit` 对 p22 显式豁免：只打印 `AUDIT_EXEMPT=p22`、不重算审计 token（`AUDITED_PHASES` 保持 p9..p21，`AUDIT_SUMMARY phases` 仍为 13）。p22 的 `{evidence-tree,rollback,product-tree,commit-set}` 四项重算、`PHASE_MARKERS` 的 10 个 `p22-*` 键（含 `p22-rollback`）与 `PHASE_BASE["p22"] == commits[0]^` 是**开工前置义务**：记录前落地独立于审计循环的 `_p22_exempt_errors()`（第四项用 `B=PHASE_BASE["p22"]`、`H=commits[-1]` 重算 `CAND_fail ⊆ commits[] ∪ rollback_extra_commits[]`）与逐 id 的 `--selftest` 反例（缺该 id 的 marker ⇒ 该 id 被拒）。`DONE` **不得**读作「生产就绪」。

**开工顺序**：提交 harness（`scripts/{acceptance_selftest,record_phase_gate,verify_no_python_process,check_deps_dag}.sh` + `check_progress_schema.sh` 的 18 项清单）→ `rust_ci.sh` 空树档 → 按 §p0 (v) 重记 `out/gate-p0.json` 并重跑一段回滚 → 记录 `out/gate-p22.json`；harness 树不干净（`git status --porcelain -- scripts/ tools/deploy/` 非空）不得产证据。

**Dockerfile / wheel 布局**：`capabilities/runtime-images.txt` 全集必须安装**预构建** `dist/motor-*.whl`；禁止镜像内 `git clone` / `bash build.sh` / `COPY motor` / `COPY examples` / `pip install -e`；`docker/mindie-motor-vllm/master/` 为 dev 镜像（`scope-residual`，owner p22 + 可解析 decision）。`check_dockerfiles.py` 断言「`docker/**` 全集 − 例外 == runtime-images.txt」，`--selftest` ≥3 fixture（clone / COPY / wheel-only → rc 1/1/0）。`setup.py` 保持 `name="motor"`、`packages=[]`，`motor-*` ELF 走 `scripts=[...]`（成员 `.data/scripts/motor-*`），数据走 `data_files`；`/opt/motor` 只由 Dockerfile 步骤或 image-deferred 断言承担。

`fixtures/a17-exempt-path-set.txt` 是 A17 豁免路径的**显式枚举**（每行 `path|处置|owner`，比较前 `cut -d'|' -f1 | sort -u`），p22 断言 `examples/deployer/**/*.py` 减去该集合为空。**`tests/**` 的删除不属于 Goal/DONE**：不得作为 p22 判据。A17 机器校验：`capabilities/python-exempt.txt` 只允许第三方载荷；`verify_no_python_process.sh` 的 strict 采样 + 逐条 `owner`/`argv` 机检。`memcache_meta_service.py` 由 p20 资产清单处置（Rust bin / 第三方载荷 / p22 删除），任何豁免必须是第三方且带触发配置、精确 argv、fail-closed 证明。

### Phase 依赖注记

- **p11 → p5**：workspace 构建顺序/夹具；p11 代码零依赖 `mindie-workload-shm`（门禁已含）。
- **p20**：`Depends = p3 p4 p19`；门禁测试依赖 p19 交付的 `motor-deployer`（`[packages."motor-deployer"].phase = "p19"`）；
  同在 W5、**不改 Wave**；不新增 `p6/p8/p17/p18` 边（role 门禁由 p1 的 `scripts/motor-run` 解开）。
- **p21**：依赖 `p7 p10 p18 p19 p20`；p22 唯一后继。
- **p19 收口前置**：`Depends` 仍为 `p3 p4`；`resolution-audit --current-phase p19` 的 `<=` 语义使其必须等 p17 交付
  `motor-coordinator-api`。**不加依赖边**（跨 Wave），p17 交付前记 `blocked` + `p19-c1`（`close_by_phase=p19`，
  `owner=motor-coordinator-api`，解锁前置写 `item` 散文）；p20 在 p19 `done` 前不得开工。
- **p11 收口前置**：`Depends` 仍为 `p2 p3 p5`；必须等 p8 交付 `motor-controller`。**不加依赖边**（跨 Wave），
  记 `blocked` + `p11-c1`（`close_by_phase=p11`，p8 交付写 `item` 散文）；roadmap 关键路径必须写 `p4 → p8`。
## Constraints

### 布局与依赖

- **A1** 根级 Cargo workspace 唯一；新代码只放 `crates/`（members 用 `crates/*` glob）； `motor/kv_conductor` 与 `motor/coordinator/workload_shm_rs` **原路径不动、不改名、不搬目录**；
  生产 crate 共 17 个（`crates/*` 15 个 + 2 个既有：`kv-conductor`、`mindie-workload-shm`）+ 1 个 test-only `motor-conformance`； 新增叶子 crate `motor-log`（p3 批 A）与 `motor-api-client`（p4 批 B）。
  **`motor-coordinator` 不是 crate**：`bin/motor-coordinator` 是 `motor-coordinator-api` 的 bin target（见交付表）；树内无 `crates/motor-coordinator/`（第 100 轮核实，该登记与本节冲突）。删除该登记时**同一提交**同步 `check_deps_dag.sh --selftest`、`acceptance_selftest.sh` 与 `check_progress_schema.sh` 中的期望计数/集合字面（若有），否则视为方案未落地。
  `scripts/motor-run` 是**启动路径 shell 分派器**，不是生产 crate。**例外**：`kv-conductor` 的 **bin target 改名**为 `motor-kv-conductor`（package 名与源码路径不变），p0 交付 + 门禁。
- **A2** 依赖严格向下，`cargo metadata` 白名单**双向精确比对**（缺边与多边都 FAIL）：
  - `motor-types` / `motor-sys` 无内部依赖；`motor-log → motor-types`；`motor-protocol → motor-types`； `motor-config → motor-types, motor-log`；
    `motor-rt → motor-types, motor-protocol, motor-config, motor-log, motor-sys`； `motor-api-client → motor-types, motor-protocol, motor-config, motor-rt`；
    `mindie-workload-shm` 零内部依赖；`kv-conductor` 无内部依赖； `motor-node-manager` / `motor-controller` / `motor-deployer → motor-rt, motor-config, motor-types, motor-protocol, motor-api-client, motor-sys`；
    `motor-coordinator-domain → motor-types, motor-protocol, motor-config`；
    `motor-scheduler → motor-coordinator-domain, mindie-workload-shm, motor-types, motor-protocol, motor-config, motor-rt, motor-api-client`；
    `motor-router → motor-coordinator-domain, motor-types, motor-protocol, motor-config, motor-rt`； `motor-metrics → motor-types, motor-protocol, motor-config, motor-rt, motor-api-client`；
    `motor-coordinator-api → motor-router, motor-metrics, motor-scheduler, motor-coordinator-domain, motor-types, motor-protocol, motor-config, motor-api-client, motor-rt, motor-sys`；
    `motor-coordinator-api` 已在上行列出（Coordinator 侧无第二个聚合 crate）。
  - **禁止**：lib → bin；组件 crate ↔ 组件 crate；`mindie-workload-shm →` 任何 motor crate；任何生产 crate → `motor-conformance`。
  - **test-only crate 的边必须显式声明（第 76 轮）**：`capabilities/deps-allowlist.toml` 的 `[allowed]` 必须含 `motor-conformance` 键；`check_deps_dag.sh --stage cargo-exact` 对 test-only crate **缺键 ⇒ FAIL**（不得 `continue` 静默跳过），`--selftest` 加“test-only 新增未声明 dev-dep ⇒ FAIL”“test-only 直接依赖 `resolve_by_phase > --current-phase` 的 crate ⇒ FAIL”两反例；p15 同一提交登记 `motor-conformance → motor-router`（`dispatch_replay` 的唯一授权边）。
  - **再导出**：外来 DTO 不得仅靠 `pub use` 规避直连边；确需再导出必须在 `[[reexport]]` 逐条登记（来源 crate、符号、理由、owner、 `review_by_phase`）。机检：`check_deps_dag.sh --stage reexports` 扫描 `pub use <crate>::`，未登记且非允许边 → FAIL；
    `acceptance_selftest.sh` 加“未登记再导出必须 FAIL”反例。禁止只写“否则门禁 FAIL”而无读取方。
  - **`[[python_import_resolution]]`（第 11 轮定义；第 21 轮加注册期不变量）**：仅用于 p0 的 Python import 现状映射， 每条必须有 `from / to / reason / resolution / resolve_by_phase / owner`。
    `resolve_by_phase` 的定义是“**该 resolution 的目标 crate（`to`）必须已在该 phase 交付**”， **不是**“Python import 边已消失”，**也不要求 `from` 侧 crate 已交付**（第 21 轮明确否决 `max(phase(from), phase(to))`）。
    `check_deps_dag.sh --stage resolution-audit --current-phase pN` 对每条 `resolve_by_phase <= pN` 断言：
    (i) `to` crate 已是 `cargo metadata` 的 workspace member；(ii) `deps-allowlist.toml [packages].<to>.phase <= pN`；不通过 → FAIL。 **注册期可行性不变量（第 21 轮，无条件、先于 `--current-phase`）**：每条条目必须满足
    `phase(resolve_by_phase) >= phase([packages].<to>.phase)`；违反者在 `check_deps_dag.sh` 的 `resolution_field_violations` 中报 rc≠0（schema 违规，与“到期未 audit”分开），`--stage resolution-audit` 不带
    `--current-phase` 时也执行；`--selftest` 与 `acceptance_selftest.sh` 各加“deadline 早于目标 crate 交付 phase → FAIL”反例 与“deadline 等于目标 phase → 通过”正例。
    原 `--stage python-imports` 是 **p0 快照不变量**：只验证
    302 文件 import ∈ `[allowed]` ∪ resolution，不带 `--current-phase`。
  - **p22 空树**：唯一合法调用 `bash scripts/check_deps_dag.sh --stage all --current-phase p22 --allow-empty-python`（`--stage python-imports` + `--current-phase` 是脚本直接 rc 2 的非法组合；`--allow-empty-python` 必须带 `--current-phase`，且空树谓词要求 `current_raw=="p22"`）；仅当 `git ls-files 'motor/**/*.py'` 为空时 rc 0；空树不带旗标 → FAIL；
    非空树带旗标 → FAIL；CLI 级反例进 `acceptance_selftest.sh`。**p22 同一提交给 `rust_ci.sh` 增加空树档**（检测空树后自动 `--allow-empty-python --current-phase p22`；否则 p0 重记的 linux 腿不可完成）。`motor-node-manager → motor-sys` 的 resolution 因 A2 已补直连边而**删除**。
  - **resolution 语义（第 27 轮，R27-3/R27-14）**：`--current-phase pN` 的 `resolve_by_phase <= pN` **保持不变**（**不**改成 `==`；改成 `==` 会把 deadline 检查整体推迟到 p21，削弱“无 overdue resolution”不变量）。
  - **allowlist 顶层键集合**由 structure 档机检：恰为 `{schema, packages, allowed, banned, python_import_resolution, feature_gate, reexport}`； 末尾注释块必须移出任何表作用域（TOML `[[table]]` 之后的键会归入该表）。
  - **A2 边清单 ↔ `[allowed]` 机读镜像**：逐边相等，由 `check_deps_dag.sh --stage plan-edges` 机检；不一致时 **PLAN 优先** 并在同一提交修 TOML；反例（PLAN 多一条边 → FAIL）进 `acceptance_selftest.sh`。
  - **`cargo-exact` 语义**：只对**已存在**的 crate 做双向精确比对；crate 是否存在由各 phase 的 `cargo test -p` 兜底。
    **登记侧下界（第 100 轮）**：`[packages]` 中 `kind=production` 且 `phase <= 最早未 done phase` 的键若无 `crates/<name>/Cargo.toml` ⇒ FAIL（`--selftest` 反例）。
    `[packages."motor-coordinator"]`、`[allowed]."motor-coordinator"`、`[banned].component_crates` 中的该键与 `check_deps_dag.sh` 的 `COORDINATOR_SIDE` 展开按 `motor-coordinator-api` 收口，同一提交在 `decisions/` 留记录（文件名由该提交选定、须可 `git cat-file -e` 解析）；p18 **不重记**（其 acceptance id 不含该集合等式）。
- **A3** 唯一事实源：跨层共享的 pydantic 请求/资源 DTO（`RequestInfo` / `TokenizedRequest` / `RequestResponse` / `ErrorResponse` / `Instance` / `Endpoint` 等）→ `motor-types`；帧编码/解码、topic、`/query` msgpack、HTTP 错误体生成器 →
  `motor-protocol`；SHM 布局与 offset → `mindie-workload-shm`；配置模型/默认值/role SHM 常量 → `motor-config`；
  CPython repr checksum → `motor-rt::etcd`；日志格式化/字段表/文件名/轮转 → `motor-log`；`Metric`/`MetricType` → `motor-types`。 业务 crate 内不得重定义上述任何一项。**A3 的可执行化（第 55 轮）**：`HTTP 错误体生成器` 只允许存在于 `motor-protocol::http_error`（`detail_body`/`error_body`，键序冻结）；`motor-router` 等业务 crate 必须调用它，**不得**自建 `{"error":{message,type,code}}` 或 `{"detail":…}` 的第二份生成器。
  若 p14 需要非字符串 `detail`（FastAPI 422 形态），允许在 `motor-protocol` **向后兼容追加** `detail_body_value(&serde_json::Value)`（属 p2 契约 crate 的加性扩展，不重开 p2 批），由 p14 fix-up 的**同一提交**交付，并写一条**同一提交入库**的 `decision` 记录；**不得**先在业务 crate 造第二份再“等以后统一”。
  机检 = `p14-a3-error-body-reuse`：对 `crates/motor-router/src/**` 负枚举上述两类字面构造（命中 ⇒ FAIL），且 `grep -c 'motor_protocol::http_error'` ≥ 1；反例进 `scripts/p14_gate.sh --selftest`。
- **A4** `unsafe` 政策：除 `mindie-workload-shm`（C ABI）与 `motor-sys` 外全 crate `#![forbid(unsafe_code)]`； 每个 `unsafe` 块必须带 `// SAFETY:` 说明；allowlist 入库，`rust_ci.sh` / 本地门禁校验新增块有说明。
- **A5** feature 默认集不得新增系统级本地依赖；`k8s`/`etcd`/`kafka`/`runtime`/`obfuscation-sdk`/`obfuscation-reject` 必须 opt-in。
  **`runtime`（第 42 轮）**：`crate="motor-scheduler", feature="runtime", owner_phase="p12", default=false`（`dep:zmq`，阻塞 libzmq 传输；p13 用默认 feature）；必须在 `[[feature_gate]]` 登记，并由 p12 批 1 的**同一提交**写入 `capabilities/deps-allowlist.toml`（该路径不得走 R38-12 的 gate-script-only 豁免）；未登记而 crate 声明该 feature ⇒ `--stage features` 在所有 phase 变红；p12 门禁必须含 `bash scripts/check_deps_dag.sh --stage features --current-phase p12`。
  `obfuscation-sdk` 默认关闭。**语义（第 55 轮定稿，不得改回“开启即放行”）**：在 FFI spike 落地前，该 feature **不解除** fail-closed —— `ensure_obfuscation_supported(true)` 在 feature 开启时仍返回 `Err(OBFUSCATION_UNAVAILABLE_MESSAGE)`；只有当真实 loader（`dlopen` + 与冻结 Python 参考的行为对拍）与本条修订**同一提交**交付时，才允许把该 feature 重新定义为“放行”。
  正向用例必须断言 `Err`（当前实现里的 `obfuscation_is_allowed_with_the_opt_in_sdk_feature` 属实现偏离，须在 p14 fix-up 改）；配置命中即 fail-closed。
  **`obfuscation-reject`（第 21 轮，R21-7）**：默认关闭的**负向测试开关**，owner = p14，必须在 `[[feature_gate]]` 登记（`crate="motor-router", feature="obfuscation-reject", owner_phase="p14", default=false`）；未登记而 crate 声明该 feature 会让 `--stage features` 在所有 phase 变红。
- **A20/A30/A31** 依赖纯度双门禁：`motor-coordinator-domain` 的第三方树不得含 tokio/reqwest/hyper/zmq/openssl/rusqlite；`motor-api-client` 不得依赖任何组件 crate；库 crate 只允许 `tracing` facade。
  **唯一谓词模板（第 27 轮，R27-18）**：纯度断言统一为三步——(i) `cargo tree ... > out/<name>-tree.log 2>&1` **单独落盘并显式断言 rc0**；(ii) 直接边 `--depth 1 --prefix none`，过滤 `^motor-`、去掉版本/路径/`(*)`、`sort -u` 后与期望集合 `diff -u` 为空；(iii) 对已捕获的完整树做负枚举 `^motor-(deployer|coordinator|controller|node-manager|scheduler|router|metrics)`。
  **`! cargo tree ... | grep -q` 与 `test -z "$(cargo tree ...)"` 单独使用不构成证据**（cargo 失败时空输出/取反会假绿）。p4/p5/p11 必须用模板；p2/p3 的既有内联形态 **grandfather**（直连边以 `check_deps_dag.sh --stage cargo-exact` 为准）；helper 化（`scripts/check_purity.sh`）延后到 p21 重构，不作为本 phase 验收。
  **acceptance id 基础集合（第 42 轮，固定；每个新增具名 target 追加 `p11-<target>`）**：`p11-domain-tests`/`p11-conformance-tests`/`p11-purity-tree`/`p11-purity-direct`/`p11-purity-forbid`/`p11-resolution-audit`/`p11-not-proven-check`/`p11-gate-selftest`/`p11-rollback`/`p11-rust-ci`；`acceptance_selftest.sh --audit` 断言基础集合 ⊆ 已提交 `HEAD:out/gate-p11.json` 的 `acceptance[].id`。

- **A26** 工具链与产物：`rust-toolchain.toml` 的 `channel` **允许 `stable`**，但 `rustc --version` / `cargo --version` 必须命中 `1.95.0` 前缀断言；该放宽由 `a6a89508`（第 16 轮 PLAN 修订提交）承载，登记为
  `decision:a6a89508:PLAN.md#A26`（可 `git cat-file -e` 解析，无需新增 decision 文件）； 全 crate `edition = 2021` + `Cargo.lock` 入库 + 全程 `--locked`；
  **`git diff --exit-code HEAD -- Cargo.lock` 挂进 `rust_ci.sh`**（无 `HEAD` 的版本不算）；lock 变更随 phase 提交， 禁止手改版本号凑绿；反例（篡改 lock 版本 → 门禁 FAIL）进 `acceptance_selftest.sh`。
- **A27** 路径二分与产物格式：源码/仓库路径冻结（A1）与安装路径（`/usr/local/bin`、`/opt/motor`）在 p22 切换； **产物格式规范在 p0 定死**（纯数据 wheel 的 schema），**`find_packages()==[]` 是 p22 断言**；
  p0 的 wheel 仍含 Python 包，不得把 p22 断言前移成 p0 门禁。`motor-conformance` 与所有 dev 工具不入镜像与发布产物。
- **A39** 批结构纪律：批只在其 phase 内存在，不产生批级 DAG 边；一个 phase ≤3 批、≤12k LOC； 每批独立 Success Criteria + 独立 PROGRESS 行；同 crate 的多 phase 用默认关闭的 feature 隔离：
  p6/p7=`aux`、`motor-scheduler` 的跨 phase feature 是 `runtime`（**owner = p12**，`default=false`；p13 用默认 feature）；
  **p12 批 2 的纯逻辑模块（`session_affinity(_shared)`/`agent_hint_*`/`dp_stats`/`kv_usage`/`scheduler_metrics`） 必须在默认 feature 下可编译，不得放进 `#[cfg(feature="runtime")]`**，只有触及 `zmq` 的适配层可 gated（§p12 细节）、
  `motor-controller` 的跨 phase feature 是 `k8s`（**owner = p9**，与 `capabilities/deps-allowlist.toml` 的 `owner_phase="p9"` 一致；p8 **不** feature-gate 代码）、
  **`tools` 的 owner = p20**（p19 只定义默认关闭）、p20 批 B=`kafka`、**p14=`obfuscation-reject`（第 21 轮，仅负向测试）**。 **p10 的 feature 边界（第 40 轮定稿）**：`motor-controller` 的纯故障证据类型模型位于 `crate::fault_types`
  （无任何 feature 门控），`fault`（watch/ConfigMap/FaultManager）仍由 `#[cfg(feature = "k8s")]` 门控； p10 策略层**只**消费 `fault_types`，门禁用默认 feature，**不加** `--features k8s`。`k8s` 的 owner 仍是 p9。
  若未来某个 p10 模块必须引用 k8s-gated 类型，必须在同一提交把该门禁改成 `--features k8s`、回写本条与 roadmap， 不得默认“p8 起就 gate”。`check_feature_gating.sh` 对 crate 根 `cfg` 的断言（`fault` gated、`fault_types` 不 gated）
  是本条的唯一机检，反例进 `--selftest`。 p19 必须在批 1 定义 `tools`/`kafka` 默认关闭并 `--no-default-features`；`tools` 的 `owner_phase` 记 **p20**
  （`capabilities/deps-allowlist.toml` 与 `crates/motor-deployer/Cargo.toml` 注释**同一提交**改），p19 不承担 `cargo test -p motor-deployer --features tools` 的正向门禁；
  **p20 依赖 p19**（`motor-deployer` 交付前置；同 W5，不改 Wave），不新增 `p6/p8/p17/p18` 边。 **p0 的 17 个既有 stage 必须归并为 3 批**，不得以“十项交付”名义无限扩张；`record_run_terminal.sh` 归入 p0 批 3，
  **不得新增第 4 批**（第 13/14/19/21 轮的 fix-up 同样不新增批次）。

### 运行时与回滚

- **A6** 冻结面：SHM schema 5 / ABI 3 与三个 SHM 名、role SHM 名/size/三字节语义/stale 5s、ZMQ socket 名 / 3 topic / 1024B 分帧 / 请求类型枚举、ETCD key 与 checksum 字节、`user_config.json` 字段名与默认值、HTTP 路径/状态码/按分支错误体、
  退出码、日志 grep 锚点、CLI 参数名与默认值、`/metrics` 指标名与标签。**bin/进程文件名不在 A6 冻结面**。
- **A7** Coordinator 多进程拓扑冻结：`daemon(1) + mgmt(1) + obs(1) + infer(N)` 各自独立 OS 进程；逐进程 `SO_REUSEPORT` 独立 bind；per-worker metaserver 端口 `base+i`；workload/kvusage/schedmetrics SHM 由 mgmt 创建且名字含 PID；
  `ppid != daemon_pid → 不健康`；5 次/分钟重启限流按 name 计数；启动 Mgmt→Obs→Infer、停止逆序、三阶段终止（TERM→join 10s→KILL）。
- **A8** 运行时开关（全名，穷举）：`MOTOR_RUNTIME` / `MOTOR_RUNTIME_<COMPONENT>`（`COORDINATOR|CONTROLLER|NODEMANAGER|DEPLOYER`）/
  `MOTOR_RUNTIME_COORDINATOR_ROLE=python|daemon|obs|mgmt|infer` / `MOTOR_RUNTIME_STRICT` / `MOTOR_RUNTIME_BIN_DIR` （仅测试与本地解析路径；**不是** phase 开关，不改变默认运行时）。**新增运行时环境变量必须先登记进本节**。
  迁移期默认 `python`；**未设置 `MOTOR_RUNTIME_STRICT` 时默认 `0`**（WARN + 回退；p1 冻结）；`STRICT=1` → 硬失败。 **`STRICT` 不选择 runtime**：任何“必须跑 Rust”的门禁必须显式写 `MOTOR_RUNTIME=rust` / `MOTOR_RUNTIME_<C>=rust`
  **且** `MOTOR_RUNTIME_STRICT=1`，并断言 provenance 的**对应组件行或角色行**。 provenance schema：`components.<component>.{actual,degraded,binary_sha256}`；coordinator 必须另有
  `roles.{daemon,obs,mgmt,infer}` 同构行；`skips: string[]`。`daemon_pid` 走 argv。 **provenance 新鲜度（第 27 轮，R27-15）**：`out/runtime_provenance.json` 当前无 `generated_at`/`source_head`，任何
  pytest 会话都会重写它，陈旧文件可让 rust-only 门禁假绿。**rust-only 门禁在断言 provenance 之前必须证明该文件由
  本次运行写出**：`python -I -c 'import os,sys;sys.exit(0 if os.stat("out/runtime_provenance.json").st_mtime>=float(sys.argv[1]) else 1)' "$GATE_START_EPOCH"`，
  并把该行作为 `env:` / `artifact:` 证据写入 gate 日志。p1 fix-up 版（schema 增 `generated_at`/`source_head`， `assert_runtime_matrix.sh --source-head`）延后到 p21 前（记 deferred）。
  **角色翻转不变量（第 13 轮，否决“组件级 execv”读法；第 78 轮补机检）**：
  1. `MOTOR_RUNTIME_COORDINATOR_ROLE` 选择**由角色适配器（`SubprocessRoleAdapter`）接管的角色**，**不选择 daemon 入口**； 当 `ROLE ∈ {obs,mgmt,infer}` 时，coordinator 入口**必须**仍是 Python daemon，由 daemon 按 `roles.<role>.actual`
     启动对应 Rust 角色；该情形下 coordinator 的组件级 `execv` **禁止**。`scripts/motor-run --component coordinator --role <r> --print-entry` 必须输出 `python -m motor.coordinator.main` 且**不含** `motor-coordinator`（负断言，
     由 `dispatcher_contract` 与 §p1 细节 (4)(6) 机检）。p17 已交付该负断言；p18 批 B 起由 `coordinator_role_entries.daemon.rust` 决定组件入口是否 execv（见下「唯一映射源」）。
  2. 只有当映射把 `daemon` 条目解析为 Rust bin（p18 批 B 的状态迁移）时，`scripts/motor-run --component coordinator` （无 `--role` 或 `--role daemon`）才允许选 `motor-coordinator`。p17 不得通过组件级替换伪装“角色已翻转”。
  3. `ROLE=python` = 全 Python（不做角色适配）；`ROLE=daemon` **合法**，其 Python/Rust 由映射的 `daemon` 条目决定； p18 批 B 之前该条目必须是 `python_module`。`MOTOR_RUNTIME_COORDINATOR_ROLE=python` 时四角色行 `actual`
     必须全为 `python`；`motor/_runtime_switch.py` 的角色选择必须与该语义一致，并由 `tests/contract/test_runtime_switch_contract.py` 的正反例（批 A 矩阵 / 批 B 矩阵 / `ROLE=python` 全 python）证明。
  4. **provenance 权威行（第 21 轮；第 78 轮“两行合取”；第 85 轮收窄）**：rust-only 门禁**只断言本批被翻转的角色行** （p17 批 A obs / 批 B mgmt；p18 批 A infer / 批 B 四行），A8.4 的完整矩阵由**同一 gate 的 evidence 行合取**证明；
     **不得**把 `MOTOR_RUNTIME_COORDINATOR_ROLE` 扩展为集合。每条 rust 行必须 `degraded is false` 且 `binary_sha256` 非空。 `components.coordinator.actual` **由 daemon 行派生**，不得作为“整组件已 Rust”的证据；p17 的回滚 drill 是**演练**。
  5. **A8.4 按批期望矩阵（唯一定义，第 90 轮补；p17/p18 共同引用）**：p17 批 A = `roles.obs=rust`、 `daemon/mgmt/infer=python`；p17 批 B = `roles.mgmt=rust`、`daemon/infer=python`（与批 A 行合取即完整矩阵）；
     **p18 批 A** = `roles.infer=rust`、`daemon/obs/mgmt=python`；**p18 批 B 起为状态迁移**： `coordinator_role_entries.daemon.rust=="rust_bin"` 时，Rust daemon 拉起 obs/mgmt/infer 三适配器，
     四角色行均为 `rust`（`roles.*.binary_sha256` 非空、`skips` 为空），`MOTOR_RUNTIME_COORDINATOR_ROLE` 不再是四角色行的约束源；`components.coordinator.actual` 恒由 daemon 行派生。`ROLE=python` 一律全 python。
     p17 的逐批语义不因本项改变；p21 的 all-rust 断言按本项取值。任何 rust 行必须 `degraded is false` 且 `binary_sha256` 非空。
  **启动分派器**：`scripts/motor-run --component {coordinator,controller,node-manager} --role ...` 按 A8 选择 Python 入口或 Rust bin； p22 删除其 Python 分支。分派器置启动扫描目录外，且是 roles/yaml 唯一允许 emit 的入口。
  **唯一映射源（p1 冻结，不得双写）**：`capabilities/runtime-dispatch.json`，schema 至少 `{schema, components.<c>.{python_module,rust_bin}, coordinator_roles, coordinator_role_entries.<role>.{python,rust},
  role_values, strict_default, rust_bin_dirs}`；`coordinator_role_entries` 中 `obs|mgmt|infer` 的 `rust` 值必须是
  “Python daemon + Rust 角色”（`role_adapter_rust`）；`daemon` 的 `rust` 值在 **p18 批 B 之前必须是 `python_module`**， p18 批 B 起才允许 `rust_bin`。该键由 p17 交付（schema 1 只有 components/coordinator_roles/role_values）；
  `crates/motor-conformance/tests/dispatcher_contract.rs` 与 `tests/contract/test_runtime_switch_contract.py` 断言文件 ↔ `--print-entry` 逐项相等（含 `--role obs|mgmt` 负断言）；schema 演进必须写 `decisions/` 记录
  （old/new/理由），不得靠 roadmap 或新脚本默认。**p18 批 B 的义务**：`scripts/motor-run` 与 `motor/_runtime_switch.py` 必须读取 `coordinator_role_entries.daemon`，未登记 role 一律 fail-closed。
  `scripts/motor-run`、`scripts/assert_runtime_matrix.sh` 与全部门禁**只读该文件**；未登记的 component / role → 非零退出。 **deployer 入口不经分派器**：`motor-deploy` / `motor-probe` / `motor-prestop` 由 p19/p20 直接替换，
  并在 p20 的启动路径资产清单逐项登记。
- **A9/A32** 每个 phase 一条可执行门禁 + 一条回滚动作及验证命令；回滚是进程重启级（实测 RTO ≤120s）； 门禁与回滚的 rc 必须经 `record_phase_gate.sh` 落 `out/gate-pN.json`。**gate schema（第 12 轮；第 16/19/21 轮补齐）**：
  ```json
  {"phase":"pN","gate_exit":0,"rollback_verified":true,"rollback_exit":0,"rollback_reverted":["<sha>"],
   "rollback_verified_for":"<sha>","rollback_extra_commits":[{"sha","reason","decision"}],"evidence_commits":[{"sha","reason"}],
   "rollback_segments":[{"commits":["<sha>"],"base":"<sha>","log_artifact":"<path>@sha256:<hex>"}],
   "env":"host"|{"kind":"linux-gate","runner":"linux-gate","host":"139.9.119.219:41842","rustc":"1.95.0","source_head":"<sha>","snapshot_sha":"<sha>","snapshot_tree":"<tree>","started_at":"<ISO8601Z>","finished_at":"<ISO8601Z|null>","artifacts":[{"path","sha256","platform","source_head","snapshot_sha","snapshot_tree"}]},
   "evidence":[{"kind":"host"}|<linux-gate 对象>],"acceptance":[{"id","evidence":"artifact:<path>@sha256:<hex> | host:<path>@sha256:<hex> | gate: pN"}],
   "env_evidence":["VAR=VALUE"],"commits":["<sha>"],"junit_sha256":"<hex|null>","junit_commit":"<sha|null>","generated_at":"..."}
  ```
  - `env` / `evidence[]` 不得是自报散文；每条 artifact 必须登记 `{path,sha256,platform,source_head,snapshot_sha,snapshot_tree}`；
    **linux-gate 行必须有 ≥1 个 artifact**，且必须校验存在、sha256、`source_head`/`snapshot_sha`/`snapshot_tree`/`rustc`/`started_at` 齐全； **host 行不得带 artifact**；同一 gate 允许 host 行与 linux-gate 行并存。
    **`env_evidence[]`（R38-9，第 38 轮）**：顶层数组，元素为 `VAR=VALUE`，与 `acceptance[].evidence` 的 `env:` 简写等价； `record_phase_gate.sh --env-evidence` 写出，缺失任一被声明的变量 ⇒ 记录无效（p7 起对 rust-only 门禁强制）。
  - **pytest 腿归属**：`artifacts[]` 已含 `platform=linux` 的 junit 时，`junit_sha256` / `junit_commit` **必须为 null**； 非 null 时必须要求 `out/pytest-<phase>.meta.json` 存在且 `meta.commit_sha == source_head`。
  - **逐验收项证据**：phase Acceptance 的每一条至少有一个可解析证据指针（`artifact:` / `host:` / `gate: pN`）， 写入 `acceptance:[{id,evidence}]`；任一条缺指针 ⇒ 记录无效。所有 gate 必须带 `schema>=3` 与 `acceptance[]`；
    缺 `schema` 或 `schema<3` 一律无效（无 grandfather 豁免）。`acceptance_selftest.sh` 加反例。
  - **`decision:` 不是 acceptance 证据（第 21 轮，R21-2）**：`acceptance[].evidence` 只允许 `artifact:<path>@sha256:<hex>` / `host:<path>@sha256:<hex>` / `gate: pN`；写 `decision:` ⇒ 拒绝。
    `artifact:` 所指路径必须位于 `out/` 下（junit / JSON / log），**`decisions/**` 不得作为 acceptance 证据** （`acceptance_selftest.sh` 必须含 `decision:` 反例与 `artifact:decisions/...` 反例）。crate 归属、工具链放宽等
    说明性记录只作可审计引用（如 `decisions/p4-crate-map.md#p4-crate-map`、`decision:a6a89508:PLAN.md#A26`）， **不占 acceptance 证据槽**；不新增 `decision_refs` 字段（第 21 轮否决）。
  - **artifact 复用**：同一 `sha256`（路径不同也算同一 artifact）不得同时作为两个 phase 的验收证据；跨 phase 复用必须登记 decision、 说明旧 artifact 为何不可重跑，且不得作为任一侧的唯一证据。host 指针必须归属到一条 host evidence 行；其形态为
    `host:<path>@sha256:<hex>`（第 42 轮确认**不改为裸路径**，§执行面 的 `path@sha256:<hex>` 与此一致）。
  - **被引用日志的不可改写范围（第 57 轮，R57-11）**：凡被 `out/gate-pN.json` 的 `acceptance[].evidence`、 `env.artifacts[]`、`rollback_segments[].log_artifact`、`rollback_log` 引用的 `out/*.log` 都是**证据**：
    该 phase 为 `done` 或已记录 `in_progress` 时，`git status --porcelain -- <path>` 非空或文件缺失 ⇒ `evidence-tree` （A9(c) 同口径）；要重跑该日志，必须随 gate 重记登记新 `sha256` 并在同一提交 `git add -f`，**不得**让被引用日志
    静默漂移。PROGRESS 当前行文字标注为证据的日志同此（软检查：`check_progress_schema.sh` 报 WARN，重记时必须归一）。 `check_progress_schema.sh` 与 `acceptance_selftest.sh --audit` **都**必须对 **p9–p14 全部 BASE phase** 的 gate
    引用日志复跑同一判定（逐路径 `git ls-files --error-unmatch` + `git status --porcelain -- <path>` + `git cat-file -e HEAD:<path>`）；任一侧未实现 ⇒ 该 phase 的 `pN-rust-ci` 不构成证据（§Acceptance·质量门 第 5 条
    “只在 PLAN 里写、执行面未调用”）。除 p12/p13/p14 外，p9–p11 的引用日志同样在范围内（否则那三个 phase 是盲区）。 反例（进 `--selftest`，全部合成 fixture，禁止读 live `out/gate-*`）：被 gate 引用的日志被改写 ⇒ FAIL；
    日志被 `mv` 走 ⇒ FAIL；日志被删除 ⇒ FAIL；日志未入库（`git ls-files` 失败）⇒ FAIL。
  - **closing (a)/(c) 的执行面（第 42 轮）**：`pN-not-proven-check` / `pN-resolution-audit` 的 evidence 必须是 linux-gate
    `artifact:`（不得 `host:`）。日志形态二选一：**(m1)** 具名 `out/pN-closing-{a,c}.attempt<N>.log` 且日志头含身份行—— `scripts/pN_gate.sh` 在本次 HEAD 的主题为 `rb-gate-sync` 时写
    `source_head=$(git rev-parse HEAD^)` / `snapshot_sha=$(git rev-parse HEAD)` / `snapshot_tree=$(git rev-parse HEAD^{tree})`
    （`workflow/linux-gate.sh` 以 `git commit-tree -p <source_head>` 生成快照，故父提交即 `source_head`）； **(m2)** 关闭输出并入 gate 主日志后登记主日志，且主日志必须含 `P<N>_CLOSING_A=<path> rc=0` 与
    `P<N>_CLOSING_C=<path> rc=0` 行。p9/p10 已记录的 (m2) 形态有效；p11 重记起默认 (m1)；p1–p8 的 `host:` closing 指针 grandfather，不追溯重记。
  - **一行一快照树**：一条 linux-gate evidence 行只允许一个 `snapshot_tree`；多批 phase 允许多条行（每行一棵树、行内声明批归属）， 不得把不同树的日志拼进同一行。每个 artifact 日志必须全文可解析出恰一组身份行（或落在前 10 行），找不到即 rc≠0。
    反例进 `acceptance_selftest.sh`（身份行缺失/第 54 行/异树 → 拒绝）。
  - **STRICT/rust-only 环境证据（第 17 轮；第 21 轮机检落地，R21-11i）**：artifact 必须记录生效的环境变量 （或在 `acceptance` 旁写 `env:MOTOR_RUNTIME_STRICT=1` / `env:MOTOR_TEST_NO_INSTALL=1`），由 `record_phase_gate.sh` 校验；
    声明即必须可解析，**缺失 ⇒ 记录无效**；反例进 `--selftest`。
  - **失败证据**：`gate_exit != 0` 时 `artifacts[]` 必须包含决定该 rc 的那次运行（`attempt<N>` 后缀），由 `record_phase_gate.sh --failure-artifact <path>@sha256:<hex>` 写入；只有绿 artifact 的失败 gate 记录无效。
  - **被测树绑定**：`commits[]` 必须覆盖该 phase 的提交集合（含 fix-up 与承载证据的提交，按时间序；覆盖性由 §Phases「提交集合的派生与双向机检」（第 52 轮）机检），且 `snapshot_tree`
    必须包含 `commits[-1]` 的代码内容（`git merge-base --is-ancestor <commits[-1]> <snapshot_sha>` 或 `source_head == commits[-1]`）；
    `snapshot_sha` 不得进入 `commits[]`。`rollback_reverted[]` 必须按 `commits[]` 逆序完整覆盖；`rollback_verified_for == commits[-1]`；
    不属于 `commits[]` 的 sha 必须在 `rollback_extra_commits:[{sha,reason,decision}]` 登记（decision 可解析）； **准入（R38-12，第 38 轮）**：该 sha 的 tree diff 只允许触及 `scripts/**`、`decisions/**`、顶层 `*.md`；
    触及 `crates/`、`capabilities/`、`fixtures/`、`parity/`、`tests/`、`build.sh`、`setup.py` → 记录无效 （反例进 `record_phase_gate.sh --selftest`）；
    **证据提交通道（第 45 轮，`evidence_commits[]`）**：tree diff 只触及 `out/**`、`PROGRESS.md`、`workflow/**`、 顶层 `*.md` 且提交标题以 `[evidence]` 开头的提交登记为 `evidence_commits:[{sha,reason}]`；它**不进** `commits[]`、
    **不进**回滚、不参与 `rollback_verified_for`，也不改变批数；标题或路径集不符 ⇒ 记录无效 （反例“`[evidence]` 提交触及 `crates/` → FAIL”进 `--selftest`）。`commits[]` 只收代码与 fix-up 提交。
    回滚日志必须是**原样绿 attempt**（逐条 `revert_rc=0`），并作为 artifact 登记；**人工解冲突不算 rc=0**。 唯一例外是**脚本内确定性冲突解决**（第 52 轮；仅限版本化的 phase 回滚脚本实现，p12 为已登记的
    `scripts/p12_rollback.sh`；后续 phase 使用各自的 `scripts/p<N>_rollback.sh` 并先登记交付表）： (i) 冲突路径必须落在闭集 `Cargo.lock`、`scripts/**`、`PROGRESS.md`、`out/not-proven-history.json`、
    `out/not-proven-*.json`、`decisions/**`；**产品路径**（`crates/**`、`fixtures/**`、`capabilities/**`、`tests/**`、 `build.sh`、`setup.py`、`motor/**`）出现任何冲突 ⇒ 该 attempt 无效，不得用本例外吸收； (ii) 每个被解决的路径必须打印一行
    `CONFLICT_RESOLVED sha=<short> path=<path> strategy=<theirs|ours|rm> decision=<decision-id>`； `Cargo.lock` 只允许 `theirs` 且随后 `cargo check --workspace --locked` 必须 rc0；其余白名单路径只允许 `ours`/`rm`；
    `decision-id` 必须在版本化 `decisions/**` 中可解析；`<short>` 必须与同一段日志中该 `CONFLICT` 对应的被 revert sha 一致； (iii) `record_phase_gate.sh` 机检：每条 `CONFLICT` 必须有同 sha、同 path 的 `CONFLICT_RESOLVED`；不得出现
    `error: could not revert` 而无对应 `CONFLICT_RESOLVED`；路径越出闭集、缺 `decision=`、`strategy` 非法、或产品路径冲突 ⇒ 记录无效；反例（白名单外路径、缺 decision、产品路径冲突）进 `--selftest`；
    (iv) `acceptance_selftest.sh --audit` 对已提交 gate 的 rollback artifact 复跑同一判定，输出 `AUDIT_INVALID=<phase> token=rollback`（供 `gate-invalid: evidence rollback` 的义务机检使用）。
    分段演练的每段 `base` 不得等于被 revert 的 sha（反例进 `acceptance_selftest.sh`）； fix-up 使 `commits[]` 增长时必须重跑回滚，或登记“新增提交无代码改动、沿用旧演练”（`rollback_reuse_decision`）。
  - 提交模型按批：单批 1 个、多批每批 1 个；PLAN 修订的 fix-up 不新增批次，`commits[]` 按时间序，回滚按逆序。 Coordinator phase 必须“每批恰好翻转一个角色（前批契约+回滚双绿才开下一批）”，以**角色行 provenance 变化**为证据。
  - PROGRESS 必须记录 `commit_sha`、`rollback_verified`、`skip_baseline`、`not_proven_status` 四列； `commit_sha` 必须是 `out/gate-pN.json.commits[]` 的逐项镜像，由 `check_progress_schema.sh` 机检；状态枚举单一拼写；
    `Next` 的 not-proven 枚举必须与全部 open 集合一致。
  - **run 终态载体**：`out/run-terminal.json` = `{status: DONE|TERMINATED_BLOCKED, reason, predicate_version, eligible_count,
    open_not_proven[], phase_commitments[], deferred_not_proven[], waived_not_proven[], required_evidence[], run_level[],
    open_hash, previous_open_hash, rounds_same, decided_at, commits[]}`。`open_not_proven[]`/`open_hash`/`rounds_same`
    只取 `T`；`phase_commitments[]` = 原 `deferred_not_proven[]` 的 `closeable_by=phase` open 承诺； `deferred_not_proven[]` **只放 `status=deferred`**；`waived_not_proven[]` 只放 `waived`；三类都必须完整列出并计数。
    `--status DONE` 谓词与 selftest 见 A34.10（允许合法 deferred/waived 非空，缺字段/decision 不可解析/waiver 不全 → 拒绝）。 `--selftest` 必须覆盖 DONE 输入不满足/满足、仅 phase 承诺不终止、`T` 空 + 连续多轮仍拒绝、跨 iteration 同 hash 接受、
    同 iteration 两行计 1、非连续 iteration 拒绝、迁移行既不续命也不重置、B5 decided 不进 hash、stale + `--record-history` rc=4、 `--clear-terminal` 后文件不存在且 history 多一行、无 decision 的用户裁决终止拒绝。
#### A9 证据不可删/不可改与 A10–A12 闭集
- **A9 证据不可删/不可改（第 45 轮；owner = p0 fix-up，不新增批次）**：`out/gate-pN.json` 一旦记录即为版本化证据。 (a) 已在 HEAD 跟踪 ⇒ 工作树中必须存在且未改写（`git status --porcelain -- out/gate-pN.json` 为空）；
  (b) `状态=done` ⇒ `HEAD:out/gate-pN.json` 必须存在且可解析； (c) 只有**从未记录过** gate 且 `状态 ∈ {pending, blocked}` 的 phase 允许跳过；`done` 必须有已提交 gate；
  `in_progress` 若已提交过 gate 或带 `gate-invalid:` 前缀，必须存在且合规；**`in_progress` 且从未记录 gate** 时 `--audit` 必须打印显式 `AUDIT_SKIP=<phase> reason=never-recorded` 并继续；**带 `gate-invalid:` 前缀的 phase**
  （第 52 轮；用于打破“重记前 `--audit` 必红 ⇒ `rust_ci` 红 ⇒ 无法重记”的死锁）`--audit` 必须打印 `AUDIT_SKIP=<phase> reason=gate-invalid-pending-rerecord` 并继续，其前缀 token 的正确性由
  `check_progress_schema.sh` 独立重算（不得只靠自报，见 §Goal 义务机检）；每次运行必须打印 `AUDIT_SUMMARY phases=<n> errors=<e> skipped=<m>`；rc0 且无任何输出 = 违规（不得静默通过）。
  **生效边界（第 48 轮）**：本条自 R48 修订提交起生效；批制 phase（p12 批 2）在首个 `out/gate-p12.json` 记录前按跳过处理， 首个 gate 记录后按基础集合全量校验；**禁止为消除 SKIP 提前记录缺批 2 id 的 gate**（该项属实现/记录缺口，不属 phase 目标）。
  违反 ⇒ 该 phase 记 `gate-invalid: evidence evidence-tree; closing artifact`（第 55 轮：`evidence-tree` 是 §Goal 闭集内 的 token，其重算定义见 §Goal 形态 (2)；原文的自由文本 “gate evidence tree modified” 不再作为理由串，因为它不在闭集内、
  也不被 `check_progress_schema.sh` 的正则接受），恢复或重记前不得 `done`、看板 `Next` 不得前进。 **禁止**用 `mv`/`rm`/`git mv` 移走 tracked gate 证据来让 `acceptance_selftest.sh` 变绿；自检脚本不得读写 live
  `out/gate-*.json`（见 §p0 第 45 轮 fix-up (i)）。反例（`git rm` 已提交 gate → FAIL、改写 gate → FAIL）进 `--selftest`。 **A9 唯一具名例外（第 87 轮）：`fixtures/MANIFEST.json`**。回滚 drill 允许以
  `CONFLICT_RESOLVED sha=<short> path=fixtures/MANIFEST.json strategy=<theirs|ours|rm> decision=<可解析 id>` 解析该单一 产品路径，前提四条同时成立：(i) 只删除**本 phase** 分片登记的条目；(ii) 不触碰任何其它 phase 分片或其它产品路径；
  (iii) 日志入库（`git add -f`）且 `decision=` 可在版本化对象中解析；(iv) 缺 `CONFLICT_RESOLVED` 行、缺 `decision=`、 或删除其它 phase 分片 ⇒ 该回滚仍无效。`--selftest` 反例：误删其它 phase 分片 ⇒ FAIL。 其它产品路径的冲突解析仍按本条（不得当作 `revert_rc=0` 的回滚证据）。
- **A10** Python 侧改动为**闭集豁免**（按 phase 具名，且“无行为变化”，文件清单写入 PROGRESS）： p0：`build.sh`、`scripts/ensure_rust.sh`、`native.py` 的构建路径解析、`tests/run_tests.sh` 的 `--junitxml`/`--meta` 透传、
  pip 参数加引号、`MOTOR_TEST_NO_INSTALL=1`（禁止安装；缺依赖 rc≠0 并打印缺失清单）、`tools/parity/record.py` 的分片/字段/失败语义、
  新增 `scripts/check_pytest_baseline.py`、`tools/parity/check_pytest_baseline.py`（forwarder）、`tools/parity/check_skips.py`、 `scripts/gen/check_skip_baseline.py`（若存在）——**p0 闭集必须逐条具名**；
  p1：`_runtime_switch.py`、`SubprocessRoleAdapter`、配置快照写出、`scripts/motor-run` 的 Python 分支； p5：`native.py`、`writer.py`、`reader.py`、`layout.py` 的**注释/文档 only**（A-18 具名条目；不得改可观察行为、
  不得改 API 名）；`docs/zh/**` 与 `.agents/**` **不属 p5**，登记为 `scope-residual`（owner = post-cutover 文档 change， 见 A17）；p20/p22：roles/启动脚本切换与 Python 删除。
  **p0 的既有 Rust crate 缺陷修复**：允许修既有失败测试，**不得改变可观察行为**、不得改测试期望值，必须在 PROGRESS 具名 并由 crate 测试覆盖；另有 Python 参考语义的（如 vLLM 解码严格性）必须登记 `not-proven` 并在 p7 关掉。
  **dev-only 期望值生成器**（`scripts/gen_config_golden.{sh,py}` 与 p2 golden 生成器）不属运行时改动，但必须入库、 只读冻结语料、不得被门禁调用。**其余 Python 一行不改；新增能力一律写在 Rust 侧。**
- **A11** 构建与产物：workspace target 路径一次性修复；`Cargo.lock` 入库 + 全程 `--locked`。**wheel 三层契约**： (1) bin target 名 `motor-kv-conductor`（G8 断言 1）；(2) wheel 成员精确路径 `motor/kv_conductor/bin/motor-kv-conductor`
  （G8 断言 2 与 `required_members` 必须使用该精确字符串；`wheel_gate.sh` 只做精确匹配）；(3) 安装路径 `/usr/local/bin/motor-kv-conductor`（p20/p22 的 readelf/`--version` 断言）。`wheel-expect.json` 在 p0 建立并随 phase 扩展；
  确需通配另立 `required_suffixes:[{suffix,min_count}]`，**不复用 `required_members`**；传了 `--expect` 但 `required_members` 为空 → **必须 rc=1**。
  **每个交付 `bin/motor-<x>` 的 phase 的精确成员规则（第 35 轮）**：p6/p7/p8/p17/p19/p20/p22 必须在**同一提交**把
  `motor/<component>/bin/motor-<x>`（`<component>` = wheel 内既有目录名）加入 `capabilities/wheel-expect.json.required_members`，
  并在本 phase 验收写 `bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist`；
  `setup.py` 的打包项与 `required_members` 必须同时改。**roadmap 的 phase 命令禁止 `unzip -l … | grep -q bin/<x>` 子串匹配**
  （任意 `foo/bin/<x>` 都会通过）；`check_plan_roadmap_sync.sh` 的 `PHASE_TOKENS["Phase 8:"]` 必须含 `wheel_gate`。 `capabilities/wheel-expect-p22.json` 必须同时含 `required_members`（`.data/scripts/motor-*`）、
  `forbidden_member_prefixes:["motor/"]` 与 `forbidden_suffixes:[".py"]`；`.rs` 要求 Mulan PSL v2 首行头。
- **A12** 测试纪律（唯一一套 harness）： 1) 期望值只来自冻结 Python；MANIFEST 记录 **`git_commit` = `git rev-parse python-reference^{commit}`** + Python 版本 +
     依赖锁 hash + 录制机 OS/arch + 每条夹具 sha256；**golden 必须位于 `fixtures/` 下**，并在 `fixtures/manifests/pN.json` 逐分片登记机读键 `git_commit`（40-hex）、`cmd`（仓内可执行命令，生成器必须被 git 跟踪）、`sha256`、`provenance`；
     缺任一键或写 `generator not checked in` ⇒ `record.py --check` FAIL；crate 内 `tests/data` 只允许放非期望值输入。 分片 append-only 的 `--at` 必须指向**该 phase 首次改分片之前的基线提交**（不得等于分片首个提交或本 phase 提交）；
     输出 `appended` 必须等于该 phase 新增条目数；本 phase 有新增而 `appended==0` ⇒ FAIL（反例进 `acceptance_selftest.sh`）。 2) `record`（dev-only）与 `check`（**只读；本机或 linux-gate 执行**）分离，对 Rust 产物 record 必须拒绝；
     `record --write` 在 tag 缺失时 rc≠0（删除 HEAD 回落）。 3) 反向自检是门禁（`acceptance_selftest.sh`，按**门禁类别**覆盖）。 4) 最小语料量；5) 归一化单点且必填字段集合相等；6) 禁止用被测实现生成期望值；7) 禁止 mock 被测逻辑；8) 三层分工。
  9) `skipped==0` 或 skip 集合 ⊆ `fixtures/skip-baseline.json`（按平台比较；只能 append-only 新增平台分片，采集 0 collection error）； `#[ignore]` 由本地命令执行并断言 `ran>0`；唯一消费命令 `check_skips.py --junit`。
  10) **pytest 平台基线**：`parity/baseline/pytest-baseline.<platform>.json`（字段至少 `platform/python_version/total/
     collection_errors/failures[nodeid]/phrase`），append-only；门禁谓词统一 new failures == 0；绝对 `exit 0` 只是 “该平台分片 failures 为空”的特例。junit 必须绑定被测树：`tests/run_tests.sh` 写
     `out/pytest-<phase>.meta.json {commit_sha, tested_tree, generated_at, argv, python_version, platform}`； `python_version`/`platform` 必须由运行 pytest 的同一解释器派生；`check_pytest_baseline.py --meta` 必须断言
     `meta.commit_sha == source_head`（或 linux-gate 的 `snapshot_sha`）且 **`generated_at` 晚于被测提交** （第 21 轮机检落地，R21-11ii；反例进 selftest），并断言 `testcase` 总数 ≥ 基线 `total`、`<testsuite errors>==0`；
     旧 junit / 无 meta / meta 不符 → FAIL。分片只覆盖其 `source_scope`，不得把全量结果冻进同一分片。 **覆盖子集/超集门禁（第 27 轮，R27-5/R27-17）**：门禁可在超集目录集合上运行（运行集合 ⊇ `source_scope`，
     差集只允许本 phase 自有交付目录）；`total` 只作下限，`failures ⊆ baseline.failures` 与 `--meta` 绑定不变； **不得**为同一集合新建分片。`source_scope` 为描述性字段；`--scope` 的机检语义见 10a。
  10a) **`--scope <dir>` 语义（第 28 轮，附随裁决 B）**：给出时只比较该目录前缀下 nodeid 的 new failures； **跳过** `testcase 总数 >= baseline.total` 的下限检查；仍要求 `<testsuite errors>==0`、
       `meta.commit_sha == source_head`（或 linux-gate `snapshot_sha`）、`generated_at` 新鲜度、 skip 集合 ⊆ 基线；**不新建/不改 `parity/baseline/**`**。`--scope` 与「新建平台分片」二选一，
       本方案选 `--scope`（p0 harness fix-up，不新增批次）。`--selftest` 三例见 §p4 细节 收尾段。 10b) **全量“零回归”（唯一合法判据）**：本轮新鲜全量 junit 与**同 harness 的参考树全量 junit**（`reference_head=bed3374c`）
     之间的 **nodeid + 失败指纹差分** + **skip 集合差分**：`p1_only==[]`、`fingerprint_mismatch==[]`、`ref_only` 逐条 triage、
     参考 junit `<testsuite errors>==0`、`p1_only_skips_attempt2==[]`、`p1_only_skips_attempt3==[]`、`p1_skip_stable==true`。
     实现为 `scripts/check_pytest_diff.py --reference <junit> --reference-meta <meta> --observed <junit> --out out/pytest-diff-<phase>.json`
     （同一运行输出 skip diff；归一化规则由该脚本冻结，不得两处各写一份）。**`--reference-meta` 必须断言 `reference_head==bed3374c`、参考 junit sha256 与文件一致、`collection_errors==0`**（第 21 轮，R21-11iv）；
     p1/p21 把参考 junit + meta 登记为 gate artifact。禁止：裸 pytest rc 当门禁；为全量新建/修改 `parity/baseline/**`； covered 子集冒充全量；把“绝对 N failed”当判据。p1 与 p21 使用**同一条**差分谓词。
  11) `#[ignore]` / 0 测试 crate：owner = **首个引入 `#[ignore]` 的 phase**；在此之前以 `closeable_by=phase` 登记（p21 前关闭）； `rust_ci.sh` 对每个 `--test` 目标 `--list` 计数 ≥1（第 21 轮机检落地，R21-11iii，含 selftest 反例）；
     执行命令为本地 `cargo test ... -- --ignored` / `-- --list`，不含任何 job 概念。 **MANIFEST 机读字段全集**：`schema, git_commit, python_version, recorded_at, host, platform{os,arch}, deps_lock{path,sha256},
  shards[{path,sha256,phase}], tests_files, python_exempt_entries`；生产者 `tools/parity/record.py`；消费者： `tests_files` → p22 tag 文件数断言，`python_exempt_entries` → A17 计数；两个字段名必须在 sync 门的 A12 token 表中。
  **`acceptance_selftest.sh` 的门禁类别（至少）**：wheel、conformance、record、route、process、skip、not-proven、 gate-summary、record_phase_gate 非法输入、check_pytest_baseline、resolution 到期与**可行性不变量**、空树带/不带旗标、
  sync（缺文件/typo/缺断言/PLAN 多一条边/禁词/**约束单元格无 A 引用**/`jq`）、`removed` 状态、ignore/0-test、 **acceptance 写 `decision:` / `artifact:decisions/**` 拒绝**、**env 证据缺失拒绝**、**新分片无 gate 不得静默通过**、
  **deferred 契约（A33 六状态 / A34 五字段 / DONE 接受 deferred+waived）**。 **MANIFEST 不可变协议**：总表 `schema:2` + `shards:[{path,sha256,phase}]`；p0 产出 `fixtures/manifests/p0.json`；
  p1–p20 只在新增语料时追加 `fixtures/manifests/pN.json`；已提交分片只允许**本 phase 的 append-only 追加**，禁止改写/删除/跨 phase 改动。 **基线不可变**：`parity/baseline/**` 的更新必须由拥有它的 phase 在同一提交内完成并在 `decision.md` 留记录；p21 不得重生成基线。
- **A13** 最终态：cutover 后**发布运行时镜像**（= `capabilities/runtime-images.txt` 逐条枚举的发布镜像； `docker/mindie-motor-vllm/master/` 是 dev 镜像，不属运行时镜像，按 A35 记 `scope-residual`）内不得存在可导入的
  `motor` 路径（含 `site-packages/motor/` 与任何 `sys.path` 根下的 `motor/` 目录）；二进制在 `/usr/local/bin`、 数据/模板在 `/opt/motor`；基础镜像保留解释器仅供引擎与第三方载荷。三条 import 路径见 §Acceptance 最终态
  （每条标 `env:` 或 `deferred:`）；反向断言必须有正控制；`/opt/motor` 的放置只由 Dockerfile 步骤或 image-deferred 断言承担（`data_files` 不落到 `/opt`）。
- **A16** deployer：启动路径子集（roles 脚本 / boot.sh / probe / prestop 调用方式 / YAML 命令）随各组件 phase 交付， 并在 p20 批 A 收口；coordinator/controller/node-manager 的启动入口经 `scripts/motor-run`，deployer 入口由
  `motor-deploy|motor-probe|motor-prestop` 直接替换并登记；任何脚本不得 emit `python -m motor.*` / `python probe.py` / `python prestop.py`。
  **p20 批 A 交付启动路径资产清单**：probe.sh、prestop.sh、`common.sh` 的 python 调用点、`instance_config.py`、`hccl_tools.py`、
  `mooncake_config.py`、`memcache_meta_service.py`、render.sh，逐项给出处置（Rust bin / 第三方载荷 / p22 删除）与 owner。
  **p20/p22 的 `kv_conductor.sh` 必须指向 `/usr/local/bin/motor-kv-conductor`；p22 smoke 的 `motor-* --version` 枚举必须逐字含 `motor-kv-conductor`。**
- **A17** 范围与豁免（第 21 轮收紧，R21-9d）：唯一登记表 `capabilities/capability-matrix.md` + `capabilities/python-exempt.txt`； 每条含能力名、触发配置、精确 argv（逐 token）、owner、移除条件、fail-closed 证明；只减不增；默认部署形态 0 命中。
  **`capabilities/python-exempt.txt` 只允许第三方载荷**（如 `vllm serve`、`sglang`、`mooncake` 等）；**默认部署形态下不得豁免 任何 Motor 自有 Python 进程**；p22 必须机检“默认形态 0 命中且无 Motor 自有条目”，新增条目必须带可解析 decision。
  `memcache_meta_service.py` 的处置由 p20 启动路径资产清单决定（Rust bin / 第三方载荷 / p22 删除），**不得默认登记为 Motor 自有豁免**； 任何 A17 豁免必须是第三方且带触发/argv/fail-closed 证明。`scope-residual` 条目登记路径集合、行数、owner、移除 change id。
  **第三类「native capability（fail-closed）」（第 55 轮；为 `ai_asset_obfuscate` 而设）**：仅用于随镜像发布、 **无 argv、以原生 `.so` 存在**的能力。`capabilities/capability-matrix.md` 必须新增一段，列头 =
  能力名 | 触发配置 | 原生制品 | fail-closed 证明 | 行为对拍 owner | 移除条件 | issue/decision。 `ai_asset_obfuscate` 的登记：触发 `ai_asset_obfuscate.enable=true`、原生制品 `libai_asset_obfuscate.so`、
  fail-closed 证明 = 启动期 `Err(OBFUSCATION_UNAVAILABLE_MESSAGE)` + `p14-obfuscation-negative` 的 `P14_NEG_RC=86`、 owner = p14、移除条件 = FFI spike 的 change id、issue = 可解析的 `decisions/**` 记录。
  **禁止**把它写进 `capabilities/python-exempt.txt`（它不是 Python 载荷），也**禁止**登记为 open 的 not-proven `p14-b1`（open 的 `never` 进入终止类集合 `T`，会把 run 推向 `TERMINATED_BLOCKED`）；代码注释里的悬空 id `p14-b1`
  必须在 p14 fix-up 的同一提交改成上述 decision 引用。默认部署形态 0 命中的不变量不变。

### 测试、证据与终态

- **A14** 日志：固定 literal + 结构化字段；`log_format` 模板引擎；`processName` 默认值是冻结进程名表； 合并日志 `{hostname}_{pid}.log` 与 gzip 旋转产物名冻结；三个 grep 锚点逐字。
- **A15** 错误模型：crate 内 `thiserror`，`anyhow` 只出现在 bin 的 `main`；HTTP 状态映射按分支建矩阵；不支持的 TLS/混淆配置启动期 fail-closed。
  **机检（R21-11vi）**：`rust_ci.sh` 禁止 lib target 出现 `anyhow`（bin 的 `main` 豁免、allowlist 具名），反例进 `--selftest`。
- **A18** 证据：`verify_no_python_process.sh --allowlist <file> --duration <s> --strict --require-motor-binary`（p21/p22 一致）；证据含 `import motor` 失败、Motor 二进制进程数 >0、allowlist 外无 `python*` 进程；采样 10Hz × ≥60s，结果写 `out/no-python-process.json`。
- **A19** 跨 phase 组合测试归属：每个 phase 只对“本 crate + 已冻结上游契约”负责；跨 crate 组合由后完成 phase 首次验收； 全链路由 p21 统一负责。**p4 内 `motor-conformance` 不得新增 `motor-rt`/`motor-api-client` dev-dependency**（R21-4）。
- **A21/A22/A23** 子进程监督（name 表 / exitcode≠0 致命 / TERM→join 10s→KILL / is_running=any(alive)）、 配置快照（daemon 唯一属主、原子写、argv 下发、子进程不重读 `user_config.json`）、
  SHM 生命周期（role SHM 固定名接管、其余含 PID、创建者 unlink、SIGKILL 残留与 PID 复用判定写死）。
- **A33** 硬件门 **6 状态 + 退出码表（第 28 轮；DEFERRED 由 probe 输入寄存器归一化得到）**： case 级 `status ∈ {PASS, DEFERRED, FAIL, BLOCKED, NOT_RUN, RESTORATION_FAILED}`。
  六状态与 `--blocked-hardware` 已由 p21 工作项 C 落地；本节只保留契约（`--selftest 0/0/3/3/1/1` + 4 反例）。
  **输入寄存器** `out/blocked-hardware.json` 是**版本化**的 deferred-probe 输入（**不是** BLOCKED 输出）： `{schema:1, profile, decision_id, machine:{runner, missing_capabilities:[npu|k8s|container-runtime]},
  cases:[{case_id, raw_status:"BLOCKED"|"NOT_RUN", deferred_probe:{decision_id, missing_capabilities[], detail, probe_artifact:"artifact:<path>@sha256:<64hex>", rerun_predicate, owner}}]}`。
  生产者 = `tools/deploy/p21_gate.sh`（调用 suite 前生成/校验：schema、`decision_id` 可 `git cat-file -e` 解析、 `probe_artifact` 可达且摘要相等）；`run_smoke_suite.sh --blocked-hardware <path>` **只读**并归一化，不回写。
  **归一化（只读寄存器）**：`--results` 的原始 status 闭集 = `{PASS,FAIL,BLOCKED,NOT_RUN,RESTORATION_FAILED}`，出现 `DEFERRED` ⇒ rc2；`FAIL|RESTORATION_FAILED` 永不归一（probe 被忽略，overall 仍 FAIL，`out/smoke.json.warnings[]` 记
  `{case_id, code:"probe-on-terminal-failure"}`，该 case 的 not-proven 必须 `status=open, closeable_by=hardware`）； `BLOCKED|NOT_RUN` 且该 case 在寄存器中且 probe 合法 → `DEFERRED`；否则保留原状态。
  **overall（顺序即优先级）**：任一 `FAIL|RESTORATION_FAILED` → `FAIL`；否则任一 `BLOCKED` → `BLOCKED`； 否则任一 `NOT_RUN` → `NOT_RUN`；否则存在 `DEFERRED` → `DEFERRED`；否则全 `PASS` → `PASS`。
  **rc 表**：`PASS 0 / DEFERRED 0 / BLOCKED 3 / NOT_RUN 3 / FAIL 1 / RESTORATION_FAILED 1`； 未知 status / 结构非法 / 工具 127 → **2**（不构成验收结论）。
  `out/smoke.json` 每 case 同时写归一化 `status` 与 `raw_status`，并写 `deferred_cases[]`、`counts.deferred`、 `warnings[]`；必须满足 `counts.deferred == len(deferred_cases) == #{status=="DEFERRED"}`。
  **BLOCKED 分支 vs DEFERRED 分支**：全覆盖且合法 → `DEFERRED`/rc0（p21 `hardware_overall:"DEFERRED"`，p22 启动）； 任一 case 缺失/非法 → `BLOCKED`/rc3（该 case 在 `out/smoke.json.cases[].detail` 列全缺失项，寄存器保持只读，p22 不启动）；
  任一 FAIL/RF → `FAIL`/rc1（不写 blocked 结论）。 `run_smoke_suite.sh --selftest` 基础序列必须断言 **`0/0/3/3/1/1`**（PASS/DEFERRED/BLOCKED/NOT_RUN/FAIL/RF），
  另加 4 反例必须被拒：`FAIL+probe → 1`、`BLOCKED 缺 probe → 3`、`probe.decision_id 不可解析 → 3`、 未知 status → 2。 **不可 deferred 的集合**：provenance、conformance 四零 + 干净检出、A12.10b 差分、fake-engine 性能阈值
  （含 `loadgen_saturated==false` 与 p99 双阈值）；`perf-summary.status==INVALID` 仍 rc1 且不得进 not-proven。 `deferred` 在本节（p21 硬件门）只适用于 6 个硬件 smoke case（`standalone/routing/pd/recovery/scale/restore`）与真机吞吐。
  **枚举边界（第 35 轮）**：本节只约束 p21 硬件门 case 集合；p7 AI Cube（`npu-smi`）、Yuanrong（`dscli`/cluster）、p22 镜像内断言等执行层能力缺失按 A34.3f 记 `closeable_by=local, status=deferred`（`missing[]` 保留、五字段、`decisions/2026-11-16-defer-npu-image.md`），不新增硬件 case、不阻塞 p7 `done`/p21 PASS/p22/DONE，但必须进 `deferred_not_proven[]`；不得把 deferred 记成 `closed`。`--profile` 只表示执行档位（`local|gate`），`profile ci` 非法。
  **waiver 保留原语义但不再是唯一通道**：双签 `cutover-hw-waiver` 只能覆盖 `BLOCKED|NOT_RUN` 的精确 case id 列表， 不得覆盖 FAIL/RESTORATION_FAILED/非硬件门；无人值守不得自签，禁止时间豁免。`deferred` 由用户裁决
  （`decisions/2026-11-16-defer-npu-image.md`）授权，与 `waived` 互斥。
- **A34** not-proven 数据契约：条目字段 `id / phase / item / closeable_by: local|hardware|phase|never / close_by_phase /
  owner / hardware_case_id / status: open|closed|waived|deferred / missing[] / rerun_predicate / evidence` （+ `deferred{}` / `waiver{}`）。 **`deferred` 契约（第 28 轮）**：
  (i) 只允许 `closeable_by ∈ {local, hardware}`（`phase`/`never` 禁止）； (ii) 必填 `deferred:{decision_id, decided_at, probe_artifact, rerun_predicate, owner}` 全非空；
  `decision_id` 必须 `git cat-file -e` 可解析到**版本化**对象（不得指向未跟踪 `workflow/**`）；含 `<sha>:` 前缀时 `<sha>` 必须是 `source_head` 的祖先（`git merge-base --is-ancestor` rc0）； `decided_at` ISO8601；`probe_artifact` = `artifact:<path>@sha256:<64hex>` 且文件存在/摘要相等；
  `rerun_predicate` 必须给「机器/镜像 tag + 具体命令 + 期望产物」（只写「等硬件可用」→ FAIL）； (iii) `closeable_by=hardware` 还须非空 `hardware_case_id`；`write_not_proven.sh --check`/`--aggregate` 对 p21 必须接收 `--smoke out/smoke.json`（缺 ⇒ rc≠0），断言 `{id=p21-hw-*}` 的 case 集合与 `smoke.cases[status=="DEFERRED"]` **双向相等**，且 `FAIL|RESTORATION_FAILED|BLOCKED|NOT_RUN` 不得被 deferred 吸收；
  `real-device-throughput` 由 `--from-register out/blocked-hardware.json` 生成为 `deferred/hardware` 条目（同一 `deferred_probe` 五字段），`--aggregate --p21-status PASS` 要求该条目存在；`closeable_by=local` 还须非空 `missing[]`；
  (iv) `deferred` 不是 open、不进 `T`、不阻塞 phase `done` / p21 PASS / p22 / DONE； `waived` 与 `deferred` 互斥；`FAIL`/`RESTORATION_FAILED` 不得转 deferred（`--check` 与 `--from-smoke` 同判）；
  **`waived` 契约**：只允许 `closeable_by=hardware`（或 `never` + decision）；必须带 `waiver:{decision_id, signed_by:[maintainer, release|ops], case_ids:[...], decided_at}`，`case_ids` 与 `out/smoke.json`
  实际 case 逐一对应；非 hardware 的 `waived` → FAIL。`record_run_terminal.sh` DONE、`write_gate_summary.sh` PASS、 `check_progress_schema.sh` done 都必须列出并计数 `waived`。`scripts/write_not_proven.sh` 是唯一入口。p21 子契约：
  1. `--from-smoke out/smoke.json` 穷举映射：`PASS → 不生成`；`FAIL|RESTORATION_FAILED → open/hardware`（禁止 deferred）；
     `DEFERRED → deferred/hardware`（五字段取自 `out/blocked-hardware.json`）；其余 `BLOCKED|NOT_RUN → open/hardware`。
  2. `--aggregate --from out/not-proven-p0.json ... --from out/not-proven-p21.json [--p21-status PASS]`：phase 集合必须覆盖 `{p0..p21}`，缺任一文件 FAIL；聚合非空（空 `items` 必须带 `reviewed_by`+`empty_reason`）；PASS 不变量只由
     `--aggregate --p21-status PASS` 执行；
  3. 不变量（harness 内建，不靠外部 jq）：hardware 类必须非空 `hardware_case_id`；`closeable_by=never` 必须带 decision 引用； `closeable_by=phase` 必须带 `close_by_phase` 与 `owner`；`status=open` 的 phase 承诺只校验字段类型、不要求 gate 已存在；
     `status=closed` 才要求 `out/gate-<close_by_phase>.json` 存在且 `gate_exit==0`；**`--p21-status PASS` 要求 open `local==0`
     ∧ open `phase==0` ∧ open `hardware==0`**（`deferred` 不计 open；三处同口径：§Goal 进度状态机、本项、§p21 细节）。 3b. **`closeable_by=local` 的语义（硬约束）**：只用于门禁命令**未执行**或**环境能力缺失**（rc 126/127、缺工具/包、平台不可用、
     **缺 etcd/npu-smi/dscli/集群**）。两种合法状态： **open**（能力缺失、且该能力**未获 deferred 授权**）与 **deferred**（能力缺失、且由可解析 decision 授权延后，见 3f）。
     **缺 docker 的镜像内断言记 `deferred`（A34.3f），不记 local open**；其它未获 deferred 授权的能力缺失记 local open。 命令**已执行且 rc≠0，但失败原因不是上述环境能力缺失**的不得记 `local`：必须 triage 为 `phase`
     （带 `owner` + `close_by_phase`）或 `never`（带 decision），或修复后重跑，否则 `--check` rc≠0。每条 `local` 必须： `item` 列出**精确**依赖名（禁止“等第三方依赖”）；`missing[]` 非空（open/deferred 均然，closed 必须为空）；
     `rerun_predicate` 给出可执行谓词；`evidence` 带 meta/snapshot 绑定的 junit 指针或 `gate: pN`； 同一 `local` 条目不得捆绑多条失败原因。 **工具缺失 ≠ FAIL**：`local` 是环境能力的 open/deferred，不是 FAIL，也不是 skip（第 21 轮统一 A-14 口径）。
  3e. **`local` 关闭谓词（第 35 轮，规范 + 机检）**：`closeable_by=local ∧ status=closed` 只有在同时满足 (a)–(c) 时合法： (a) **缺失已解除**：`missing[] == []`，且关闭当次对原缺失项做了 probe（`command -v <dep>` / import probe），
     probe 输出作为 artifact 登记（不得只写散文）； (b) **新证据**：存在本次实际执行该能力的 artifact（`rerun_predicate` 那条命令的新输出：日志/junit/JSON）， 其 `sha256` **不得**与本 phase 任一功能验收 artifact 相同（同一 `sha256` ⇒ 拒绝）；
     (c) **树绑定**：artifact 含 `source_head`/`snapshot_sha` 身份行，或 `gate: pN` 且该 gate 的 `acceptance[]` 含对应能力项；
     (d) 反例：`closed ∧ missing[]≠[]`、复用同一 `sha256` 作功能验收、无 (b) 证据、probe 缺失 → `write_not_proven.sh --check`
     rc≠0。owner = p0 批 2 fix-up（不新增批次）；反例进 `write_not_proven.sh --selftest` 与 `acceptance_selftest.sh`。 `§执行面`、`§Goal` 对“local 关闭谓词”的引用只指向本条。
  3f. **`local deferred` 谓词（第 35 轮）**：`closeable_by=local ∧ status=deferred` 只在同时满足下列条件时合法： (i) `missing[]` 非空且逐项精确（`npu-smi` / `dscli` / `yuanrong-cluster` / `docker` / `etcd` …）；
     (ii) `deferred{}` 五字段齐全，`decision_id` 可 `git cat-file -e` 解析到**已入库**对象（如 `decisions/2026-11-16-defer-npu-image.md`），**不得**指向未跟踪 `workflow/**`；
     (iii) `probe_artifact` 是**证明缺失**的真实 probe 输出（`command -v` / 探测日志，带 `@sha256:<64hex>`）， **不得**是该 phase 的功能验收日志； (iv) `rerun_predicate` 给「机器/环境 + 具体命令 + 期望产物」；
     (v) 不得用于 `FAIL`/`RESTORATION_FAILED`、不得用于已在执行面跑红（rc≠0 且非环境能力缺失）的软件断言； (vi) `deferred` 不计 open、不进 `T`、不阻塞 phase `done` / p21 PASS / p22 / DONE，但必须计入
     `deferred_not_proven[]` 与 `out/not-proven.json` 的 `counts.deferred`。 反例（缺 `missing[]`、probe 指向功能验收日志、decision 不可解析）进 `--selftest`。

  3d. **`close_by_phase` 的阻塞范围与 schema 违规**：`closeable_by=phase` 缺 `close_by_phase` 或 `owner`、或 `close_by_phase`
     非法 → `write_not_proven.sh --check` 与 `record_run_terminal.sh`（`--record-history`/`--backfill`/`--status`）都必须 rc≠0；
     open 的 phase 承诺只阻塞命名为 `close_by_phase` 的那个 phase 的 `done` 与 p21 的 open `phase==0`，不阻塞更早或更晚 phase。 (ii) **`close_by_phase` 的语义（R38-4，第 38 轮）**：`close_by_phase` = **关闭该承诺的 phase**（即执行关闭动作、
     产生关闭证据并转 `done` 的 phase），不是“解锁前置”。先例：`p0-b6`（`close_by_phase=p7`，在 p7 收口时关闭）、 `p4-b2`（`close_by_phase=p4`，由 p4 自己关闭）；`p11-c1` 的 `close_by_phase` 因此为 `p11`（p8 只是解锁前置，
     写入 `item`）。禁止用被承诺 phase 之外的功能验收日志作为唯一关闭证据。 (iii) **跨 phase done 阻塞集（R38-5，第 38 轮）**：phase `done` 的阻塞集 = 本 phase 文件的 open 阻塞项 ∪
     全部 `not-proven-p*.json` 中 `status=open ∧ close_by_phase == 本 phase` 的条目；`check_progress_schema.sh` 必须扫全部 phase 文件，反例（p8 done + `p11-c1.close_by_phase=p8` open → FAIL）进 `--selftest`。
  4. `--check` 必须要求顶层 `phase` 存在且等于 `--phase`，拒绝裸数组；校验不得比生成更松；
  5. 每个 `closed` 条目必须带机读证据指针：`artifact:<path>@sha256:<64hex>`（可带 `runner:`/`source_head:`/`snapshot_sha:`） 或 `gate: pN`（该 gate `gate_exit==0`）；拒绝纯散文与未版本化 artifact；
  6. `--selftest` 覆盖：空聚合、open hardware 聚合、缺顶层 phase、裸数组、无 decision 的 never、缺 phase 文件、 `closeable_by=phase` 缺 `close_by_phase`、`closed` 的 gate 未绿、`open` 的 phase 承诺无 gate 时必须通过、
     `closeable_by=ci`（非法）、closed 只写旧 `ci-job:` 形态、`waived` 非 hardware/无双签/case 不在 smoke、 `local` 但命令已执行且 rc≠0 且非环境能力缺失、`local` 缺 `missing[]` 或 `rerun_predicate`、`local` 的模糊表述 → 全部 FAIL；
     另加 `deferred` 合法→接受、缺五字段任一→FAIL、`decision` 不可解析→FAIL、probe artifact 不可取/摘要不符→FAIL、 `closeable_by=phase|never` + deferred→FAIL、`hardware_case_id` 不在 smoke 或 smoke case 非 DEFERRED→FAIL、
     FAIL 洗白为 deferred→FAIL、deferred 与 waiver 同条目→FAIL、`local` 缺 `missing[]`→FAIL；

#### not-proven 聚合、gate summary 与 DONE 谓词
  8. `write_gate_summary.sh` 的 `all_green` **必须读取 not-proven 聚合**（`--not-proven out/not-proven.json`）； 缺 artifacts 的 linux-gate 行必须拒绝，host 行按 `kind` 字段校验；`acceptance_selftest.sh` 必须做跨 harness 交叉用例；
  9. **run 级条目载体**：`out/not-proven-run.json` = `{schema, items:[{id, item, closeable_by: local|hardware|never,
     status: open|decided|waived, evidence_pointer, decision, owner, missing[], rerun_predicate}]}`，owner = p0 批 3 fix-up。 只有 `status=open` 且带**可获取**外部证据指针的条目并入 `T`；`decided` 必须有可解析 `decision`；
     **B5** 登记为 `status=decided`，不得作为 `TERMINATED_BLOCKED` 的触发项。`--selftest`：decided⇒不进 hash、 open 连续 2 个 iteration ⇒ 终止、只改 required_evidence 散文 ⇒ hash 不变；
  10. **DONE 谓词（第 28 轮，唯一写法）**： `DONE ⇔ T==0 ∧ 聚合 open local==0 ∧ open hardware==0 ∧ open phase==0 ∧ phase_commitments==0 ∧ out/gate-summary.json.all_green==true ∧ all_green.p21_status=="PASS"
      ∧ HEAD:out/gate-p21.json.acceptance[].id ⊇ BASE[p21] ∧ out/gate-p22.json.acceptance[].id ⊇ BASE[p22]（9 项）∧ out/gate-p22.json.acceptance[].id ∋ p22-rollback ∧ out/gate-p22.json.gate_exit==0 ∧ rollback_verified==true ∧ out/not-proven-p22.json.items[].id == DEFERRED[p22]（全部 status=deferred） ∧ harness 树干净`。 **harness 树干净（R38-2，第 38 轮）**：`git status --porcelain -- scripts/ tools/deploy/` 必须为空；否则 `--status DONE` rc≠0
      （与 §执行面「产出证据的 harness 必须已入库」同一条判据，不得只靠散文）。 `deferred_not_proven[]` / `waived_not_proven[]` **允许非空**，但必须完整列出并计数（字段见 (i)–(iv) 与
      waived 契约）；任一条缺字段、decision 不可解析、waiver 不完整、`case_ids` 与 smoke 不对应 → **拒绝**。 非空时 `reason` 必须含「非生产就绪；deferred/waived 清零前不得上生产」。
      `out/run-terminal.json` 字段拆分：`phase_commitments[] = {id, close_by_phase, owner}`（原 phase 承诺）、 `deferred_not_proven[]`（**只放 `status=deferred`**）、`waived_not_proven[]`（只放 `waived`）、
      `open_not_proven[]`（只放终止类）。`--selftest` 五例：deferred 合法→接受且长度相等；deferred 缺 probe→拒绝； waived 合法→接受且长度相等；waived 缺双签→拒绝；open phase 承诺→拒绝。
  10b. **p21 PASS / phase done / run 终止是三套独立谓词**：phase `done`、run 终止（`T` + 2 个不同 iteration）、 p21 PASS（open local/phase/hardware 全 0）；不得互相复用或收窄。
  11. **`Next` 与看板口径**：`Next`/`not_proven_status` 的枚举按**全部 open 条目**，不得随 `T` 收窄； run 终止状态只体现在 `out/run-terminal.json` 是否存在及其内容。
  **迁移规则**：`ci` 是非法枚举值；history 使用 v2 schema（见 §Goal）；编码/枚举改名不得重置计数；谓词迁移必须追加 `event="migration"` 行并带可解析 `migration.decision` 与 `migration.plan_commit`。枚举新增 `deferred` 不重置计数
  （`deferred` 不是 open，hash 只取 open 条目 → `eligible_count` 不变；如需重算必须追加 `event="migration"` 行）。
- **A35** cutover 范围：`p21` 依赖 `p7 p10 p18 p19 p20`；`examples/deployer` 的 Python 在生产镜像与启动路径中不再执行， 其源码在 p22 删除（减去 A17 豁免路径集合，集合显式枚举）；`examples/features/**` 以 `scope-residual` 登记；
  仓库级清零是 post-cutover 独立 change。**`tests/**` 的删除不属于 Goal/DONE**（R21-9b）。 **运行时镜像集合（第 28 轮）**：`capabilities/runtime-images.txt` 逐行枚举发布镜像的 Dockerfile 路径（当前 36 条），
  由 p22 交付并作为 `check_dockerfiles.py` 的输入；`docker/mindie-motor-vllm/master/` 为 dev 镜像，登记 `scope-residual`：`{id:"dev-image-source-tree", path:"docker/mindie-motor-vllm/master/", owner:"p22",
  removal_condition:"dev 镜像改为 wheel 安装或迁出仓库构建", decision:<可解析 id>}`；该目录不得被任何 `runtime-images.txt` 条目引用，其构建产物不得作为 cutover 证据。
- **A36** KV 第三方载荷：`bin/motor-kv-shim` 是 **NodeManager 托管的 KV 服务**唯一入口；kind→argv/env 由 fixture 冻结； 解释器解析 `MOTOR_KV_STORE_PYTHON` → `python3`，失败 fail-closed；`SIGKILL + wait 5s`、启动即退检测、
  `_STARTUP_GRACE_SEC` 与 Python 一致；`-c` 字面量 sha256 入库且只含第三方 API。直接由 deployer roles 启动的 memfabric/mooncake 第三方入口在 A17/资产清单中单列（不冒充 Motor 自有进程）。
- **A37** `python-reference` tag 与 MANIFEST 绑定：p0 在 Python 基线提交上打 annotated tag； `MANIFEST.git_commit` = `git rev-parse python-reference^{commit}`；p1–p21 若有 Python 行为修复，p21 重打 tag 并重录受影响分片；
  p22 不重打 tag，只断言 `git cat-file -e python-reference:tests/` 与文件数等于记录值。
- **A38** 阶段依赖修正：p3 含 `motor-log`；p4 含 `motor-api-client`；p12/p13/p14/p16/p17 依赖补 p4；p5 依赖 p1； p11 保留 p5 但仅作构建顺序/夹具；**p20 依赖 `p3 p4 p19`（第 21 轮）**；p21 依赖 `p7 p10 p18 p19 p20`；
  p22 依赖 p21。任何后续改动必须同时更新本表、roadmap 与 PLAN（由 A40 门禁强制）。
- **A40（权威源与同步协议）**：
  1. `PLAN.md` 是唯一契约源；roadmap 只允许「phase 级命令 + 回滚动作 + 引用 `A<n>`」，不得定义 PLAN 未定义的 规范性规则；冲突时 PLAN 优先，冲突的 roadmap 命令无效。roadmap 约束表单元格出现规范词 （必须/禁止/上限/默认）必须引用 `A<n>`；不得发明 PLAN 未定义的量化限制。
  2. `scripts/check_plan_roadmap_sync.sh` 机检：锚点双向、PLAN 必含 token、禁词（含 `jq`/`文件上限`/旧 CI 语义）、 命令块路径存在或交付表登记（目录按去尾斜杠精确 token，禁 basename）、p21/p22 断言 token、A2 边镜像、
     phase 标题逐字相等、rust 命令 `MOTOR_RUNTIME_STRICT=1`、bash 块 `bash -n`、`decision_ref_errors()`、 `batch_errors()`、`key_path_errors()`、`phase_runtime_env_errors()`。
  3. token 清单与逐轮增量以实现为准；新增 token 必须同一提交改脚本与 roadmap，反例进 `--selftest`。
  4. 该门禁纳入 `scripts/rust_ci.sh` 与 p0；任何 PLAN 修订必须在同一提交内通过。反例必须进 `acceptance_selftest.sh`：缺/typo 路径、缺断言、多一条 A2 边、旧 CI token、裸 `CI`、标题不逐字相等、 rust 命令缺 STRICT、字面 `\n`、`jq` 残留、约束单元格无 A 引用。

## Design

### 组件边界、运行时与回滚
- 替换单元 = 进程/协议边界；共享层/依赖方向见 A2/A3；`check_deps_dag.sh` 七档。
- 迁移期默认 Python，逐组件翻转；`scripts/motor-run` 唯一启动入口（deployer 例外，A8/A16）。
- 启动路径资产按 A16；p22 删除 = `examples/deployer/**/*.py` 减 A17 集合；每 phase 产出 gate + not-proven（A9）。

## Tasks

- **T0 基座与尺子（p0，3 批）**：workspace/tag/夹具/MANIFEST/baseline/kv-conductor 改名；七档 DAG 与 harness； rust_ci/wheel/干净检出/三包/run-terminal。
- **T8 方案同步（p0 批 2 + 每次 PLAN 修订）**：Constraints → roadmap；`check_plan_roadmap_sync.sh` 变红即未完成。
## Verification

### 门禁模型

1. **每 phase 一门禁 + 一回滚验证**：命令见本文件 §pN 细节与 roadmap；门禁必须给退出码/阈值，不接受“人工观察”；

### 终态判定

- phase 级：`pending`/`in_progress`/`blocked`/`done`；`blocked` 必须有 not-proven 条目；`done` 要求 gate 绿且无 open `local|hardware|never`；open `phase` 且 `close_by_phase > pN` 不阻塞、`== pN` 才阻塞；`deferred` 不阻塞。
- run 级：只有 `DONE`（A34.10 谓词全成立）与 `TERMINATED_BLOCKED`（`T` 非空且连续 2 个不同 iteration 无新证据， 或 `--terminate-by-decision`）。`DONE` 不读作「生产就绪」（投放另走 `--require-zero-deferred`，DONE 不调用）；
  两态都写入 `out/run-terminal.json`，都不成立时该文件必须不存在。`Next` 写 `HUMAN_REQUIRED: <缺证据/裁决>`。
- p21 级：`PASS`（rc 0，`hardware_overall ∈ {PASS, DEFERRED}`）→ p22；`BLOCKED`（rc 3）→ `blocked-hardware.json` + `not-proven.json`，p22 不启动；`FAIL`/`INVALID`（rc 1）不折算不跳 phase；`rc 2` 为环境/用法错误，非验收结论。

## Assumptions

- **A-01** 迁移完成以“运行时 + 启动路径无 Motor 自有 Python”为准；`examples/features/**` 等非运行时样例清零另开 change。
- **A-02** Coordinator 保持多进程（`daemon+mgmt+obs+N×infer`），不做单进程化。**A-03** 迁移期默认 Python，逐组件按 env 翻转；生产默认值在 p22 才改为 Rust-only。
- **A-04** 配置跨进程传递用 effective-config 快照文件（argv 下发），不复刻 `multiprocessing` pickle 语义（medium）。
- **A-05** 新增叶子 crate `motor-log`/`motor-api-client` 是必要拆分（medium-high）。**A-06** `mindie-workload-shm` 零内部依赖；`motor-coordinator-domain` 不直接依赖 SHM 类型。
- **A-07** Tokenizer 等价性用 `tokenizers` crate（low，p11/p13 spike 定案）。**A-08** `ai_asset_obfuscate` fail-closed + capability-matrix 条目（low）。
- **A-09（第 28 轮改写；第 35 轮补充）** NPU/k8s 硬件验证与镜像内真机断言由用户裁决（2026-11-16）延后：不阻塞 DONE、不阻塞 p21 PASS、不阻塞 p22；`deferred` 条目必须带 `decision_id`（`decisions/2026-11-16-defer-npu-image.md`）、`probe_artifact`、`rerun_predicate`、`owner`。**上生产前必须清零 deferred**：`bash scripts/write_not_proven.sh --check --require-zero-deferred`（投放门禁；`DONE` **不**调用它）；`FAIL`/`RESTORATION_FAILED` 不可延后。
- 授权边界 = 执行层能力缺失与镜像内断言；`npu-smi`/AI Cube 采样、`dscli`/Yuanrong 集群按 A34.3f 记 `closeable_by=local, status=deferred`，**不得记 `closed`**，也不得据此延后已跑红的软件断言。
- **A-10** p19/p20 可在 p21 前完成（W5 vs W10 松弛；p20→p19 不改 Wave）。**A-11** `ccae_reporter` 默认可不 Rust 化，以 `scope-residual` 登记。
- **A-12** `dscli`（yuanrong）属第三方 CLI，可精确 argv 豁免（medium）。**A-13** p22 多提交按时间序进 `commits[]`、回滚逐 sha；镜像 tag 回退；`python-reference` 仅本地、不再推送。
- **A-14（第 21 轮改写）** etcd 在 linux-gate 上单节点可用（二进制或容器，`decisions/` 记录）；不可用时记 `out/not-proven-p4.json` 的 `closeable_by=local` open（`missing[]` + `rerun_predicate`）并让 p4 `blocked`，绝不 skip；这不是代码 FAIL，也不是通过；`closeable_by=hardware` 不用于 etcd。
- **A-15（第 28 轮改写）** 性能基线在 fake engine 上测框架开销；真机吞吐记 p21 `status=deferred`（`hardware_case_id=real-device-throughput`、五字段齐全），不进 fake-engine 门、不写进阈值判定、不阻塞 PASS。

- **A-20** `scripts/motor-run` 是启动路径 shell 分派器，不是新的生产 crate。
- **A-21（提交授权）** 默认按批提交，`commits[]` 指向它们；不能提交时走“未提交清单 + 每文件 sha256”且必须 operator 在 `decision.md` 授权，该阶段不得判 `done`。**当前事实是第 7 轮已能提交，故默认分支可用。**
- **A-22** `rustc 1.95.0` + cargo 在本机或门禁机可得；wheel 工具链缺失只记 `p0-b2` 的 `local` open。
- **A-23（p0 harness 规模）** 批 2/批 3 合计 ≤12k LOC、≤3 批；越限下一轮必须以 `phases: changed` 提出。
- **A-24** `tools/bench/run.sh` 现只支持 `--smoke`；p21 扩展 `--runtime/--duration/--warmup/--rps/--repeat/--take/--out` 属 p21 交付。
- **A-25** skip 基线现采自 win32/py3.14.4；跨平台等价未验证，以 not-proven 登记；只保证按平台子集 + append-only。
- **A-26** 冻结 pytest 基线含 3 条 win32 watchdog 失败；按平台分片、new failures == 0 判绿，p0 只要求已采集分片； linux 分片在门禁机首次跑 pytest 时追加，不阻塞 p0；门禁机缺 pytest 记 `local` open；不得改期望值。

> 完整版（含“影响 phase / 影响验收 / 不成立时影响 / 验证 phase / 置信度”五列）见 `workflow/bootstrap/assumptions.md`；
> 编号与本节同号（A-01…A-20；A-21…A-27 为历轮审计新增）。
