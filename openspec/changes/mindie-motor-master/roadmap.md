# mindie-motor-master — MindIE-Motor 全量 Rust 化路线图

- feature: `mindie-motor-master`
- run_id: `20261115T083604Z-a9a77b`
- 目标来源：`workflow/bootstrap/goal.md`（唯一目标来源，本文件不扩张用户目标）
- 事实来源：`workflow/bootstrap/discovery.md`
- 评审（6 份，均在本轮 `workflow/bootstrap/reviews/` 内）：
  - r1：`draft-architecture.md`（架构）、`draft-module-breakdown.md`（模块）、`draft-roadmap-phases.md`（阶段）、`draft-verification-risk.md`（验收/风险）
  - r2 交叉复核：`draft-architecture-r2.md`、`draft-roadmap-phases-r2.md`
- 裁决记录：`workflow/bootstrap/decision.md`；假设：`workflow/bootstrap/assumptions.md`；一页摘要：`workflow/bootstrap/draft-summary.md`
- 方案入口：`PLAN.md`（Phase 表与本文件 Phase 表逐条一致）
- 进度表：`PROGRESS.md`（由每轮 session 维护；本文件不写状态）

> 规模数字（LOC / 文件数）为**估算（±15%）**，用于判断"这一刀是否可单轮收敛"，**不构成工期、人力、迭代次数承诺**。
> 所有 `Success Criteria` 都是命令或可观察行为；"实现完成"不作为验收措辞。
> 迁移期默认运行时是 Python；任何"看起来绿了"的门禁若没有 `out/runtime_provenance.json` 证明实际选中 Rust，一律不算通过（A8/A20/A33）。

---

## Why

MindIE-Motor 当前的运行时主体是 CPython 3.11（fastapi/uvicorn/uvloop/pydantic/msgspec/pyzmq/httpx/kubernetes 等均为 Python 实现），
`motor/` 共 302 个 Python 文件、79,335 行；另有 `examples/deployer` 18,797 行（50 个 `.py`）与
`examples/features` 7,514 行（其中 `observability/ccae_reporter` 实测 ≈2.4k 行）在发布路径或启动路径上。
用户要求把 Motor 全部转换为 Rust，最终不再依赖 Python 运行时，行为与现有 Python 实现一致，
且可以逐阶段推进、每阶段都能用可执行命令验证。

因此本路线图要解决的不是"把 Python 翻译成 Rust"，而是三件事：

1. **可替换**：以进程/协议边界为最小替换单元，任何时刻都允许"部分 Rust、部分 Python"的混合栈在生产等价地运行，
   且每次切换都有**有记录、可复验**的回滚动作（进程重启级，实测 RTO ≤120s，不承诺"秒级"）。
2. **可证伪**：每个阶段都有一条 cargo 命令 + 一条差分/契约命令，期望值只来自冻结的 Python 参考实现，
   绝不由被测 Rust 生成。
3. **可收口**：最终态是运行时镜像内**没有可导入的 Motor Python 包/模块**、`import motor` **必须失败**、
   **没有 Motor 自有的可导入 Python shim**；第三方 Python 载荷（引擎、`memcache_hybrid`、mooncake、`dscli`）
   及其不可消除的最小启动胶水，只允许以**精确 argv + 冻结字面量**登记，且不属 Motor 运行时。

**"整体迁移"在本文件中的完成定义**（C3/C10 裁决）：运行时 + 启动路径（镜像、容器命令、k8s 生命周期钩子、
roles/boot 脚本、YAML 模板 emit 的命令）**不含 Motor 自有 Python**。
仓库级 Python 清零（`examples/features/**` 等非运行时样例）是 **cutover 之后的独立 change**，
不在 `p22` 的验收范围内，也不得被用来扩张 `p22`。

---

## What

目标能力（= 最终交付形态）：

1. **根级 Cargo workspace**：`motor/kv_conductor`（既有，产物 `bin/kv-conductor`）与
   `motor/coordinator/workload_shm_rs`（既有，产物 `lib/libmindie_workload_shm.so`）原路径纳入，
   新增代码一律在 `crates/`（用 `crates/*` glob 作为 members，避免每 phase 改根 manifest）；
   `Cargo.lock` 入库并全程 `--locked`；`rust-toolchain.toml` 固定版本；全 crate `edition = 2021`。
2. **共享层 Rust 化**：领域值类型、跨组件线协议、`user_config.json` 配置模型、日志（格式化/`%s`/文件命名/轮转）、
   HTTP/TLS/ETCD/告警/应用生命周期/工具、共享 HTTP 客户端、Workload SHM 安全 API（C ABI 3 / schema 5 冻结）。
3. **NodeManager Rust 化**：管理 API、daemon、native engine（vLLM/SGLang argv 逐 token）、进程监督、心跳/注册、
   engine FT、virtual inference、KV 服务生命周期（`bin/motor-kv-shim` launcher + yuanrong）、snapshot 粘合、DP scale-down 代理。
4. **Controller Rust 化**：5 状态 × 6 事件 = 19 条迁移、Observer/EventPusher、ETCD 持久化（含 CPython repr 兼容 checksum）、
   k8s watch / ConfigMap 解析、FaultLevel → 策略（8 个策略含 `DpScaleDownStrategy`）、DP scale-down 事务、ServingOverlay。
5. **Coordinator Rust 化**：域层（含 `TokenizerManager`/`adapt_context_budget`/精度采样状态机）、ZMQ/SHM 运行时、
   4 种调度策略与仲裁、路由协议层（含流式逐帧）、路由派发层、指标五视图、三个服务面（mgmt/obs/inference）、
   **进程模型（daemon + mgmt + obs + N×infer，逐进程 SO_REUSEPORT）**。
6. **CLI 与辅助进程 Rust 化**：`motor-register`（原 `python -m motor.coordinator.register`，文档化用户 CLI，15 个参数）、
   `motor-probe` / `motor-prestop`（k8s 生命周期命令，退出码即语义）、`motor-kv-shim`（KV 第三方载荷 launcher）。
7. **Deployer Rust 化**：deploy/docker/slurm、端口分配、YAML 生成（**9 个模板** / 11 个 generator 模块，逐字节稳定）、
   config_tool、startup/log/patch、`lib/tui`。
8. **`ccae_reporter`**：可选交付（Rust 化或用精确 argv 登记豁免）；**默认镜像不再安装它**，不阻塞 cutover，
   但若保留 Python 实现则以 `scope-residual` 登记。
9. **验证资产**：`motor-conformance`（record/check 双入口 + MANIFEST + 反向自检 + 单点归一化）、
   `fixtures/`、`tests/contract/`（dual-runtime pytest，dev-only）、fake engine/controller/conductor、性能双阈值脚本、
   `out/runtime_provenance.json`、`out/not-proven-pN.json`、`out/gate-summary.json`。
10. **能力矩阵、源码覆盖与豁免登记**：`capabilities/capability-matrix.md`（含 `scope-residual` 类）+
    `capabilities/python-exempt.txt`（精确 argv、只减不增、默认形态 0 命中）+
    `capabilities/source-coverage.md`（302 个 `motor/**/*.py` 逐个归属 phase）。

明确**不在**范围（写清依据，避免被追加或静默省略）：

| 项 | 处置 | 依据 |
|---|---|---|
| `examples/features/fault_tolerance/ras_monitor` | 排除（保留 Python 参考脚本，不登记豁免、不阻塞 cutover） | 所有版本 Dockerfile 都 `rm -rf` 该目录，且无启动脚本引用 |
| `examples/features/**`（除 `observability/ccae_reporter`） | 不改写，只更新文档；仓库级 Python 清零另开 change | 部署样例，不在运行时/启动路径上 |
| `examples/features/security/secure_h2d/secure_patch` + `sitecustomize.py` | 排除（引擎侧 Python 扩展，非 Motor 自有进程） | 注入 vLLM 进程，不由 Motor 管理 |
| `vllm serve` / `python3 -m sglang.launch_server` / `mooncake.mooncake_store_service` / `memcache_hybrid` / `memfabric_hybrid` / `dscli` | 第三方载荷，运行时可存在但**不属 Motor 自有进程** | 引擎与第三方 SDK；只允许 `python-exempt.txt` 精确 argv 命中 |
| Coordinator 单进程化（tokio 任务替代多进程） | 明确不做，且不得搭车 | 失败隔离、重启限流、`ppid` 孤儿判定、accept 公平性都是可观察行为 |
| 破坏性协议变更（SHM schema 升级、ETCD 校验和算法更换、ZMQ 帧格式调整、配置字段改名） | 只能在"Python 已删除"后另开 change | 迁移期回滚通道的唯一保障 |
| 仓库级 Python 清零（`examples/features/**` 等） | **post-cutover 独立 change** | 与运行时无关，若并入 cutover 会把目标拖成不可判定（C10） |

---

## 澄清决策

**人工决策：无（`workflow/bootstrap/ANSWERS.md` 不存在，`discussion=off`）。全部按默认假设推进，逐条见 `workflow/bootstrap/assumptions.md`。**

本轮已敲定的裁决（完整理由、被否方案与冲突记录见 `workflow/bootstrap/decision.md`）：

| ID | 决策 | 结论 |
|---|---|---|
| 策略 | 迁移方式 | **组件级 strangler**：替换单位 = 进程/协议边界；非 big-bang、非 PyO3 混合主体、非 Rust 侧车 |
| 切割 | Phase 数量与切法 | **23 个 phase（p0–p22）/ 12 个 Wave（W0–W11）**；Coordinator 按**域**切 + p17/p18 组装进程；角色翻转改为**逐批翻转**（A32） |
| 模块 | crate 划分 | **18 个生产 crate（含 2 个既有）+ 1 个 test-only `motor-conformance`**；新增 `motor-log`（p3 批 A）与 `motor-api-client`（p4 批 B），二者均为非桶叶子 crate；不设 `motor-core`/`motor-common`；`motor-sys` 独立以保证 `#![forbid(unsafe_code)]` 生效 |
| 模块 | `motor-log` 边界 | 只含格式化/`%s` 语义/级别/`processName` 名表/文件命名与 gzip 旋转；**只依赖 `motor-types`**；ZMQ log handler/collector 留 `motor-rt`（其依赖 protocol） |
| 模块 | `motor-api-client` 边界 | 只承载传输与编码（conductor `/query`、native-engine 管理端点、controller 健康/注册子集）；**不得依赖任何组件 crate**；组件专属客户端与业务重试留各自 crate |
| 进程 | Coordinator 进程模型 | **保持多进程**（daemon + mgmt + obs + N×infer），同一二进制 + `--role` re-exec；**不设** `MOTOR_COORDINATOR_MULTIPROCESS` 逃生开关 |
| 契约 | 配置跨进程传递 | daemon 是唯一配置属主；子进程只收 **effective-config 快照路径**（argv 下发，tmp+rename 原子写），不得自行重读 `user_config.json`（A22） |
| 最终态 | cutover 形态 | 镜像内 `import motor` 必须失败；**任何 `sys.path` 根下不得有 `motor/` 目录**（防命名空间包假成功）；二进制在 `/usr/local/bin`、数据/模板在 `/opt/motor`；产物格式在 p0 定死为**纯数据 wheel**（不再在 p22 二选一） |
| 范围 | deployer | **p19/p20 阻塞 cutover 判定**（p21 依赖含二者）；其"启动路径子集"仍随各组件 phase 前置；环境受限子项（真实 docker/slurm/k8s exec）记 `not-proven`，不阻塞其 phase 完成（C3） |
| 范围 | ccae_reporter | **可选交付**（p20 批 B 子项）；默认交付是"镜像不再安装"；未 Rust 化则以 `scope-residual` 登记，不阻塞 cutover |
| 范围 | KV 第三方载荷 | **Rust launcher `bin/motor-kv-shim`**：Motor 侧全部决策（kind→argv/env、进程组、SIGKILL+wait、启动即退检测）在 Rust；**不得新增 `motor_shims` 或任何可导入的 Motor Python 模块**；`python3 -c` 冻结字面量仅含第三方 API 并以 sha256 登记（A36） |
| 范围 | 测试树 | `tests/` 与 `tools/parity/record.py` 在 p0 冻结到 annotated tag **`python-reference`**；p21 是 Python 套件最后一次合法执行点；p22 只跑 cargo + conformance + 镜像/进程/回滚断言（A37） |
| 硬件门 | p21 语义 | 见 PLAN A33（状态枚举、`overall`/rc 映射、`deferred_probe` 与 waiver 边界）；p22 启动条件见 PLAN §Goal 与 A33。 |
| 阈值 | 性能门 | **相对 5% + 绝对增量地板（进程内 5ms / 端到端 50ms）双门禁** + py-vs-py 噪声校准（>1.02 判 INVALID）+ 3 次中位数 |
| 例外 | 能力缺口 | **单一登记表** `capabilities/{capability-matrix.md,python-exempt.txt}`：精确 argv、按功能开关授予、只减不增、默认部署形态 0 命中、必须有 fail-closed 证明；源码残留另用 `scope-residual` 登记 |
| 夹具 | 测试与对拍 | **A12 八条规则** + `fixtures/MANIFEST.json` 不可变（sha256 写进 PROGRESS，p21 断言不变）+ `python-reference` tag 绑定 |
| 回滚 | 每 phase 回滚 | 每个 phase 必须有 `- **回滚**：<命令> + <验证命令>`（A9）；env 开关回退是**进程重启级**，不写"秒级"；实测 RTO ≤120s |

**本轮修订（相对上一版 roadmap，全部为缺口修补）**：

| 冲突 | 裁决 | 落点 |
|---|---|---|
| C1 crate 与 A2 边 | 18 生产 crate；`motor-log`→p3 批 A、`motor-api-client`→p4 批 B；删 `mindie-workload-shm → motor-types` 与 `domain → mindie-workload-shm`；补 `scheduler/router/metrics → config/rt`、`api-client → rt/config/types/protocol`、`coordinator-api → motor-sys` | A1/A2/A30/A31，p2/p3/p4 |
| C2 硬件门 | 三态硬语义 + 双签 waiver + 禁时间豁免 + 无人值守不自签 | A33，p21 |
| C3 deployer | p19/p20 阻塞 cutover（消除"不阻塞"表述）；启动路径子集仍前置 | A16/A35，p19/p20/p21 |
| C4 角色翻转 | 规则改为"每批恰好一个角色 + 前批门禁为后批进入条件"；p17=obs→mgmt、p18=infer→daemon | A32，p17/p18 |
| C5 KV shim | Rust launcher；"无 Python shim"精确化为"无可导入的 Motor Python 包/模块" | A36/Why/A18，p7/p22 |
| C6 测试树 | `python-reference` tag + p22 无 pytest | A37，p0/p21/p22 |
| C7 p21 依赖 | 补 p7、p10 | p21 |
| C8 phase 缺口 | p0 十项补充；p3/p4/p6/p7/p8/p9/p10/p11/p12/p14/p15/p17/p18/p19/p20 批结构；每 phase 回滚字段 | p3/p4/p6/p7/p8/p9/p10/p11/p12/p14/p15/p17/p18/p19/p20 + A39 |
| C9 规模与语料 | 总 LOC ≈118k（含既有 ≈12.7k）/净新增 ≈105k；ccae 2.4k；YAML 9 模板；deployer 语料 25+1；5 处无主模块归属 | 附：估算 + p3/p7/p8/p17/p19/p20 |
| C10 范围 | "整体迁移"= 运行时 + 启动路径；仓库级 Python 清零降级为 post-cutover 独立 change | Why/What/A35 |

**并行度评估**：关键路径 16 个 phase（`p0→p1→p2→p3→p4→p8→p9→p10→p11→p12→p13→p15→p17→p18→p21→p22`；
p11 的收口 (c) 需 p8 交付的 `motor-controller`，故 p11 排在 p8 之后）。
峰值并行出现在 W5（7 条支线：p6 / p8 / p12 / p14 / p16 / p19 / p20），Wave 内并行是可选加速，串行执行同样合法。
NodeManager 支线（p6→p7，2 跳）与 Controller 支线（p8→p9→p10，3 跳）各有松弛，允许其内部再拆子批。
**注意**：p21 依赖 p10 后，Controller 支线松弛归零（p10 W7 → p21 W10），这是"整体迁移"的结构性要求，不是估算偏差。

---

## Phase Details

### 切割策略

**主维度 = crate（交付刀）+ 进程/角色（验收刀）双轴并用。**

- **交付轴**：决定"能 `cargo check` / 能 replay 对拍"的最小单元——一个**批（batch）**基本只交付**一到两个** crate，
  门禁是 `cargo test -p <crate>` + 一条差分命令。
- **验收轴**：决定"能翻转、能回滚、能混合栈联调"的最小单元——Coordinator 的 obs / mgmt / infer 三个角色
  分别在 p17 批 A、p17 批 B、p18 翻转，最终在 p18 由 Rust daemon 接管。
- **规则（逐批翻转，A32）**：每个 Coordinator phase 必须满足其一——
  (a) **每个批恰好翻转一个角色开关**，同一 phase 内多批按 `obs → mgmt` 串行，**前一批的契约门 + 回滚演练双绿是后一批的进入条件**；
  (b) 给出 byte/replay 差分门禁（p11–p16）。
  p17 = 批 A（obs）、批 B（mgmt）；p18 = infer 翻转 + daemon 接管（daemon 是最后一个开关）。3 角色 / 2 phase 由此闭合。
  单 phase 内第二次翻转前若本 phase 实测 Rust LOC >8k，必须拆 phase。

**为什么 Coordinator 按域切而不是按进程切**：按进程切时，Obs = domain+metrics+api、Mgmt = domain+runtime+api+shm、
Infer = 全量约 30k 行，每一刀都横跨全部域，没有任何一刀能在单轮收敛，且同一批域类型会被写三次。
按域切则每刀都能做**纯函数差分**（不需要跑起进程），这是最便宜的证伪手段。
进程语义不被"顺带完成"，而是由 p18 显式交付、显式验收。

**为什么 p17 不拆成两个 phase**：p17a/p17b 同 crate、同 Wave、同测试面，拆分不产生新的验证单元，
只增加 1 个 phase 与 1 套 PROGRESS/回滚记录；而验收价值（能单独翻转、单独回滚）已由"逐批门禁 + 逐批回滚"保留。
若 p17 实测 >8k 再拆，规则与 p11/p12 的"越限即拆"一致。

**被否维度与理由**：

| 候选维度 | 结论 | 理由 |
|---|---|---|
| 按进程/角色切（单进程一刀） | 否 | Infer 单刀 ≈30k 行，超出单轮可收敛上界 2.5 倍；且域类型会被重复实现三次 |
| 按 crate/文件树切 | 否 | 单刀不产生可运行产物，验收退化成 `cargo check`，与"每阶段可用命令验证"冲突 |
| 按全仓依赖层切（全仓 config → 全仓 domain → …） | 否 | 横切三个进程，中间态无法启动；config 语义是组件私有的（`coordinator.py` 1805 行 vs `node_manager.py` 1256 行） |
| 按验收组切（验证视角 P0–P9） | 否 | 把基座与实现合成一刀时，harness 自身没有独立的负向自检观察点；且 8k+ 的刀无法单轮收敛 |
| 按风险隔离切 | 否（单独） | 只决定**顺序**，不产生完整划分；作为叠加维度使用 |
| 按"每 crate 一刀"切全局（含基座） | 部分采纳 | 作为默认粒度；p2 允许两个叶子 crate 同刀（wire 必须依赖 types）；p3 允许 log+config 两批同 phase（log 必须先于 config）；p4/p19/p20 为机械/胶水类（放宽口径见 PLAN A39） |

**顺序原则**：先造尺子（p0/p1）→ 再锁共享语义（p2/p3/p4/p5）→ 三条组件支线同波起跑（p6/p8/p11）→
Coordinator 内部先域、再运行时、再策略、再路由、再指标、最后服务面与进程壳 → 全链路对拍门（p21）→ cutover（p22）。
最难验证的语义（调度决策、路由选择、流式字节）必须在**没有完整进程模型**时就能用纯函数差分锁住，
否则会被 HTTP 噪声掩盖。

**规模纪律（A39，估算而非工期）**：

1. 批粒度、批上限与 feature 隔离见 PLAN A39；每批必须有独立 Success Criteria 与独立 PROGRESS 行。
2. 机械/胶水 phase（p4、p19、p20）同样受 PLAN A39 约束；放宽不等于免验。
5. 全仓估算：各 phase 相加 ≈118k Rust LOC ±15%（含既有 ≈12.7k 的复用与扩展），净新增 ≈105k；`PROGRESS.md` 的分母必须分列"新增/既有"。

### Phase 表

验证方式代号：**A** = workspace 门禁（`scripts/rust_ci.sh`：fmt/clippy/test/header/依赖 DAG/wheel_gate）；
**B** = crate 单测（`cargo test -p <crate>`）；**C** = golden 差分（`motor-conformance`，字节或规范化后逐字段）；
**D** = 跨运行黑盒契约（pytest 参数化 `MOTOR_RUNTIME*`，或 Python↔Rust 混合栈互通脚本）；
**E** = 产物/镜像校验；**F** = 集群/硬件 smoke（NPU + k8s）；**G** = 性能双阈值。
所有 phase 隐含依赖 p0 的 harness 与 p1 的双运行时开关。

| Phase | 名称 | Wave | 依赖 | 验证方式 |
|---|---|---|---|---|
| p0 | 基座：workspace / 构建路径修复 / 门禁执行面 / 夹具 harness / 基线快照 —— 零业务逻辑，产出可执行尺子与冻结基线（3 批，见 T0） | W0 | — | A B C E |
| p1 | 双运行时开关 + fake 组件 + 契约套件骨架 + 启动分派器（scripts/motor-run） | W1 | p0 | A B C D |
| p2 | 类型与线协议（motor-types、motor-protocol） —— DTO/枚举/常量 + HTTP msg + ZMQ 帧，字节级冻结 | W2 | p1 | A B C |
| p3 | 日志与配置模型（motor-log、motor-config） —— 日志格式化/文件命名先于配置；配置模型/默认值/校验顺序 + role SHM 常量 | W3 | p2 | A B C D |
| p4 | 公共运行时（motor-rt、motor-sys、motor-api-client） —— tracing/etcd/http/TLS/alarm/端口 + 共享 HTTP 客户端 | W4 | p2 p3 | A B C D |
| p5 | Workload SHM rlib + C ABI 冻结（mindie-workload-shm） —— 安全 Rust API，ABI 3 / schema 5 冻结，零内部依赖 | W2 | p1 | A B C |
| p6 | NodeManager 主链路 —— 管理 API/daemon/native engine/监督/心跳注册；启动路径经分派器可选中 motor-node-manager | W5 | p3 p4 | A B C D E |
| p7 | NodeManager 辅助面（FT / virtual / KV launcher / yuanrong / DP 代理） —— 引擎 FT、virtual inference、KV 生命周期由 Rust launcher 启动 | W6 | p6 | A B C D |
| p8 | Controller 核心（含 bin/motor-controller） —— 19 条迁移/Observer/EventPusher/ETCD/主备；启动路径经分派器可选中 | W5 | p4 | A B C D E |
| p9 | Controller 故障证据层 —— 真实 watch 传输适配器 + Node/ConfigMap 会话 / ConfigMap 两代键名 / FaultLevel 证据链 / FaultManager 运行时接线（两批；传输与接线为第 40 轮 fix-up，不新增批次） | W6 | p8 | A B C D |
| p10 | Controller 策略层 —— 8 个策略 + DP scale-down 事务 + ServingOverlay + can_serve（默认 feature，消费 `fault_types`） | W7 | p9 | A B C D |
| p11 | Coordinator 领域层 —— domain/request/workload/agent hint + 下沉 TokenizerManager、精度采样与 unhit_prefill_workload，纯逻辑无 IO | W4 | p2 p3 p5 | A B C |
| p12 | 调度运行时（ZMQ / SHM 绑定 / session / agent hint / dp_stats / scheduler metrics / client·server） —— 阻塞 ZMQ 独占线程，SHM 走单一 rlib | W5 | p4 p5 p11 | A B C D |
| p13 | 调度策略与仲裁 —— 4 策略 + factory + scoring + 两路径仲裁（unhit_prefill_workload 只调用 domain 实现） | W6 | p4 p11 p12 | A B C |
| p14 | 路由协议层（adapters / stream / upstream_error / render） —— 逐帧 SSE、按分支错误体、render/derender | W5 | p4 p11 | A B C |
| p15 | 路由派发层 —— 选类/503/metaserver 回调/rescheduler，补齐 replay 差分门 | W7 | p13 p14 | A B C D |
| p16 | 指标层（motor-metrics） —— /metrics 五视图、聚合、派生指标、桶边界 | W5 | p4 p11 | A B C |
| p17 | 服务面（mgmt / obs 角色 + inference 路由表（api_surface）+ api clients + coordinator FT + motor-register） —— 逐批翻转 obs→mgmt，交付 user CLI | W8 | p4 p12 p13 p15 p16 | A B C D E |
| p18 | 进程模型与二进制组装 —— 多进程拓扑、逐 worker REUSEPORT、role SHM writer、三阶段终止、infer 翻转 + daemon 接管 | W9 | p17 | A B C D E |
| p19 | Deployer 主链与清单生成 —— deploy/docker/slurm、端口冲突、9 模板 YAML 逐字节、config_tool；接收 render.sh/instance_config 类资产 | W5 | p3 p4 | A B C D E |
| p20 | Deployer 工具与 Pod 钩子 —— probe/prestop 退出码矩阵、startup/boot、roles 脚本切换、长尾工具 | W5 | p3 p4 p19 | A B C D E |
| p21 | 全链路双栈对拍 + 性能门 + 硬件门 —— 唯一授权门；provenance/对拍/性能/硬件门（deferred 感知）/not-proven/汇总 | W10 | p7 p10 p18 p19 p20 | A C D E F G |
| p22 | Cutover：移除 Python 运行时 —— 删 Motor Python 与启动路径 .py（减 A17 显式豁免集），wheel 布局换代、Dockerfile 去源码化、产物与镜像收口 | W11 | p21 | A C D E |

### Phase 0: 基座：workspace / 构建路径修复 / 门禁执行面 / 夹具 harness / 基线快照 —— 零业务逻辑，产出可执行尺子与冻结基线（3 批，见 T0）
- **目标**：建立可度量、可执行、可证伪的地基。**零业务逻辑**：不预建业务 crate 空壳、不接线组件入口、不做 fake 组件。
  按 A39 / T0 归并为 **3 批，每批 1 个提交**（PLAN 修订导致的已交付批次 fix-up 提交**不新增批次**，`out/gate-p0.json.commits[]` 按时间序记录，回滚仍按逆序）（`out/gate-p0.json.commits[]` 指向它们并按逆序回滚）：
  1. **批 1 基座与基线**：根 `Cargo.toml`（`resolver=2`，members = `motor/kv_conductor`、`motor/coordinator/workload_shm_rs`、
     `crates/*` glob）、`rust-toolchain.toml`、`Cargo.lock` 入库、构建路径一次性修复（A11）、annotated tag `python-reference`、
     `fixtures/MANIFEST.json` schema 2（`git_commit` = `git rev-parse python-reference^{commit}`、`platform`、`deps_lock`、
     `shards[{path,sha256,phase}]`）+ `fixtures/manifests/p0.json`、`parity/baseline/**` 快照、`source-coverage.md` 目标 crate 列。
  2. **批 2 尺子与 harness**：`capabilities/deps-allowlist.toml` **七档**（structure / python-imports /
     resolution-audit / cargo-exact / features / reexports / plan-edges；含 `[[feature_gate]]`、`[[reexport]]`、
     带 `resolve_by_phase`+`owner` 的 resolution、`--allow-empty-python`、`--selftest`）、
     skip baseline（`platforms` 映射）+ `check_skips.py --platform` + `run_tests.sh --junitxml` 透传、
     pytest 平台基线分片 `parity/baseline/pytest-baseline.<platform>.json` + `scripts/check_pytest_baseline.py`
     （唯一权威；`tools/parity/` 为 forwarder）、`write_not_proven.sh`（p21 子契约 + `closeable_by=phase`）、
     `record_phase_gate.sh`（结构化 `env` / `evidence[]` / `artifacts[].sha256` / `junit_sha256`）、
     `write_gate_summary.sh`（读取 not-proven 聚合）、`check_plan_roadmap_sync.sh`（路径存在性 + 断言集合 +
     禁词 + allowlist 边镜像）、`check_progress_schema.sh`（单一 `in_progress` 拼写 + Next↔not-proven）、
     `acceptance_selftest.sh` 按门禁类别覆盖、roadmap A1–A40 同步（T8）。
  3. **批 3 证据路径与结束验收（本机 + Linux 门禁机）**：`rust_ci.sh` 拆分（共享门只断言登记集合 + `git diff --exit-code HEAD -- Cargo.lock` +
     sync 门禁 + DAG 七档）、打包门 `--require-wheel`、pytest 基线 job（`--junitxml` → `check_pytest_baseline.py`
     → `check_skips.py --platform` + `pip freeze` artifact）、干净检出 parity 门、p0 三包精确断言（p0 专属，
     不留在共享脚本）、`record_run_terminal.sh`、`kv-conductor` bin 改名 `motor-kv-conductor` 与 wheel
     **精确成员路径**、p0 门禁记录（`evidence[]` 多执行面）与回滚演练。
- **预估文件**：新建 22–28 个（脚本 15 + crate 内 4 + fixtures/docs/capabilities 6–8）；零业务 LOC。
- **Success Criteria**（G1–G12；每条给退出码，不接受人工观察）
```bash
# G1 三包精确断言（p0 专属，不留在共享脚本）
python -I -c 'import json,subprocess,sys; d=json.loads(subprocess.check_output(["cargo","metadata","--format-version","1","--no-deps"])); n=sorted(p["name"] for p in d["packages"]); sys.exit(0 if n==["kv-conductor","mindie-workload-shm","motor-conformance"] else (print(n),1)[1])'
git ls-files --error-unmatch Cargo.lock
cargo check --workspace --locked
# G2 质量门（本机 / linux-gate）；--require-wheel 在打包门
bash scripts/rust_ci.sh
bash scripts/rust_ci.sh --require-wheel
bash scripts/acceptance_selftest.sh          # 按门禁类别覆盖，全拒绝
bash scripts/check_deps_dag.sh               # 七档（默认空树不允许）
bash scripts/check_deps_dag.sh --selftest
# G3 wheel（三层：bin target / wheel 成员精确路径 / 安装路径）
bash build.sh && bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
# G4 夹具：工作区 + 干净检出（$TMP 必须定义）
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json
test -z "$(git status --porcelain -- fixtures/)"
git diff --exit-code HEAD -- fixtures/
git archive HEAD | tar -x -C "$TMP" && ( cd "$TMP" && python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json )
# G5 tag 与 MANIFEST 绑定（canonical = commit，不是 tag 对象）
test "$(git cat-file -t python-reference)" = tag
test "$(git rev-parse python-reference^{commit})" = "$(python -I -c 'import json;print(json.load(open("fixtures/MANIFEST.json"))["git_commit"])')"
test -f fixtures/manifests/p0.json
# G6 pytest / skip / not-proven（统一平台基线；禁裸 pytest rc）
bash tests/run_tests.sh tests/config tests/common --junitxml out/pytest-p0.xml
PYTEST_PLATFORM="${PYTEST_PLATFORM:-$(python -I -c 'import sys;print(sys.platform)')}"
python -I scripts/check_pytest_baseline.py --junit out/pytest-p0.xml --platform "${PYTEST_PLATFORM}"
python -I tools/parity/check_skips.py --junit out/pytest-p0.xml --platform "${PYTEST_PLATFORM}"
bash scripts/write_not_proven.sh --phase p0 --check
# G7 基线与 lock 不可变
git diff --exit-code HEAD -- parity/baseline
git diff --exit-code HEAD -- Cargo.lock
# G8 kv-conductor bin 改名（三层断言；成员必须是精确路径）
python -I -c 'import json,subprocess,sys; d=json.loads(subprocess.check_output(["cargo","metadata","--format-version","1","--no-deps"])); t=[x["name"] for p in d["packages"] if p["name"]=="kv-conductor" for x in p["targets"] if "bin" in x["kind"]]; sys.exit(0 if t==["motor-kv-conductor"] else (print(t),1)[1])'
python -I -c 'import json,sys;sys.exit(0 if "motor/kv_conductor/bin/motor-kv-conductor" in json.load(open("capabilities/wheel-expect.json"))["required_members"] else 1)'
# G9 harness 负控（并入 acceptance_selftest.sh；按门禁类别覆盖）
bash scripts/write_not_proven.sh --selftest
bash scripts/write_gate_summary.sh --selftest
bash scripts/check_pytest_baseline.py --selftest
bash scripts/record_phase_gate.sh --selftest
bash scripts/record_run_terminal.sh --selftest
bash scripts/check_deps_dag.sh --selftest
bash scripts/check_plan_roadmap_sync.sh --selftest
bash scripts/check_progress_schema.sh --selftest
# G10 方案-路线图同步（含路径存在性 / 断言集合 / allowlist 边镜像）
bash scripts/check_plan_roadmap_sync.sh --check-allowlist-edges
# G11 进度表 schema（单一拼写；Next ↔ not-proven open 集合一致）
bash scripts/check_progress_schema.sh
# G12 门禁记录（3 批 3 提交；p0 证据跨 host 与 linux-gate 两个执行面 → evidence[]）
bash scripts/record_phase_gate.sh --phase p0 --gate-rc 0 --rollback-rc 0 \
  --env linux-gate --rustc 1.95.0 \
  --source-head "<source_head>" --snapshot-sha "<snapshot_sha>" --snapshot-tree "<snapshot_tree>" \
  --started-at "<ISO8601Z>" --artifact out/linux-gate-rust-ci.log@sha256:"<hex>" \
  --junit out/pytest-p0.xml --junit-commit "<sha>" \
  --rollback-reverted "<p0-b3>" --rollback-reverted "<p0-b2>" --rollback-reverted "<p0-b1>" \
  --rollback-verified-for "<p0-b3>" \
  --commit "<p0-b1>" --commit "<p0-b2>" --commit "<p0-b3>"
```
- **依赖**：无。
- **回滚**：`git revert --no-edit <p0-b3> <p0-b2> <p0-b1>`；验证干净 worktree 上
  `bash tests/run_tests.sh tests/config tests/common --junitxml out/pytest-rb.xml` + `check_pytest_baseline.py`
  无新增失败（tag `python-reference` 保留，不因 revert 丢弃），并 `record_phase_gate.sh --phase p0 --rollback-rc 0`。
- **关键风险**：workspace 化让 cargo target 目录上移，`build.sh:136`、`scripts/ensure_rust.sh:298`、
  `native.py:115-117` 三处静默失配 → 打出无 `.so` 的 wheel。门禁用 `wheel_gate` 在 p0 就跑通并存快照。
  次要风险：把开关接线/fake 组件/业务空壳塞进基座（A39 禁止以"十项交付"名义无限扩张；p0 固定 3 批）。

### Phase 1: 双运行时开关 + fake 组件 + 契约套件骨架 + 启动分派器（scripts/motor-run）
- **目标**：把"行为"从白盒单测里抽成语言中立资产；建立逐组件运行时开关、无 NPU 可跑的 fake 栈、
  以及**跨进程监督与配置传递契约**（A21/A22 —— 这是 p17/p18 混合栈的唯一基础）。
- **批结构**：单批（开关 + fakes + 契约骨架 + 两条契约测试）。
- **预估文件**：15–25 个，约 1.5k 行（含 Python 采集器与 fakes）：
  `motor/_runtime_switch.py`（解析 `MOTOR_RUNTIME*`，默认 `python`，`STRICT=0` 缺二进制 → WARN + 回退，`STRICT=1` → 硬失败）、
  各组件入口的 bin-first 启动分支、`CoordinatorDaemon` 的 `SubprocessRoleAdapter`
  （`Popen([bin/motor-coordinator, "--role", X, "--daemon-pid", pid, "--config", <snapshot>])`；
  `daemon_pid` 走 argv 而非环境变量；`is_running()/stop()/start()` 语义与三阶段终止不变，规模 <150 行）、
  **effective-config 快照写出逻辑**（daemon 侧 tmp+rename；Python 适配器同样走快照）、
  `tests/contract/**`、`fixtures/` 采集扩展、`tools/fakes/{engine,controller,conductor}`、
  `out/runtime_provenance.json` 初始化与写入器。
- **Success Criteria**
```bash
bash tests/run_tests.sh                                                                  # 默认 python 全量零回归
bash tests/run_tests.sh tests/contract/                                                   # 新契约套件在 python 模式全绿
MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1 bash tests/run_tests.sh tests/contract/   # 无二进制 → 必须非零
MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=0 bash tests/run_tests.sh tests/contract/   # 缺二进制 → WARN+回退，退 0
python -I -c 'import json;c=json.load(open("out/runtime_provenance.json"))["components"]["coordinator"];assert c["degraded"] is True'
MOTOR_RUNTIME_COORDINATOR_ROLE=bogus bash tests/run_tests.sh tests/contract/switch/        # 非法值必须非零
cargo test -p motor-conformance --test role_adapter_contract                              # 记录 Python 侧 spawn/stop 契约基线
cargo test -p motor-conformance --test supervisor_contract                                # A21 四条：name 表 / exitcode≠0 致命 / TERM→join10s→KILL / is_running=any(alive)
cargo test -p motor-conformance --test config_snapshot                                    # A22：原子快照 + argv 下发 + 热加载后新 spawn 见新值 + 子进程不重读 user_config.json
cargo test -p motor-conformance --test dispatcher_contract                                # 分派器组件/角色 -> Python 入口或 Rust bin 映射
bash scripts/assert_runtime_matrix.sh --expect python                                     # provenance 矩阵读取器可用（角色行 schema 已初始化）
bash scripts/motor-run --component coordinator --role obs --print-entry                   # 分派器可解析（python 入口）
python -I -c 'import json;d=json.load(open("out/runtime_provenance.json"));r=d["components"]["coordinator"]["roles"];assert all(k in r for k in ("daemon","obs","mgmt","infer"))'
bash scripts/parity.sh --area http --dump-only && bash scripts/parity.sh --area http --check
```
- **依赖**：p0。
- **回滚**：`unset MOTOR_RUNTIME MOTOR_RUNTIME_STRICT; git revert --no-edit <p1-sha>`；
  验证 `bash tests/run_tests.sh` 退 0（默认 python 模式）。
- **关键风险**：把白盒单测当契约搬运（"移植了测试却丢了行为"）。门禁：语料只允许**协议级输入输出**，
  禁止把 Python 内部对象 `repr` 写进语料；`SubprocessRoleAdapter` 的停止语义走样会让混合栈无法回滚；
  配置若仍走内存对象下发给 Rust 子进程，p17 会出现"同配置不同行为"且无 CI 信号（A22 是硬约束）。

### Phase 2: 类型与线协议（motor-types、motor-protocol） —— DTO/枚举/常量 + HTTP msg + ZMQ 帧，字节级冻结
- **目标**：`Instance`/`Endpoint`/`PDRole`/`InsStatus`(5)/`InsConditionEvent`(6)/`ObserverEvent`/`RequestInfo`/常量（10s/300s）
  + 13 个 HTTP msg 模型 + ZMQ `SchedulerRequest/Response`、3 个 topic、>1024B 分帧；
  并吸收共享符号：`AlarmSink` trait、`DispatchProfile`/`classify_vllm_dispatch_profile`、
  `Metric`/`MetricType`、image header 解析（去 Pillow 依赖）、conductor `/query` 的 msgpack 编码、HTTP 错误体生成器。
- **批结构**：单批；两个叶子 crate（types 先于 protocol）。
- **预估文件**：约 24 个，约 6.2k 行（types 4.5k + protocol 1.7k）；`AlarmSink` 倒置只动 `Instance` 的告警出口，不引入 controller 类型。
- **Success Criteria**
```bash
cargo test -p motor-types -p motor-protocol
cargo test -p motor-conformance --test dto_golden        # 13 模型必填字段集合相等 + 线格式逐字节
cargo test -p motor-conformance --test zmq_encode        # map 编码必须含 null 字段，不得省略任何键
cargo test -p motor-protocol --test topics               # 三个 topic 常量含 agent_status
cargo test -p motor-protocol --test conductor_query      # /query msgpack 逐字节（model/block_size/token_ids/tenant_id）
cargo test -p motor-protocol --test http_error_body      # {"detail"} 与 {"error":{message,type,code}} 两个生成器
cargo test -p motor-types --test metric_types            # Metric/MetricType 枚举与序列化
cargo test -p motor-types --test image_header            # 仅读图头的 SOF/IHDR 解析
python -I scripts/check_manifest_append_only.py --phase p2 --at <p2-baseline> --path fixtures/manifests/p2.json   # golden 纯追加登记（--at = phase 首改分片的父提交，不得用 <p2-sha>）
bash scripts/check_deps_dag.sh --stage cargo-exact                    # crate 精确依赖边
bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p2  # 到期承诺
test -z "$(cargo tree -p motor-types --edges normal --prefix none | tail -n +2 | grep '^motor-')"  # types 无内部依赖（可执行形态）
```
- **依赖**：p1。
- **回滚**：`git revert --no-edit <p2-sha>`（按 `out/gate-p2.json.commits[]` 逆序）；验证按 PLAN「统一回滚验证谓词」：
  `motor-types`/`motor-protocol` 已从 member 集合与 `Cargo.lock` 消失、`cargo check --workspace --locked` 退 0，
  且 `cargo test -p kv-conductor -p motor-conformance --locked` 退 0；回滚日志落 `out/p2-rollback-drill.attempt<N>.log` 并登记为 gate artifact。
- **关键风险**：msgspec 的 `null` 字段被 `skip_serializing_if` 省略 → 帧字节不同；
  `serde_json::Map` 默认 BTreeMap 重排键 → 零拷贝 blob 与 ETCD JSON 字节序漂移。门禁：必须断言**字节**，不做 round-trip 自证。
  次要风险：`AlarmSink` 若定义在 types 之外，`types → controller` 的反向依赖会在 p8 复现（实测 `instance.py:479,570`）。

### Phase 3: 日志与配置模型（motor-log、motor-config） —— 日志格式化/文件命名先于配置；配置模型/默认值/校验顺序 + role SHM 常量
- **目标**：批 A 交付 `motor-log`（日志格式化/`%s` 延迟语义/级别/`processName` 冻结名表/
  `{hostname}_{pid}.log` 命名与 gzip 旋转/合并日志写入/三个 grep 锚点），**只依赖 `motor-types`**；
  批 B 交付 `motor-config`（`motor/config/` 13 文件 5,098 行 → 类型化模型 + 默认值 + 校验顺序 + 热加载 skip-set
  + `generate_config_sample`），并可依赖 `motor-log`；
  同时把 **role SHM 常量**（名 `coordinator_standby_role`、size 9、三字节语义、stale 5s）落进 `motor-config`，
  把 `common/utils/{env,ip,validators,patch_check}` 归入 `motor-config`（`ip` 若被 types 使用则上移 types）。
- **批结构**：批 A `motor-log`（6 文件 ≈1.2k）→ 批 B `motor-config`（18 文件 ≈5.6k）。批 A 门禁绿才开批 B；
  `motor-config` 只允许 `use motor_log`，不得反向依赖 `motor-rt`。
- **预估文件**：约 24 个，约 6.8k 行（±15% 贴软上限，按批规则合规）。
- **Success Criteria**
```bash
# 批 A
cargo test -p motor-log
cargo test -p motor-log --test log_format          # %s 惰性格式 + 可配置模板 + 最终文本
cargo test -p motor-log --test process_names       # MgmtServer / obs / infer worker 等冻结名表
cargo test -p motor-log --test file_naming         # {hostname}_{pid}.log + gzip 旋转产物名
cargo test -p motor-log --test log_anchors         # 3 个 grep 锚点逐字
test -z "$(cargo tree -p motor-log --edges normal --prefix none | tail -n +2 | grep -E '^motor-(config|rt)( |$)')"  # 批 A 依赖纯度（可执行形态）
# 批 B
cargo test -p motor-config
cargo run -p motor-config --bin motor-config-dump -- --corpus fixtures/config > out/config.json
cargo test -p motor-conformance --test config_parity      # 26/26 相等（25 份 model_configs + 1 份 examples），diff == 0
cargo test -p motor-conformance --test config_defaults    # 每个模型 --emit-defaults 逐字段
cargo test -p motor-config --test unknown_keys            # 未知键 ignore（对齐 pydantic/dataclass），不得 deny
cargo test -p motor-conformance --test config_negative    # ≥8 类负例（未知键/类型错/枚举越界/缺必填），期望来自冻结 Python
cargo test -p motor-config --test role_shm_constants      # 名/size 9/MASTER 1/STANDBY 0/ISOLATED 2/stale 5.0s
MOTOR_RUNTIME_STRICT=1 bash tests/run_tests.sh tests/contract/config/     # 非法配置的拒绝类别一致
python -I scripts/check_manifest_append_only.py --phase p3 --at <p3-baseline> --path fixtures/manifests/p3.json   # 26 份配置 + golden 纯追加登记（--at = phase 首改分片的父提交）
MOTOR_RUNTIME_STRICT=1 bash tests/run_tests.sh tests/contract/config/ --junitxml out/p3-contract.xml --meta out/p3-contract.meta.json  # 批 B python 契约腿（linux-gate 执行；win32 skip 必须入基线）
python -I tools/parity/check_skips.py --junit out/p3-contract.xml   # skip 集合 ⊆ 平台基线
python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json                        # 分片 sha 逐条校验
```
- **依赖**：p2。
- **回滚**：`git revert --no-edit <p3-sha>`（按批逆序，提交集合见 `out/gate-p3.json.commits[]`）；验证按 PLAN「统一回滚验证谓词」：
  `motor-log`/`motor-config` 已从 member 集合与 `Cargo.lock` 消失、`cargo check --workspace --locked` 退 0，
  `cargo test -p motor-types -p motor-protocol -p kv-conductor -p motor-conformance --locked` 退 0，
  且 `bash tests/run_tests.sh tests/config`（基线差分 new failures==0）；回滚日志落 `out/p3-rollback-drill.attempt<N>.log` 并登记为 gate artifact。
- **关键风险**：pydantic/dataclass 的隐式默认值、别名、校验顺序（`coordinator.py` 1805 行）在 serde 里极易丢；
  未知字段策略与 Python 不一致会让合法配置启动失败。门禁：全模型 default dump 逐字段 0 diff + 未知键显式测试。
  次要风险：`motor-log` 若把 ZMQ handler/collector 拉进来，会反向依赖 `motor-protocol`，config↔rt 环换了个位置复现（A30）。
  **配置侧不得打印日志**（校验失败返回错误对象，由调用方决定是否记录），否则 config→log 变成 config→rt。

### Phase 4: 公共运行时（motor-rt、motor-sys、motor-api-client） —— tracing/etcd/http/TLS/alarm/端口 + 共享 HTTP 客户端
- **目标**：批 A `core`：`motor-rt` 的 tracing/OTLP（grpc+http 选型写死）、`Application`/Standby、utils（net/ip/port/watcher）、
  `config_watch` 热加载去抖、`log_collector`（ZMQ log handler，**留 `motor-rt`**）+ `motor-sys`（`prctl`/`setsockopt`/`getppid` 薄封装）；
  批 B `io`：etcd（**CPython repr 兼容 checksum** + lease + lock + `_data_version`，传输选型由 `decisions/p4-batch-b.md#1` 记录（v3 JSON gateway）；不得据此新增契约）、
  http client/TLS（含证书校验与 API key 加密）、alarm（`AlarmSink` 实现侧）、`port_allocator` 端口覆盖语义、
  `motor-api-client`（conductor `/query`、native-engine 管理端点、controller 健康/注册子集；只做传输与编码）。
- **批结构**：批 A（约 20 文件 ≈4.5k）→ 批 B（约 18 文件 ≈4.5k）。批 A 绿才开批 B。
  **进入条件提醒**：p6 开工前批 B 的 `http_faults` 必须已绿（下游会隐性消费 B 的产物）。
- **预估文件**：约 38 个，约 9k 行（机械+硬语义混合；上限与豁免见 PLAN A39，但不得免验）。
- **Success Criteria**
```bash
# 批 A（每批一条 evidence 行、一行一树）：本 phase 所有 <crate> 一律 motor-rt
cargo test -p motor-rt --test app_lifecycle && cargo test -p motor-sys
cargo test -p motor-rt --test log_collector_zmq      # ZMQ handler/collector 与 Python 帧格式一致
cargo test -p motor-rt --test config_watch           # 热加载去抖时序
# 批 B：每个具名 target 先 --list 计数 >=1（A12.11）
cargo test -p motor-rt --test etcd_checksum_parity -- --list
cargo test -p motor-rt --test etcd_lease_lock -- --list
cargo test -p motor-rt --test http_faults -- --list
cargo test -p motor-rt --test cert_validation -- --list
cargo test -p motor-rt --test key_encryption -- --list
cargo test -p motor-rt --test port_allocator -- --list
cargo test -p motor-rt --test alarm_sink -- --list
cargo test -p motor-api-client -- --list
cargo test -p motor-rt --test etcd_checksum_parity   # ≥200 条 checksum 互读
cargo test -p motor-rt --test etcd_lease_lock
cargo test -p motor-rt --test http_faults            # 超时/500/断连/TLS 校验失败/不支持的 TLS 选项启动即 fail-closed
cargo test -p motor-rt --test cert_validation        # RSA≥3072 / 签名算法白名单 / CRL / 证书-私钥匹配 / 错误文案
cargo test -p motor-rt --test key_encryption
cargo test -p motor-rt --test port_allocator
cargo test -p motor-rt --test alarm_sink
cargo test -p motor-api-client
# purity（A20 三步模板；命令逐字见 PLAN §p4 细节）
cargo tree -p motor-api-client --edges normal --depth 1 --prefix none > out/p4-api-client-tree.log 2>&1
tail -n +2 out/p4-api-client-tree.log | grep '^motor-' | sed -E 's/ v[0-9].*//; s/ \(\*\)$//' | sort -u > out/p4-api-client-purity-direct.log
printf '%s
' motor-config motor-protocol motor-rt motor-types | sort > out/p4-api-client-purity.expected
diff -u out/p4-api-client-purity.expected out/p4-api-client-purity-direct.log
cargo tree -p motor-api-client --edges normal --prefix none > out/p4-api-client-purity-forbid.log 2>&1
if grep -qE '^motor-(deployer|coordinator|controller|node-manager|scheduler|router|metrics)' out/p4-api-client-purity-forbid.log; then
  echo 'PURITY_FORBIDDEN_EDGE'; exit 1
fi
# Python 契约腿（linux-gate；超集规则：tests/config tests/common 是平台分片 source_scope，contract/common 是本 phase 新增）
MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 bash tests/run_tests.sh tests/config tests/common tests/contract/common/ \
  --junitxml out/p4-contract.xml --meta out/p4-contract.meta.json
python -I scripts/check_pytest_baseline.py --junit out/p4-contract.xml --platform linux --meta out/p4-contract.meta.json --scope tests/contract/common/
python -I tools/parity/check_skips.py --junit out/p4-contract.xml --platform linux
# 6 主题覆盖断言（>=6 模块、每模块 >=1 testcase）见 PLAN §p4 细节
python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json
python -I scripts/check_manifest_append_only.py --at <p4-baseline> --path fixtures/manifests/p4.json
bash scripts/check_deps_dag.sh --stage cargo-exact
bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p4
```
- **批 B 夹具**：`fixtures/manifests/p4.json` 在批 B 交付时创建，登记 `cert_validation`/`key_encryption`/`etcd_checksum_parity` 的冻结期望值（A12），并由 `python -I scripts/check_manifest_append_only.py --at <p4-baseline>` 机检并断言 `appended==N`；批 A 不预置该文件。
- **crate 归属（第 19 轮）**：本 phase 所有 `<crate>` 一律为 `motor-rt`（A2 唯一确定）；归属说明以 `decisions/p4-crate-map.md#p4-crate-map` 记录，**是描述性引用，不是 acceptance 证据**；验收证据必须是逐字含 `-p motor-rt` 的具名 `cargo test` 日志。
- **etcd 来源与 triage（第 21 轮）**：etcd 来源必须是 linux-gate 上的单节点 etcd（二进制或容器，二选一并在 decision 记录）；不可得时按 A-14 记 `out/not-proven-p4.json` 的 `closeable_by=local` open（`missing[]`/`rerun_predicate`），p4 记 `blocked`，绝不 skip。
- **etcd 实机互读（第 27 轮）**：`bash workflow/linux-gate.sh --exec scripts/p4_etcd_interop.sh --direction {rust-to-python,python-to-rust,lease-lock}`；断言与 artifact 见 PLAN §p4 细节。
- **依赖**：p2 p3。
- **回滚**：`git revert --no-edit <p4-sha>`（按批逆序）；验证按 PLAN「统一回滚验证谓词」：
  `motor-rt`/`motor-sys`/`motor-api-client` 已从 member 集合与 `Cargo.lock` 消失、`cargo check --workspace --locked` 退 0，
  且 `cargo test -p motor-types -p motor-protocol -p motor-log -p motor-config -p kv-conductor -p motor-conformance --locked` 退 0（linux-gate）；
  回滚日志落 `out/p4-rollback-drill.attempt<N>.log` 并登记为 gate artifact。
- **关键风险**：ETCD checksum 依赖 CPython `str()` 的 repr 格式（单引号、`True`/`None`、浮点最短表示、嵌套转义），
  这是**回滚通道的硬前提**，一旦不一致恢复时会丢弃整份状态；checksum 实现只允许存在一处（A3）。
  证书校验（`cert_util.py` 855 行）目前无对拍集，必须在本 phase 建。
  `motor-api-client` 若吸收组件 DTO 或业务重试逻辑，`scheduler/metrics → api` 环会换个位置复现（A31）。
  etcd 不可得时按上方「etcd 来源与 triage」记 `not-proven` open + `blocked`，**不判代码 FAIL、不 skip**。

### Phase 5: Workload SHM rlib + C ABI 冻结（mindie-workload-shm） —— 安全 Rust API，ABI 3 / schema 5 冻结，零内部依赖
- **目标**：在既有 `workload_shm_rs` 上扩安全 Rust API（Coordinator 直接 `use` rlib，去掉 ctypes），
  C ABI 3 / schema 5 / 64B header / 32B entry / 三个 SHM 名全部冻结，`libmindie_workload_shm.so` 路径不变；
  **保持零内部依赖**（只允许第三方依赖，`libc` 等），并顺手修正 `Cargo.toml`/`native.py` 中 "schema 4" 的过期文档。
- **批结构**：单批。
- **预估文件**：约 6 个，约 2.2k 行（存量 1.7k + 安全 API）。
- **Success Criteria**（命令细节逐字见 PLAN §p5 细节；本节不复述契约）
```bash
cargo test -p mindie-workload-shm --test layout
cargo test -p mindie-workload-shm --test cas_aba
cargo test -p mindie-workload-shm --test mixed_version
# 单一门禁入口（强制重建 + 三处 sha256 绑定 + 纯度模板 + docs grep + shm_cross_read）
bash workflow/linux-gate.sh --exec scripts/p5_gate.sh
bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
```
- **依赖**：p1（workspace/harness + 双运行时基线；本 crate 无内部 crate 依赖，故不再等 p2/p3）。
- **回滚**：`git revert --no-edit <p5-sha>`；验证按 PLAN「统一回滚验证谓词」：`rm -f` 打包 `.so` 后
  `SKIP_WORKLOAD_SHM_BUILD=0 SKIP_KV_CONDUCTOR_BUILD=0 bash build.sh` 退 0、日志含 `cargo-built` 且 `.so` 重新产出
  （**不得**断言该产物消失）+ `cargo test -p mindie-workload-shm --locked` 退 0 +
  `cargo test -p kv-conductor -p motor-conformance --locked` 退 0（linux-gate）；
  回滚日志落 `out/p5-rollback-drill.attempt<N>.log` 并登记为 gate artifact（不删 Python SHM 包装）。
- **关键风险**：另起一套 SHM 实现（布局漂移）会让混跑期 token 账本损坏，症状表现为"负载不均"而非报错。
  门禁：布局常量只允许一处定义；CI 禁止该 crate 被复制或新增 offset 常量；ABI 变更必须两侧同步。
  次要风险：`.so` 必须与运行镜像同 OS 族/glibc 构建（Euler 产物塞 Ubuntu 会加载失败）。

### Phase 6: NodeManager 主链路 —— 管理 API/daemon/native engine/监督/心跳注册；启动路径经分派器可选中 motor-node-manager
- **目标**：管理 API（start/stop/pause/resume/engine-restart/status/readiness）、daemon、NativeEngineService、
  vLLM/SGLang backend CLI 构造、ProcessSupervisor、HeartbeatManager、RegisterManager、
  服务插件注册表（`core/services/{registry,protocols}.py` 336 行）、`api_client/controller_api_client.py`；
  **启动路径子集**同时切到 `bin/motor-node-manager`，二进制进 wheel。
- **批结构**：两批——批 1（api + daemon + supervisor + heartbeat/register）、批 2（native engine + backends + registry）。
- **预估文件**：约 25 个，约 6k 行；本 phase 定义 `aux` feature 且**默认关闭**（p7 的代码不得进本 phase 门禁）。
- **Success Criteria**
```bash
cargo test -p motor-node-manager
cargo test -p motor-node-manager --test argv_golden     # ≥40 组（engine × role × headless × TP/DP）逐 token + env（ASCEND_RT_VISIBLE_DEVICES/VLLM_HOST_IP/MC_USE_IPV6=1）
cargo test -p motor-node-manager --test supervisor      # Linux：进程组 / start_new_session / kill 语义 / generation 校验
cargo test -p motor-node-manager --test services_registry
cargo test -p motor-node-manager --test no_residual_engine   # 启动/停止后无残留引擎进程
MOTOR_RUNTIME_NODEMANAGER=rust MOTOR_RUNTIME_STRICT=1 bash tests/run_tests.sh tests/contract/node_manager/
bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
python -I -c 'import json,sys;sys.exit(0 if "motor/node_manager/bin/motor-node-manager" in json.load(open("capabilities/wheel-expect.json"))["required_members"] else 1)'
```
- **依赖**：p3 p4。
- **回滚**：`MOTOR_RUNTIME_NODEMANAGER=python` + 重启 NodeManager（未发布则 `git revert`）；
  验证 `MOTOR_RUNTIME_NODEMANAGER=python bash tests/run_tests.sh tests/contract/node_manager/` 退 0。
- **关键风险**：argv 顺序与 env 看似等价实则不同；survivor 判定与 generation 校验漏掉会静默改变故障路径；
  `start_new_session`/SIGKILL 语义在 tokio 下需要显式处理。**自欺门禁**："能拉起引擎"不算完成，必须 argv 逐 token 比对。
  次要风险：`aux` feature 默认开启会把 p7 代码带进门禁，使 p6 无法独立验收。

### Phase 7: NodeManager 辅助面（FT / virtual / KV launcher / yuanrong / DP 代理） —— 引擎 FT、virtual inference、KV 生命周期由 Rust launcher 启动
- **目标**：EngineFtManager（含 404 重探）、virtual inference（spec/requesters/AI Cube 采样）、
  KV 服务生命周期（memcache / mooncake 两路 / **yuanrong**，`core/services/yuanrong/lifecycle.py` 484 行，
  `dscli start/stop` argv 逐 token、10s·2^n 退避上限 300s、就绪/停止/强杀 30/30/5s）、
  snapshot 粘合、DP scale-down 代理（guard/status/apply/finalize）。
  KV 第三方载荷由 Rust launcher `bin/motor-kv-shim --kind {memcache-ls,mooncake-ascend-850,mooncake-ascend-800i,mooncake-tcp}`
  按冻结 argv/env 启动；**不得新增 `motor_shims` 或任何可导入的 Motor Python 模块**（A36）。
- **批结构**：两批——批 1（engine FT + virtual inference + snapshot + DP 代理）、批 2（KV launcher + yuanrong）。
- **预估文件**：约 22 个，约 4.7k 行（含 yuanrong ≈0.7k、launcher ≈0.4k）。
- **Success Criteria**
```bash
cargo test -p motor-node-manager --features aux --locked
cargo test -p kv-conductor --test vllm_event_map_golden --locked          # Python 参考夹具；关闭 p0 的 vLLM 解码 not-proven 条目
cargo test -p motor-node-manager --features aux --test kv_launcher_argv   # 每个 kind：argv 逐 token + env + (-c 字面量) sha256 与 fixture 全等
cargo test -p motor-node-manager --features aux --test yuanrong_lifecycle # dscli argv / 退避 / 三组超时
cargo test -p motor-node-manager --features aux --test kv_shim_supervision # SIGKILL + wait 5s / 启动即退检测 / _STARTUP_GRACE_SEC
# 同一提交：build.sh 的 node-manager 构建加 --features aux；setup.py 打包 motor/node_manager/bin/motor-kv-shim；wheel-expect.json 增精确成员
SKIP_NODE_MANAGER_BUILD=0 bash build.sh
bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
python -I -c 'import json,sys;sys.exit(0 if "motor/node_manager/bin/motor-kv-shim" in json.load(open("capabilities/wheel-expect.json"))["required_members"] else 1)'
WHEEL=$(find dist -maxdepth 1 -name 'motor-*.whl' -print -quit)
bash scripts/wheel_internal_bin.sh --wheel "$WHEEL" --member motor/node_manager/bin/motor-kv-shim -- --kind memcache-ls --print-argv
! grep -rn 'motor_shims' --include='*.py' --include='*.sh' --include='*.md' motor/ examples/ crates/ docs/
if MOTOR_KV_STORE_PYTHON=/nonexistent bin/motor-kv-shim --kind memcache-ls; then exit 1; fi   # fail-closed + stderr 文案
test -s out/not-proven-p7.json                                             # npu-smi / dscli-cluster 以 deferred 登记
GATE_START_EPOCH=$(date +%s)
MOTOR_RUNTIME_NODEMANAGER=rust MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 bash tests/run_tests.sh tests/config tests/common tests/contract/node_manager/ --junitxml out/p7-contract-rust.xml --meta out/p7-contract-rust.meta.json
python -I -c 'import os,sys;sys.exit(0 if os.stat("out/runtime_provenance.json").st_mtime>=float(sys.argv[1]) else 1)' "$GATE_START_EPOCH"
python -I -c 'import json;c=json.load(open("out/runtime_provenance.json"))["components"]["node-manager"];assert c["actual"]=="rust" and c["degraded"] is False and c["binary_sha256"]'
python -I scripts/check_pytest_baseline.py --junit out/p7-contract-rust.xml --platform linux --meta out/p7-contract-rust.meta.json --scope tests/contract/node_manager/
python -I tools/parity/check_skips.py --junit out/p7-contract-rust.xml --platform linux
# gate 重记必须带 --env-evidence MOTOR_RUNTIME_NODEMANAGER=rust / MOTOR_RUNTIME_STRICT=1 / MOTOR_TEST_NO_INSTALL=1
bash workflow/linux-gate.sh --exec scripts/p7_gate.sh
```
- **依赖**：p6。
- **回滚**：`MOTOR_RUNTIME_NODEMANAGER=python` + 重启；验证同上门禁在 python 模式退 0。
- **关键风险**：与 p10 共享 contract（global DP rank 身份、guard lease ≤300s、finalize 幂等）必须同源；
  `npu-smi` 缺失时的降级路径；CI 只能验到"决策与状态机"，执行层留给 p21。
  **硬约束**：豁免载荷（`memcache_hybrid`、mooncake SDK、`dscli`）不得寄生在 `motor` 包内，否则 cutover 后一并失效。
  **已知行为差**：进程名（comm）跨 `exec` 会重置，`LocalService` 标题与 `motor.common.logger` 格式无法在子进程复现 →
  launcher 设 `argv[0]=LocalService` 并在 `not-proven` 登记"comm 不等价"。

### Phase 8: Controller 核心（含 bin/motor-controller） —— 19 条迁移/Observer/EventPusher/ETCD/主备；启动路径经分派器可选中
- **目标**：`InstanceManager`（5 状态 × 6 事件 = 19 迁移）、Observer、EventPusher、ControllerAPI、
  ETCD 持久化、Application/主备切换、`controller/observability/**`（含 `inventory_collector.py`）、`recovery_service.py`；
  交付 `bin/motor-controller` 并把**启动路径子集**切过去，二进制进 wheel。
- **批结构**：两批——批 1（InstanceManager + Observer + EventPusher + API）、批 2（ETCD 持久化 + 主备 + observability/recovery + bin）。
- **预估文件**：约 24 个，约 6.3k 行。
- **Success Criteria**
```bash
cargo test -p motor-controller --locked -- --list
cargo test -p motor-controller --test state_machine_matrix   # 30 格全枚举：仅 19 合法，11 条非法必须被拒绝
cargo test -p motor-controller --test heartbeat_guard        # ACTIVE+TIMEOUT 迁移前必须先探测 NodeManager 健康
cargo test -p motor-controller --test event_pusher           # 失败增量→一次全量 SET / 失败 SET 不递归入队 / 不推进指纹
cargo test -p motor-controller --test etcd_restore           # 必须真跑（ignore/skip 判 FAIL）：p4 写出的 Python 快照可被 Rust 恢复
cargo test -p motor-controller --test observability
cargo test -p motor-types -p motor-protocol --locked         # 上游冻结层回归
GATE_START_EPOCH=$(date +%s)
MOTOR_RUNTIME_CONTROLLER=rust MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 bash tests/run_tests.sh tests/config tests/common tests/contract/controller/ --junitxml out/p8-contract-rust.xml --meta out/p8-contract-rust.meta.json
python -I -c 'import os,sys;sys.exit(0 if os.stat("out/runtime_provenance.json").st_mtime>=float(sys.argv[1]) else 1)' "$GATE_START_EPOCH"
python -I -c 'import json;c=json.load(open("out/runtime_provenance.json"))["components"]["controller"];assert c["actual"]=="rust" and c["degraded"] is False and c["binary_sha256"]'
python -I scripts/check_pytest_baseline.py --junit out/p8-contract-rust.xml --platform linux --meta out/p8-contract-rust.meta.json --scope tests/contract/controller/
python -I tools/parity/check_skips.py --junit out/p8-contract-rust.xml --platform linux
MOTOR_RUNTIME_CONTROLLER=python MOTOR_TEST_NO_INSTALL=1 bash tests/run_tests.sh tests/config tests/common tests/contract/controller/ --junitxml out/p8-contract-python.xml --meta out/p8-contract-python.meta.json
python -I scripts/check_pytest_baseline.py --junit out/p8-contract-python.xml --platform linux --meta out/p8-contract-python.meta.json --scope tests/contract/controller/
bash scripts/motor-run --component controller --print-entry
bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
python -I -c 'import json,sys;sys.exit(0 if "motor/controller/bin/motor-controller" in json.load(open("capabilities/wheel-expect.json"))["required_members"] else 1)'
python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json
python -I scripts/check_manifest_append_only.py --at <p8-baseline> --path fixtures/manifests/p8.json
bash workflow/linux-gate.sh --exec scripts/p8_gate.sh
```
- **依赖**：p4。
- **回滚**：`MOTOR_RUNTIME_CONTROLLER=python` + 重启 Controller；验证 `MOTOR_RUNTIME_CONTROLLER=python bash tests/run_tests.sh tests/contract/controller/` 退 0。
- **关键风险**：心跳超时常量是硬编码（10s / 300s）而非配置项；`forced_separated_instances` 不落盘；
  EventPusher 三条语义（失败增量 → 一次全量 SET、失败 SET 不再递归入队、不推进指纹）。
  `etcd_restore` 若被 `#[ignore]` 掩盖，等于回滚通道从未验证。

### Phase 9: Controller 故障证据层 —— 真实 watch 传输适配器 + Node/ConfigMap 会话 / ConfigMap 两代键名 / FaultLevel 证据链 / FaultManager 运行时接线（两批；传输与接线为第 40 轮 fix-up，不新增批次）
- **目标**：`motor-api-client` 最小 watch 传输适配器（Pod discovery + Node/ConfigMap 请求/记录/feed）、
  k8s-gated Node/ConfigMap 会话、ConfigMap 两代键名解析、FaultLevel 映射、证据快照、FaultManager 主流程，
  以及 transport → sessions → `FaultManager` → `FaultDecisionSink` 的运行时接线（第 40 轮 fix-up）。
- **批结构**：两批（批 1 `10d69aed`/`acbc2db4`；批 2 `35724f2d`/`fc316989`；第 40 轮 fix-up 追加时间序提交，不新增批次；
  `k8s` feature 默认关闭）。
- **预估文件**：约 18 个，约 6k 行。
- **Success Criteria**
```bash
cargo test -p motor-controller --features k8s --locked --lib \
    --test configmap_golden --test watch_replay --test fault_manager \
    --test watch_transport --test fault_runtime_wiring
for target in configmap_golden watch_replay fault_manager watch_transport fault_runtime_wiring; do
    cargo test -p motor-controller --features k8s --locked --test "$target" -- --list
done
MOTOR_RUNTIME_CONTROLLER=rust MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 \
    bash tests/run_tests.sh tests/config tests/common tests/contract/controller/ft/ \
    --junitxml out/p9-contract-rust.xml --meta out/p9-contract-rust.meta.json
python -I scripts/check_pytest_baseline.py --junit out/p9-contract-rust.xml --platform linux \
    --meta out/p9-contract-rust.meta.json --scope tests/contract/controller/ft/
python -I tools/parity/check_skips.py --junit out/p9-contract-rust.xml --platform linux
python -I scripts/p9_check_contract_themes.py out/p9-contract-rust.xml
bash scripts/check_deps_dag.sh --stage features --current-phase p9
bash scripts/p9_gate.sh
bash scripts/p9_gate.sh --selftest
# gate 记录：--env-evidence MOTOR_RUNTIME_CONTROLLER=rust --env-evidence MOTOR_RUNTIME_STRICT=1
```
- **依赖**：p8。
- **回滚**：`MOTOR_RUNTIME_CONTROLLER=python` + 重启；验证 python 态契约三件套 rc0 且
  `components["controller"].actual=="python"`；另按批做 `git revert` 演练（每段独立
  `out/p9-rollback-seg{1,2}.attempt<N>.log`）；回滚后 `cargo test -p motor-controller --locked --lib` +
  p8 非 etcd 具名 targets 与 `cargo check --workspace --locked` 仍 rc0。
- **关键风险**：watch 重连丢事件 → 漏隔离（高危动作）；resourceVersion 语义与现客户端的差异。
  无集群时只能验"录制事件 → 证据 → 决策"，真实 live watch 记 `not-proven-p9.json`（仅覆盖集群不可得）。

### Phase 10: Controller 策略层 —— 8 个策略 + DP scale-down 事务 + ServingOverlay + can_serve（默认 feature，消费 `fault_types`）
- **目标**：策略生成 **8 个**（ScaleP2D / NmSuicide / EngineRelaunch / FastRecovery / `DpScaleDownStrategy` /
  `InstanceReconfigurationStrategy` / `TokenReinferenceStrategy` / 其余策略）、
  `fault_tolerance/{dp_scale_down,serving_overlay,recovery_planner,pod_lifecycle}` 归属、
  DP scale-down 事务（guard/status/apply/finalize）、ServingOverlay、`can_serve` 收敛。
- **批结构**：两批——批 1（策略表 + `dp_scale_down`）、批 2（ServingOverlay + recovery_planner + pod_lifecycle + can_serve）。
- **预估文件**：约 14 个，约 5.5k 行。
- **Success Criteria**
```bash
cargo test -p motor-controller --locked --lib \
    --test strategy_matrix --test dp_scale_down_txn \
    --test serving_overlay --test can_serve_convergence
for target in strategy_matrix dp_scale_down_txn serving_overlay can_serve_convergence; do
    cargo test -p motor-controller --locked --test "$target" -- --list
done
MOTOR_RUNTIME_CONTROLLER=rust MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 \
    bash tests/run_tests.sh tests/config tests/common tests/contract/controller/ \
    --junitxml out/p10-contract-rust.xml --meta out/p10-contract-rust.meta.json
python -I scripts/check_pytest_baseline.py --junit out/p10-contract-rust.xml --platform linux \
    --meta out/p10-contract-rust.meta.json --scope tests/contract/controller/
python -I tools/parity/check_skips.py --junit out/p10-contract-rust.xml --platform linux
bash scripts/write_not_proven.sh --phase p10 --check
bash scripts/p10_gate.sh
bash scripts/p10_gate.sh --selftest
# gate 记录：--env-evidence MOTOR_RUNTIME_CONTROLLER=rust --env-evidence MOTOR_RUNTIME_STRICT=1
```
- **依赖**：p9。
- **回滚**：`MOTOR_RUNTIME_CONTROLLER=python` + 重启；验证 python 态契约三件套 rc0；revert 后目标集合不再含四个 p10
  `--test`、`crates/motor-controller/src/policy/` 不存在，且 `cargo test -p motor-controller --locked --lib` +
  p8/p9 非 etcd 具名 targets 与 `cargo check --workspace --locked` rc0（每段独立日志）。
- **关键风险**：真故障无法在无 NPU 环境复现；只能验到"证据 → 决策"，执行层靠 fake NodeManager + p21 硬件门。
  `not-proven-p10.json` 是硬产物（只允许真实 NPU/k8s 执行动作）。

### Phase 11: Coordinator 领域层 —— domain/request/workload/agent hint + 下沉 TokenizerManager、精度采样与 unhit_prefill_workload，纯逻辑无 IO
- **目标**：`domain/**`（instance_manager、request_manager、workload_calculator、circuit_breaker、scheduling*、
  agent_hint*、block_offset_translator、cache_declaration、probe、instance_status）+ coordinator models；
  并下沉共享符号：`TokenizerManager` + `adapt_context_budget`、`precision/sample_controller`（纯状态机）、
  `DispatchProfile` 消费侧。纯逻辑、无 IO；`domain/probe.py` 中的 OS 触点（`getppid()`、role SHM 读取）
  以 **trait 端口** 形式声明，实现由 p17 提供（A20）。
- **批结构**：**必选两批**——批 1（domain：instance/status/scheduling/probe 端口）、批 2（request_manager + workload + agent_hint + tokenizer/precision）。
- **预估文件**：约 25 个，约 7k 行（两批各 ≤4k）。
- **Success Criteria**
```bash
cargo test -p motor-coordinator-domain --test domain
cargo test -p motor-coordinator-domain --test request_manager
cargo test -p motor-coordinator-domain --test tokenizer_manager      # special tokens / chat template / 空 prompt / 非 ASCII
cargo test -p motor-coordinator-domain --test precision_sample       # N worker 下 CONFIRM_SAMPLE 唯一赢家（去 p15→p17 倒挂）
cargo test -p motor-conformance --test refresh_validation            # ADD/SET/DEL/PAUSE/RESUME 全分支 ≥60 条（含非法角色、all-or-nothing）
cargo test -p motor-conformance --test workload_calc                 # max(0, isl - matched) 与 P/U 亲和
cargo test -p motor-conformance --test agent_hint_states             # 四态状态机
cargo test -p motor-conformance --test request_id_golden             # 独立注册 int32 ID 命名空间与 CRC32 碰撞边界
python -I scripts/check_pytest_baseline.py --junit out/p11-contract.xml --platform linux --meta out/p11-contract.meta.json --scope tests/contract/
bash workflow/linux-gate.sh --exec scripts/p11_gate.sh               # p11-purity-tree / p11-purity-direct / p11-purity-forbid + closing
bash workflow/linux-gate.sh --exec scripts/p11_gate.sh --selftest    # p11-gate-selftest（含“直接边多一条 → FAIL”反例）
bash workflow/linux-gate.sh --exec scripts/rust_ci.sh                # p11-rust-ci
# p11-rollback：回滚主谓词日志（REVERT_OK/revert_rc 行 + 统一回滚验证谓词）随 gate 记录
```
- **依赖**：p2 p3 p5（本 phase 不新增依赖边；**收口 (c)** `resolution-audit --current-phase p11` 需 p8 交付 `motor-controller`，见 PLAN §Goal「p11 的收口前置」——p8 交付只作解锁前置，`out/not-proven-p11.json` 的 `p11-c1` 记 `close_by_phase=p11`，关闭证据是 p11 自己的 `out/p11-resolution-audit.attempt<N>.log@sha256:<hex>`，`gate: p8` 仅作补充指针）。
- **回滚**：`git revert --no-edit <p11-sha>`；验证按 PLAN「统一回滚验证谓词」：`motor-coordinator-domain` 已从 member 集合与
  `Cargo.lock` 消失、`cargo check --workspace --locked` 退 0，且 `cargo test -p motor-types -p motor-protocol -p motor-log -p motor-config -p mindie-workload-shm -p kv-conductor -p motor-conformance --locked` 退 0；
  回滚日志落 `out/p11-rollback-drill.attempt<N>.log` 并登记为 gate artifact。
- **关键风险**：refresh 的 all-or-nothing 角色校验、SET 的 ID 键 diff、DEL 的端点多重集比对——
  都是"看起来等价、边界差一个"的高发区。`TokenizerManager` 不下沉会让 p14 被 p13 串行化（W5 峰值从 7 条退化为 4 条）。
  `domain` 若直接持有 tokio/reqwest/zmq，A20 的纯度门禁会在本 phase 首日红。

### Phase 12: 调度运行时（ZMQ / SHM 绑定 / session / agent hint / dp_stats / scheduler metrics / client·server） —— 阻塞 ZMQ 独占线程，SHM 走单一 rlib
- **目标**：`zmq_protocol` server/client、connection_manager、workload_shm reader/writer（用 p5 rlib）、
  session_affinity(_shared)、agent_hint_lifecycle/metrics、dp_stats、kv_usage、scheduler_metrics、scheduler_client、scheduler_server；
  `scheduler/runtime/workload_shm/*`（1,136 行 Python 包装）标记为**冻结参考**（CI 禁止新增 offset 常量），
  删除时点在 p22（Python 仍须可回退，见 A9）。
- **批结构**：**必选两批**——批 1（`zmq_protocol`/`bindings`/`connection_manager`/`workload_shm`/`instance_version_seq`）、
  批 2（session/agent_hint/dp_stats/kv_usage/scheduler_metrics/scheduler_client/scheduler_server）。
- **预估文件**：约 26 个，约 8.8k 行（两批计划随 phase 提交；上限见 PLAN A39）。
- **Success Criteria**
```bash
# 批 1
cargo test -p motor-scheduler --features runtime --locked --lib
cargo test -p motor-scheduler --features runtime --locked --test zmq_bindings
cargo test -p motor-scheduler --features runtime --locked --test msgpack_frames    # 每 request_type ≥2 帧，字节断言，不做 round-trip
cargo test -p motor-scheduler --features runtime --locked --test shm_binding       # 读写走同一 rlib，无第二套布局
cargo test -p motor-scheduler --features runtime --locked --test instance_version_seq
# 批 2：默认 feature 编译门 + 边界机检 + 8 个具名 target
cargo test -p motor-scheduler --locked --lib                                       # p12-lib-default（无 dep:zmq）
for t in session_affinity agent_hint_lifecycle agent_hint_metrics dp_stats kv_usage \
         scheduler_metrics; do
  cargo test -p motor-scheduler --locked --test "$t"                                 # 默认 feature integration
done
echo "P12_DEFAULT_TARGETS=ok"
cargo test -p motor-scheduler --locked --test domain_reuse                         # p12-domain-reuse
for t in session_affinity agent_hint_lifecycle agent_hint_metrics dp_stats kv_usage \
         scheduler_metrics scheduler_client scheduler_server; do
  cargo test -p motor-scheduler --features runtime --locked --test "$t" -- --list | tee "out/p12-${t}-list.log"
  grep -Eq '^[^:]+: test$' "out/p12-${t}-list.log"
  cargo test -p motor-scheduler --features runtime --locked --test "$t"
done
# 每个具名 target 必须有 --list 计数 ≥1（A12.11）；P12_LIST 回显
# p12-purity-tree：cargo tree --features runtime 单独落盘并断言 rc0 且无 tokio
# p12-feature-isolation：--no-default-features --edges normal --depth 1 直接边无 zmq + cargo check --no-default-features rc0
# p12-frozen-tracked：git ls-files 冻结清单非空且逐项匹配
# p12-metrics-golden：fixtures/p12/metrics-golden.json 逐字段相等（scripts/gen_p12_metrics_golden.py 生成），
#   同一行覆盖 agent_hint_metrics/dp_stats/kv_usage/scheduler_metrics 四个 target 并回显 golden sha256
echo "P12_BASELINE=${P12_BASELINE:-d32f2583}"
git merge-base --is-ancestor "${P12_BASELINE:-d32f2583}" HEAD
# 首记：--at d32f2583 --path fixtures/manifests/p12.json（字面基线）；重记：--phase p12
python -I scripts/check_manifest_append_only.py --at "${P12_BASELINE:-d32f2583}" --path fixtures/manifests/p12.json
bash scripts/zmq_interop.sh --direction both --require-bytes --out out/zmq_interop.json
python -I -c 'import json;d=json.load(open("out/zmq_interop.json"));assert d["py_to_rs"]["ok"] is True and d["rs_to_py"]["ok"] is True and int(d["per_request_type_min_frames"])>=2'
bash scripts/check_frozen_refs.sh --path motor/coordinator/scheduler/runtime/workload_shm --expect fixtures/frozen-files.sha256
# 两段式：首记 grep '[NOT-RUN] feature gate motor-scheduler/runtime: owner p12 is not done yet'
#         重记 grep '[OK] feature gate motor-scheduler/runtime'
bash scripts/check_feature_gating.sh | tee out/p12-feature-gating.attempt<N>.log
bash scripts/check_deps_dag.sh --stage features --current-phase p12
# 回滚主谓词：scripts/p12_rollback.sh --segment 1 / --segment 2 / --main → P12_ROLLBACK_MAIN=0
bash workflow/linux-gate.sh --exec scripts/p12_gate.sh
bash workflow/linux-gate.sh --exec scripts/p12_gate.sh --selftest
```
p12 在该门禁启用前交付冻结清单（`fixtures/frozen-files.sha256`）；命令使用字面清单路径（PLAN §p12 细节），
清单语义为「p12 交付清单」。gate 的 closing (a)/(c) 与 `p12-rust-ci`/`p12-gate-selftest` 均为 linux-gate
`artifact:`（closing 日志头带身份行）。批 2 指标 golden（`fixtures/p12/metrics-golden.json`）由
`scripts/gen_p12_metrics_golden.py` 从冻结参考生成并纯追加登记。
- **依赖**：p4 p5 p11。
- **回滚**：按批逆序 `git revert --no-edit <各 sha>`；验证按 PLAN「统一回滚验证谓词」：`motor-scheduler` 已从 member 集合与
  `Cargo.lock` 消失、`cargo check --workspace --locked` 退 0，且 `cargo test -p motor-rt -p motor-sys -p motor-api-client -p motor-coordinator-domain -p mindie-workload-shm -p kv-conductor -p motor-conformance --locked` 退 0（不删 Python SHM 包装）；
  两批各自落 `out/p12-rollback-seg{1,2}.attempt<N>.log` 并登记为 gate artifact；
  回滚主谓词由 `scripts/p12_rollback.sh --segment {1,2}` / `--main` 产出，`--main` 在 (a)(b)(c) 全部成立后打印 `P12_ROLLBACK_MAIN=0`。
- **关键风险**：`zmq` crate 是阻塞 API，必须独占 OS 线程 + channel 交接（禁止进 reactor）；
  `instance_version` 递增序列与心跳恢复错误会表现为"负载不均"。
  **自欺门禁**："ZMQ 通了"不算完成，必须**双向**（Python↔Rust）+ **字节**断言。
  **回滚陷阱**：不得在本 phase 删除 Python SHM 包装（Python Coordinator 仍是默认运行时直到 p18）。

### Phase 13: 调度策略与仲裁 —— 4 策略 + factory + scoring + 两路径仲裁（unhit_prefill_workload 只调用 domain 实现）
- **目标**：`policy/{round_robin,load_balance,dynamic_bucket,kv_cache_affinity}` + factory + scoring、
  `allocate_arbitration`（unified / load_gated 两路径）。
- **批结构**：单批（若 `kv_cache_affinity` 实测 >6k 再拆 scoring 与 policy）。
- **预估文件**：约 15 个，约 5k 行。
- **Success Criteria**
```bash
cargo test -p motor-scheduler --test policy_replay        # ≥1000 条录制决策，(instance_id, endpoint_id) 逐条一致
cargo test -p motor-scheduler --test arbitration_replay   # CAS CHANGED 后重选
cargo test -p motor-scheduler --test affinity_scoring     # 严格大于 + 相等回落 + hit_rate_threshold=1 永远拒绝
cargo test -p motor-scheduler --test dynamic_bucket       # long_median > border 校验与三次失败 30s 进程级熔断
cargo test -p motor-scheduler --test tokenizer_equivalence # special tokens/chat template/非 ASCII；不支持的 trust_remote_code 以文档化错误拒绝
bash scripts/p13_gate.sh --selftest
bash scripts/p13_gate.sh -- --list                         # 5 个具名 target（P13_LIST）
bash scripts/p13_gate.sh                                   # p13-target-lists / fixtures-manifest / rust-ci / rollback
python -I scripts/check_manifest_append_only.py --at "$(git rev-parse da202f74)" --path fixtures/manifests/p13.json
```
- **门禁记录**：`p13-gate-selftest`（`P13_SELFTEST_RC=0`）、`p13-rust-ci`（`AUDIT_SUMMARY phases=6`）、
  `p13-rollback`（单段 `P13_REVERT_COMMITS`）、`p13-target-lists`（5 target 精确集合）与
  `p13-fixtures-manifest`（纯追加）由 `scripts/p13_gate.sh` 产出；`closing` 两项为 linux-gate `artifact:`。
- **依赖**：p4 p11 p12。
- **回滚**：`git revert --no-edit <p13-sha>`；验证 `cargo test --workspace --locked` 退 0。
- **关键风险**：`scheduled.score` 快路径语义（候选校验分 ≠ unified 分）。
  **门禁**：必须比对到 `(instance_id, endpoint_id)`，不接受"策略选对了但选错实例"。
  `transformers.AutoTokenizer(trust_remote_code=True)` 无 Rust 等价物：默认用 `tokenizers` crate，不支持项 fail-closed 并记 not-proven。

### Phase 14: 路由协议层（adapters / stream / upstream_error / render） —— 逐帧 SSE、按分支错误体、render/derender
- **目标**：`adapters/{pd_protocol,stream,completion_to_chat}`、`stream_response`、`token_only`、`upstream_error`、
  `render/*`（tokenization、vllm render client、streaming derender、response 归一化）；`RenderPort` trait 在本 phase 定义。
- **批结构**：两批——批 1（`adapters/pd_protocol` / `adapters/stream` / `adapters/completion_to_chat` /
  `stream_response` / `upstream_error` / `obfuscation` / `json`）、批 2（`render/*` 与真正的 `token_only` 编排、
  `RenderPort` trait）。
- **预估文件**：约 20 个，约 5.5k 行。
- **Success Criteria**（批 1 与批 2 各自独立；`P14_LIST` 恰好 8 个正向 target，负控单独计）
```bash
# 批 1
cargo test -p motor-router --test prefill_body_golden     # max_output_tokens=1/min_tokens=1/stream=false/background=false
cargo test -p motor-router --test stream_transcript       # SSE 逐帧字节 + [DONE] + finish_reason + usage
cargo test -p motor-router --test error_mapping           # 按分支：{"detail":…} 与 {"error":{message,type,code}}，400/422/501/502/504 全表
cargo test -p motor-router --features obfuscation-reject --test obfuscation_fail_closed   # rc=86 + 冻结文案 + P14_NEG_LIST=1
# 批 2（render_tokenization/render_client/derender_stream/render_normalization/token_only，每个 -- --list ≥1）
cargo test -p motor-router --test render_tokenization
cargo test -p motor-router --test render_client           # 端口替身 + “无直接 HTTP 客户端”负枚举
cargo test -p motor-router --test derender_stream
cargo test -p motor-router --test render_normalization
cargo test -p motor-router --test token_only
python -I scripts/check_manifest_append_only.py --at "$(git rev-parse f9d0e68a^)" --path fixtures/manifests/p14.json
bash scripts/p14_gate.sh --selftest
bash scripts/p14_gate.sh -- --list                         # 8 个正向 target（P14_LIST）
bash scripts/p14_gate.sh                                   # p14-target-lists / fixtures-manifest / rust-ci / rollback
```
- **门禁记录**：`p14-target-lists`（8 个 `P14_LIST` + `P14_GOLDEN` 精确覆盖）、`p14-fixtures-manifest`
  （纯追加）、`p14-obfuscation-negative`（`P14_NEG_RC=86`/文案）、`p14-a3-error-body-reuse`、
  `p14-rust-ci`（行首 `AUDIT_SUMMARY phases=6`）与 `p14-gate-selftest`/`p14-rollback` 均由
  `scripts/p14_gate.sh` 产出；`closing` 两项为 linux-gate `artifact:`。
- **夹具**：`fixtures/p14/{render_tokenization,render_normalization,derender_stream,token_only}.json`
  由 `scripts/gen_p14_fixtures.py` 从冻结参考生成并登记在 `fixtures/manifests/p14.json`（语料下限等于分片条目总数）。
- **A3**：错误体只经 `motor_protocol::http_error`（`detail_body`/`error_body`，结构化 detail 用加性
  `detail_body_value`）；`p14-a3-error-body-reuse` 负枚举 `crates/motor-router/src/**` 的第二份构造。
- **依赖**：p4 p11。
- **回滚**：单一入口 `scripts/p14_rollback.sh --segment {1,2}` / `--main`；验证按 PLAN「统一回滚验证谓词」：
  `motor-router` 已从 member 集合与 `Cargo.lock` 消失、`cargo check --workspace --locked` 退 0，且
  `cargo test -p motor-rt -p motor-sys -p motor-api-client -p motor-coordinator-domain --locked` 退 0；
  两段各落 `out/p14-rollback-seg{1,2}.attempt<N>.log`，主谓词日志打印 `P14_ROLLBACK_MAIN=0` 并登记为 gate artifact。
- **关键风险**：SSE 分帧与 `infer_timeout`/`decode_first_token_timeout` 时序；错误体**按分支不同**
  （`HTTPException` → `{"detail":…}`；超时/上游 → `{"error":{…}}`），统一成一种形状会误判合法实现为分歧。
  `ai_asset_obfuscate` 是含 `.so` 的原生 SDK，**不是进程**，不能走 argv 豁免：默认 fail-closed + capability-matrix 条目，
  FFI 方案另立 spike，不阻塞 cutover。

### Phase 15: 路由派发层 —— 选类/503/metaserver 回调/rescheduler，补齐 replay 差分门
- **目标**：`dispatch.select_router_class`、`strategies/{base,pd_hybrid,unified_pd}`、`dispatch_session`、
  `rescheduler`、metaserver 回调。`precision_sample` 已下沉 p11，本 phase 只调用（消除 p15 → p17 倒挂）。
- **批结构**：**必选两批**——批 1（dispatch + strategies，纯函数）、批 2（dispatch_session + rescheduler + metaserver 回调，有状态）。
- **预估文件**：约 18 个，约 6.5k 行（贴软上限，两批各 ≤4k）。
- **Success Criteria**
```bash
cargo test -p motor-router --test router_selection        # 拓扑 × 熔断 × decode_colocation → 类 / 503
cargo test -p motor-router --test coordination_mode       # HANDOFF/TRIGGER/BOOTSTRAP/混合 → 503
cargo test -p motor-router --test metaserver_callbacks    # 404 未知 / 409 陈旧 attempt / 幂等重试成功
cargo test -p motor-router --test rescheduler_plans
# 每个具名 target 另跑 `-- --list` 并断言计数 ≥1（PLAN §p15 细节 的 5 项固定集合）
cargo test -p motor-conformance --test dispatch_replay    # ≥N 条外置回放语料 fixtures/p15/dispatch_replay.json（由 fixtures/manifests/p15.json 登记并 append-only）：拓扑×熔断×decode_colocation；TRIGGER 无 Decode → 503（body 与 p14 错误矩阵字节一致）
MOTOR_RUNTIME_COORDINATOR=python bash tests/run_tests.sh tests/config tests/common tests/contract/coordinator/router/ --junitxml out/p15-contract-python.xml --meta out/p15-contract-python.meta.json
python -I scripts/check_pytest_baseline.py --junit out/p15-contract-python.xml --platform linux --meta out/p15-contract-python.meta.json --scope tests/contract/coordinator/router/
python -I tools/parity/check_skips.py --junit out/p15-contract-python.xml --platform linux
bash scripts/p15_gate.sh --selftest
```
- **门禁记录**：`scripts/p15_gate.sh` 产出 `p15-target-lists`（5 个 `P15_LIST` 精确集合）、
  `p15-dispatch-replay`（含 `fixtures/manifests/p15.json` 的 append-only 断言）、`p15-features`、
  `p15-contract-python`、`p15-gate-selftest`/`p15-rollback`（`P15_ROLLBACK_MAIN=0`）；
  `p15-rust-ci` 走 `AUDIT_SUMMARY phases=12`（PLAN §Acceptance·质量门 第 1–3 条）。
- **依赖**：p13 p14。
- **回滚**：`bash scripts/p15_rollback.sh --segment {1,2}` 按批逆序产出
  `out/p15-rollback-seg{1,2}.attempt<N>.log`（各含 `revert_rc=0`），gate 记 `rollback_segments[]` 每段绑自己的 artifact；
  `bash scripts/p15_rollback.sh --main` 在回滚树断言 p15 面已消失（5 个具名 target 不在 `cargo metadata`、
  `lib.rs` 无 `pub mod dispatch`/`pub mod strategies`、p15 源文件与 `src/strategies/` 不存在）、
  `cargo check --workspace --locked` rc0、`cargo test -p motor-router --locked` 跑 p14 既有 target rc0 后打印 `P15_ROLLBACK_MAIN=0`
  （p15 不新增 crate，统一谓词 (b) 不适用）
  （`rollback_verified=true` 绑该主谓词日志）。
- **关键风险**：TRIGGER 选到但无 Decode 资源必须 503（不能放行后 RuntimeError→500）；
  CAS 成功但本地 attempt 登记失败必须回滚 `cas_sub_floor0`；teardown 的残留 workload 回收权属。
  **本 phase 此前是 p11–p18 中唯一没有 C 类差分门的 Coordinator phase**，`dispatch_replay` 是必补项。

### Phase 16: 指标层（motor-metrics） —— /metrics 五视图、聚合、派生指标、桶边界
- **目标**：`/metrics` 五视图（full/instance/role/dp/node）、聚合引擎、派生指标（`motor:*`）、capacity planner、`kv_store_*` 合成。
- **批结构**：单批。
- **预估文件**：约 12 个，约 4.2k 行。
- **Success Criteria**
```bash
cargo test -p motor-metrics
cargo test -p motor-metrics --test prometheus_text        # ≥5 组事件脚本 → 归一化定序后文本逐字节
cargo test -p motor-metrics --test labels                 # metric family / label 集合 / 桶边界与 Python 全等
```
- **依赖**：p4 p11（**p11 仅为契约/数据依赖**：`MetricType` 来自 p2，p11 提供调用侧契约；不新增 crate 依赖边）。
- **回滚**：`git revert --no-edit <p16-sha>`；验证按 PLAN「统一回滚验证谓词」：`motor-metrics` 已从 member 集合与
  `Cargo.lock` 消失、`cargo check --workspace --locked` 退 0，且 `cargo test -p motor-rt -p motor-sys -p motor-api-client -p motor-coordinator-domain --locked` 退 0；
  回滚日志落 `out/p16-rollback-drill.attempt<N>.log` 并登记为 gate artifact。
- **关键风险**：`/metrics` 被 HPA 与客户工具消费，label 顺序或桶边界差异即行为差异。
  门禁：先做多维度归一化（固定定序规则）再比，不允许"顺序不同所以跳过"。

### Phase 17: 服务面（mgmt / obs 角色 + inference 路由表（api_surface）+ api clients + coordinator FT + motor-register） —— 逐批翻转 obs→mgmt，交付 user CLI
- **契约**：见 `PLAN.md` §p17 细节（23 项基础集合、逐 id marker、两批 evidence、四条契约腿、fixtures 期望源、回滚）
  与 A8.4；本文件只保留 phase 级命令，不复述规范。
- **Success Criteria**
```bash
bash workflow/linux-gate.sh --exec scripts/p17_gate.sh --batch a
bash workflow/linux-gate.sh --exec scripts/p17_gate.sh --batch b
bash workflow/linux-gate.sh --exec scripts/p17_gate.sh --final
bash scripts/p17_gate.sh --selftest
bash scripts/p17_rollback.sh --segment 1
bash scripts/p17_rollback.sh --segment 2
bash scripts/p17_rollback.sh --main
bash scripts/role_supervision_drill.sh
```
- **依赖**：p4 p12 p13 p15 p16。
- **回滚**：按 §p17 细节执行 `scripts/p17_rollback.sh --segment {1,2}`（按批逆序真实 revert）与 `--main`
  （完全回滚树上的既有面主谓词）；角色翻转回退用 `MOTOR_RUNTIME_COORDINATOR_ROLE=python`
  （先 mgmt 后 obs），不得整体切回 Python。
- **关键风险**：见 §p17 细节与 A8.4（角色适配器的停止/重启语义；两次翻转的 PROGRESS 每个开关一行）。


### Phase 18: 进程模型与二进制组装 —— 多进程拓扑、逐 worker REUSEPORT、role SHM writer、三阶段终止、infer 翻转 + daemon 接管
- **目标**：daemon + `--role {mgmt,obs,infer}` re-exec、Mgmt 建 SHM（名含 Mgmt PID）、逐 worker SO_REUSEPORT 独立 bind（socket2）、
  role SHM **writer/接管**（固定名、size 9、`FileExistsError` 接管、尺寸不足 unlink 重建、退出 unlink、SIGKILL 残留语义）、
  `ppid` 孤儿判定、启动 Mgmt→Obs→Infer / 停止逆序、三阶段终止（TERM→join 10s→KILL）、退出码语义、5 次/分钟重启限流。
  **本 phase 完成 infer 角色翻转，并由 Rust daemon 接管全 Coordinator（`MOTOR_RUNTIME_COORDINATOR=rust`）。**
- **批结构**：两批——**批 A** = 角色进程拓扑 + REUSEPORT + role SHM writer + 三阶段终止 + 重启限流 + `--role infer` 服务与 infer ingress 接线（已交付提交 `cda213cc`/`4ba0ff49` 归批 A）；**批 B** = daemon 接管 + 四角色 provenance + standalone smoke + closing。逐 id marker、进入条件与记录时点以 `PLAN.md` 的 `§p18 细节` 为准（单一契约源）。
- **预估文件**：约 10 个，约 2.7k 行。
- **Success Criteria**
```bash
scripts/p18_gate.sh --check-batch-order out/p18-batch-a-run.json
scripts/p18_gate.sh --batch a
scripts/p18_gate.sh --batch b
scripts/p18_gate.sh --selftest
```
  入口见 `§p18 细节`；具名 target 为 `process_topology`/`reuseport`/`role_shm`/`shutdown_order`/`restart_rate_limit`
  （各 `-- --list` 计数与 `P18_LIST`），`orphan_ppid` 只作 crate 级 `P18_ORPHAN_LIST>=1`，infer ingress 由整 crate 测试覆盖。
  冒烟 env 从 `fixtures/p18/fake_endpoints.json`（p18 交付）派生，不得写占位符。
- **依赖**：p17。
- **回滚**：启动级两段（s2）。批 A、批 B 各落 `out/p18-rollback-seg{1,2}.attempt<N>.log`（段内逐 sha `revert_rc=0`），
  主谓词日志 `out/p18-rollback-main.attempt<N>.log` 打印 `P18_ROLLBACK_MAIN=0`；谓词要求
  `MOTOR_RUNTIME_COORDINATOR=python` 且 `MOTOR_RUNTIME_COORDINATOR_ROLE=python`，重启 daemon 后断言
  `out/runtime_provenance.json` 的 daemon/obs/mgmt/infer 四行 `actual=="python"`。
- **关键风险**：进程模型是"保持多进程"裁决的唯一落地点；`ppid` 判活、SHM 名派生、metaserver `base+i` 归属
  任何一项错都会表现为"负载不均"或"偶发 404/409"。
  冒烟测试若仍固定 `sys.executable -m motor.coordinator.main`，则"Rust daemon 接管"没有任何证据。
  冒烟端点与 model 名必须读 `fixtures/p18/fake_endpoints.json`，否则 p22 的 cutover smoke 会 flaky。

### Phase 19: Deployer 主链与清单生成 —— deploy/docker/slurm、端口冲突、9 模板 YAML 逐字节、config_tool；接收 render.sh/instance_config 类资产
- **目标**：deploy/docker_deploy/slurm_deploy、端口分配与冲突检测、YAML generator（**9 个模板** / 11 个 generator 模块）、
  config_tool（`vllm_to_motor.py`）、`deployer/lib/*` docker 工具族；交付 `bin/motor-deploy` 并进 wheel。
- **批结构**：两批——批 1（manifest generator + 端口/冲突 + config_tool + wheel 接线 +
  `motor/_runtime_switch.py` 的 deployer component 扩展（仅 provenance，**不**进 `capabilities/runtime-dispatch.json`）+
  `scripts/p19_gate.sh` + `scripts/p19_rollback.sh` + `tests/contract/deployer/`）、
  批 2（docker/slurm deploy + lib 工具族；批 2 只留 docker/slurm/lib）。
- **预估文件**：约 30 个，约 10k 行（机械类；上限见 PLAN A39）。
- **Success Criteria**（命令契约源：PLAN §p19 细节；本段只列入口，不另立第二契约源）
```bash
# 夹具：fixtures/deploy/*.json（逐模板 golden 语料，由 fixtures/manifests/p19.json 登记）
# 固定具名 target（5 个）：--list 与执行各一次
cargo test -p motor-deployer --no-default-features --locked --test manifest_golden -- --list
cargo test -p motor-deployer --no-default-features --locked --test port_conflict -- --list
cargo test -p motor-deployer --no-default-features --locked --test config_tool_golden -- --list
cargo test -p motor-deployer --no-default-features --locked --test engine_golden -- --list
cargo test -p motor-deployer --no-default-features --locked --test nodeport_allocator -- --list
cargo build -p motor-deployer --bin motor-deploy --locked && bash build.sh
cargo test -p motor-deployer --no-default-features --locked
# 契约腿三件套（tests/contract/deployer/；rust 与 python 回滚态各一套）
MOTOR_RUNTIME_DEPLOYER=rust MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 bash tests/run_tests.sh tests/config tests/common tests/contract/deployer/ --junitxml out/p19-contract-rust.xml --meta out/p19-contract-rust.meta.json
python -I scripts/check_pytest_baseline.py --junit out/p19-contract-rust.xml --platform linux --meta out/p19-contract-rust.meta.json --scope tests/contract/deployer/
python -I tools/parity/check_skips.py --junit out/p19-contract-rust.xml --platform linux
# wheel 精确成员（build.sh/setup.py/capabilities/wheel-expect.json 同一提交）
bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
python -I -c 'import json,sys;sys.exit(0 if "motor/deployer/bin/motor-deploy" in json.load(open("capabilities/wheel-expect.json"))["required_members"] else 1)'
bash scripts/check_deps_dag.sh --stage features --current-phase p19
bash scripts/p19_gate.sh --selftest
! grep -rqE 'python[0-9.]*[[:space:]]+(-m[[:space:]]+)?motor\.' examples/deployer/yaml_template
```
- **依赖**：p3 p4。
- **回滚**：`MOTOR_RUNTIME_DEPLOYER=python`；按 PLAN §p19 细节 跑 python 参考态契约三件套并断言 provenance `components["deployer"].actual=="python"`；`bash scripts/p19_rollback.sh --drill` 打印 `P19_ROLLBACK_MAIN=0`（日志 `out/p19-rollback-drill.attempt<N>.log`；`--main` 只作附加 evidence）。
- **关键风险**：YAML 顺序/缩进/引号必须逐字节稳定（客户用 `git diff` 审 manifest）；`patch` 类模板后处理最易漂移；
  slurm 分支无 CI 环境，只能 dry-run（记 not-proven）。**禁止**生成任何 `python -m motor.*` 启动命令。  语料口径：`examples/**/user_config.json` 只有 1 份，必须用 `model_configs/**` 的 25 份才形成真实覆盖。

### Phase 20: Deployer 工具与 Pod 钩子 —— probe/prestop 退出码矩阵、startup/boot、roles 脚本切换、长尾工具
- **目标**：probe（`bin/motor-probe`）、prestop（`bin/motor-prestop`）、startup/boot 环境注入、
  roles 脚本与 YAML 命令切换、log_collect、patch、config_tool 剩余、`lib/tui`（交互细节允许演进）；
  **可选子项**：`ccae_reporter` Rust 化（`kafka` feature 默认关闭，不得默认引入 librdkafka）。
- **批结构**：批 A（**启动路径，必须**）= probe / prestop / startup env 注入 / boot.sh / roles 脚本与 YAML 命令切换，
  并交付**启动路径资产清单**（probe.sh / prestop.sh / common.sh 的 python 调用点 / instance_config.py / hccl_tools.py /
  mooncake_config.py / memcache_meta_service.py / render.sh，逐项给出 Rust bin | A17 豁免 | p22 删除 与 owner）；
  批 B（长尾）= log_collect / patch / config_tool 余项 / `lib/tui` / ccae_reporter（可选）。
- **预估文件**：约 24 个，约 8.5k 行（两批各 ≈4k/4.5k；上限见 PLAN A39）。
- **Success Criteria**
```bash
# 批 A
cargo test -p motor-deployer --features tools
bin/motor-probe --check-exit-matrix "$PROBE_EXIT_FIXTURE"              # 退出码矩阵逐行全等
bin/motor-prestop --check-exit-matrix "$PRESTOP_EXIT_FIXTURE"
cargo test -p motor-deployer --test pod_hooks                           # k8s exec/lifecycle 钩子 argv 与退出码
bash build.sh && bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
# wheel 精确成员（与 build.sh/setup.py/wheel-expect.json 同一提交）：motor/deployer/bin/{motor-probe,motor-prestop,motor-tools}
! grep -rqE 'python[0-9.]*[[:space:]]+(-m[[:space:]]+)?(motor\.|probe\.py|prestop\.py)' examples/deployer/startup examples/deployer/yaml_template
! grep -rq 'ccae_reporter' examples/deployer/startup/roles/             # 或已改为条件守卫（守卫需有单测）
bash scripts/p20_gate.sh --selftest
# 批 B（分支由 capability-matrix.md 运行时决定，当前取值不登记在本文件）
cargo test -p motor-deployer --features tools --test log_collect --test patch_apply     # ccae_reporter 为 scope-residual 时
# 否则：cargo test -p motor-deployer --features tools,kafka --test ccae_reporter
bash scripts/check_deps_dag.sh --stage features --current-phase p20
```
p20 批 A 交付退出码矩阵夹具（`fixtures/probe/exit_codes.json`、`fixtures/prestop/exit_codes.json`），
命令以变量注入以免 p0 阶段引用未交付文件。逐 id marker 以 `PLAN.md §p20 细节` 为准：
`P20_STARTUP_ASSETS_ROWS`（gate 独立重算 A17 表行数）、`P20_A17_EXEMPT_VALID`、`P20_WHEEL_MEMBER`×3、
`P20_SEGMENT_COVERAGE`、`P20_NOT_PROVEN_FIELDS`、`P20_CCA_EXEMPT`；回滚段唯一来源
`decisions/p20-rollback-segments.md`（`P20_SEG*_COMMITS` 环境变量只允许 selftest）。
- **依赖**：p3 p4 p19（第 21 轮：`motor-deployer` 由 p19 交付；同 W5，不改 Wave）。
- **回滚**：`MOTOR_RUNTIME_DEPLOYER=python`（probe/prestop 走 Python 实现）；验证
  `python3 -I examples/deployer/probe/probe.py --role coordinator --type readiness; echo $?` 与夹具矩阵一致。
- **关键风险**：probe 的退出码就是 k8s 判定；prestop 的等待窗口若缩短会导致 KV 未落盘即退出。
  门禁：退出码矩阵全覆盖，不接受"能跑"。`roles/*.sh` 目前无条件 `python3 -m ccae_reporter.run &`，
  不加条件守卫则 p22 的 grep 门不可能 0 命中。
  **批 B 未完成不得声称"整体迁移完成"**（p19/p20 是 p21 的依赖），但 ccae 子项可以豁免并登记。

### Phase 21: 全链路双栈对拍 + 性能门 + 硬件门 —— 唯一授权门；provenance/对拍/性能/硬件门（deferred 感知）/not-proven/汇总
- **目标**：交付并逐字节对拍 p18 遗留的 7 条路由（`P21_ROUTE_COMMITMENTS=closed/7`），再把双栈拉到同一环境对拍
  + 性能门 + 硬件 smoke，并产出机读证据。路由交付提交与该批属同一批 `commits[]`。
  这是 p22 的**唯一授权门**；未通过则 p22 不得启动，本 phase 以 `BLOCKED` 单次收尾（不重试、不轮询、无时间豁免）。
- **批结构**：单批（路由实现 + 脚本与报告）。
- **预估文件**：脚本、报告与 7 条路由实现（`crates/motor-coordinator-api/src/infer/**` 等），约 1.5k。
- **Success Criteria**（唯一门禁脚本；0=PASS / 1=FAIL|INVALID / 3=BLOCKED）
```bash
MOTOR_RUNTIME=rust MOTOR_RUNTIME_STRICT=1 bash tests/run_tests.sh
bash scripts/assert_runtime_matrix.sh --expect all-rust --out out/runtime_provenance.json
python -I -c 'import json;d=json.load(open("out/conformance.json"));assert d["divergences_required"]==0 and not d["unmapped_required"] and d["fixtures_drift"]==0 and d["fixtures_missing"]==0 and d["min_corpus_ok"] is True'
# P21_VENV_BINS=ok：被测 venv 内 motor-*（含 motor-kv-conductor）存在且 --version rc0；
# /usr/local/bin 安装态属 p22，按 A34.3f 记 deferred，不得作为 p21 成功判据。
bash tools/deploy/p21_gate.sh --out out/p21-result.json   # 0=PASS, 1=FAIL|INVALID, 3=BLOCKED
```
`out/gate-p21.json` 只由 `record_phase_gate.sh --phase p21` 写出（固定 schema）；`p21_gate.sh` 只写
`out/p21-result.json`（含 `hardware_overall` / `deferred_cases`），并打印 `P21_AGGREGATE_COVERAGE=22/22`。
`p21_gate.sh` 内部顺序与逐条断言见 `PLAN.md §p21 细节`（provenance 全 rust → conformance 四零 + 干净检出 →
`scripts/verify_no_python_process.sh --require-motor-binary` → `tools/bench/summarize.sh` 双阈值 →
硬件六状态（A33） → `scripts/write_not_proven.sh --from-smoke out/smoke.json` + `--aggregate` → `write_gate_summary.sh`）。
- **依赖**：**p7 p10 p18 p19 p20**（p7 W6、p10 W7 < W10，无环；这是消除"Controller 策略层 / NodeManager 辅助面未完成也可 cutover"的结构性修法）。
- **回滚**：按 `commits[]` 逆序 revert 产品提交（保留 `out/*.json` 作为证据，不删）；
  回滚后 `cargo check --workspace --locked` rc0 且路由探针回到 pre-p21（501）。默认运行时仍为 python 即等价回滚。
- **关键风险**：`MOTOR_RUNTIME_STRICT` 只控制"缺二进制是否硬失败"，不选择 runtime；缺 `MOTOR_RUNTIME=rust`
  时本轮可能全程跑 Python 却判绿。硬件门的 waiver/deferred 边界见 PLAN A33 与 A34.3f；
  非 PASS 结论必须落 `out/not-proven.json`，不得折算为通过。
  `pgrep` 类断言必须同时要求"进程数 >0"（0 进程也能通过是典型假绿）。

### Phase 22: Cutover：移除 Python 运行时 —— 删 Motor Python 与启动路径 .py（减 A17 显式豁免集），wheel 布局换代、Dockerfile 去源码化、产物与镜像收口
- **目标**：删除 `motor/**/*.py`（302 文件）、`examples/deployer/**/*.py`（50 个，运行时/启动路径已由 p19/p20 接管）；
  两者由 tag `python-reference` 保存；`tests/**`（工作树）属 repository hygiene（不属于 Goal/DONE），不作为 p22 成功判据；
  `setup.py` 退化为纯数据包（格式在 p0 已定死，本 phase 不再二选一）；`build.sh` 去 Python 依赖；
  Dockerfile 更新（基础镜像可保留 python3 给引擎/第三方载荷；删除 `ccae_reporter` wheel 安装）；
  `examples/` 与 `docs/` 启动方式更新；pre-commit 移除 Python-only 钩子；`ccae_reporter` 改为可选安装；
  删除 `tools/parity/record.py`（tag 内保留）；`examples/features/**` **不删除**，以 `scope-residual` 登记。
- **批结构**：单批（单一 squash commit：只含"删 Python + 打包/镜像/文档"）。
- **预估文件**：删除 + 打包/镜像/文档改造，无新增业务逻辑。
- **Success Criteria**（退出判据，全部满足才算完成）
```bash
# 正控制先行：工具/解释器缺失即 FAIL，禁止“失败即通过”
command -v python3 readelf ldd pip
python3 -c 'import sys' && readelf -h "$(command -v python3)" >/dev/null
bash scripts/rust_ci.sh
cargo test --workspace --locked
cargo run --release --locked -p motor-conformance -- --fixtures fixtures --manifest fixtures/MANIFEST.json --component all --strict-required --report out/conformance.json
python -I -c 'import json;d=json.load(open("out/conformance.json"));assert d["divergences_required"]==0 and not d["unmapped_required"] and d["fixtures_drift"]==0 and d["fixtures_missing"]==0 and d["min_corpus_ok"] is True'
bash scripts/wheel_gate.sh --expect capabilities/wheel-expect-p22.json --wheel-dir dist   # forbidden_suffixes:[".py"]
# 单一入口（108th plan-audit AM-15）：本地断言、smoke、进程采样、etcd 反读均由门禁机内
# `cutover_gate.sh --local-only` 承担（内部调 verify_no_python_process.sh --strict --require-motor-binary，
# 不嵌套 workflow/linux-gate.sh；venv/bin 的 motor-* 基名集合必须逐字含 motor-kv-conductor 与 motor-kv-shim）。
bash workflow/linux-gate.sh --exec tools/deploy/cutover_gate.sh --local-only --out out/cutover.json
# image 组：docker/IMG/IMG_PY 不可得时由 cutover_gate.sh 记 deferred（见 PLAN A34.3f），不阻塞本 phase
if command -v docker >/dev/null 2>&1 && [ -n "${IMG:-}" ] && [ -n "${IMG_PY:-}" ]; then
  bash tools/deploy/cutover_gate.sh --image "$IMG" --python-image "$IMG_PY" --out out/cutover.json
  bash tools/deploy/cutover_smoke.sh --image "$IMG"
  bash tools/deploy/rollback_drill.sh --namespace "$NS" --from-image "$IMG" --to-image "$IMG_PY" \
    --budget-seconds 120 --assert readiness,chat,etcd_reverse_read,no_stale_shm,no_stale_port --out out/rollback.json
  python -I -c 'import json;d=json.load(open("out/rollback.json"));assert d["rto_seconds"]<=120 and all(d["checks"])'
else
  echo 'IMAGE_CHECKS=deferred'
fi
git cat-file -e python-reference:tests/ && git cat-file -e python-reference:tools/parity/record.py
test "$(git ls-tree -r --name-only python-reference -- tests/ | wc -l)" -eq "$(python -I -c 'import json;print(json.load(open("fixtures/MANIFEST.json"))["tests_files"])')"
! grep -rnE 'python[0-9.]*[[:space:]]+(-m[[:space:]]+)?(motor\.|probe\.py|prestop\.py)' docker scripts examples/cloud_native_deploy examples/deployer docs
test -z "$(git ls-files 'motor/**/*.py')"
# 删除集合 = examples/deployer Python − A17 豁免集（豁免表三列，比较前切列）
test -z "$(comm -23 <(git ls-files 'examples/deployer/**/*.py' | sort) <(cut -d'|' -f1 fixtures/a17-exempt-path-set.txt | sort -u))"
```
- **依赖**：p21。
- **回滚**：镜像 tag 回退 + 按 `commits[]` 逆序 `git revert --no-edit <每个 p22 提交>`（含删除提交）；
  `bash tools/deploy/cutover_gate.sh --rollback-local --from-sha <每个 p22 提交> --out out/p22-rollback-local.attempt<N>.log`
  逐 sha `REVERT_OK <sha> revert_rc=0` 并含 `P22_ROLLBACK_MAIN=0`；本地验证回退后 `bash build.sh` 通过、
  旧镜像 `/readiness` 200 + 一次 chat completion、`python3 -P -c "import motor"` 成功、`bash tests/run_tests.sh tests/contract/` 退 0。
- **关键风险**：单向下行。必须**单个 squash commit 且只含"删 Python + 打包/镜像/文档"**，可 `git revert` 整体恢复；
  禁止混入功能修复；`motor/` 变成命名空间包会让 `import motor` **假成功**，是最坏的一类验收缺陷
  （`setup.py:34-51` 的 `motor/**/lib`、`motor/**/bin` 数据布局正是该风险的来源，数据必须迁到 `/opt/motor`）。
  次要风险：匹配计数在 0 命中时会退 1，本 phase 所有"应为 0"的断言统一用 `awk` / `! grep -q`。

---

## 跨 phase 架构约束

> **权威源（A40）**：`PLAN.md` 是唯一契约源。本节只登记 **机检命令 + 回滚动作**，不复述契约
> （"必须/禁止/默认值/字段名/退出码"一律以 `PLAN.md ## Constraints` 为准）。两者冲突时 PLAN 优先，
> 冲突的 roadmap 命令判无效，`bash scripts/check_plan_roadmap_sync.sh` 必须变红。

| 锚点 | 机检命令 / 回滚动作 |
|---|---|
| **A1** | `cargo metadata --format-version 1 --no-deps` 的 member 集合与 `capabilities/deps-allowlist.toml` 双向相等；`scripts/motor-run` 是启动分派器，不入 crate 集合。 |
| **A2** | `bash scripts/check_deps_dag.sh --stage structure`、`--stage python-imports`（p0 快照不变量，不带 `--current-phase`）、`--stage resolution-audit --current-phase pN`（到期时目标 crate 已交付）、`--stage cargo-exact`、`--stage features`、`--stage reexports`、`--stage plan-edges`（PLAN A2 边 ↔ `[allowed]`）；`--allow-empty-python` 仅 p22 空树；反例进 `--selftest`。 |
| **A3** | 跨层 pydantic 请求/资源 DTO（`RequestInfo`/`TokenizedRequest`/`RequestResponse`/`ErrorResponse`/`Instance`/`Endpoint` 等）归 `motor-types`；帧编解码/topic/`/query` msgpack/HTTP 错误体生成器归 `motor-protocol`；`Metric`/`MetricType` 仍在 `motor-types`；事实源同一性由具名 golden 测试承担：`--test dto_golden`（p2）、`--test config_defaults`（p3）、`--test layout`（p5）、`--test prometheus_text`（p16）。 |
| **A4** | `bash scripts/check_rust_header.sh` + crate 门禁的 `#![forbid(unsafe_code)]`；`unsafe` allowlist 随 crate 提交。 |
| **A5** | `bash scripts/check_deps_dag.sh --stage features --current-phase pN`：feature 必须登记、`default=false`、owner phase 已交付。 |
| **A6** | 冻结面由各 phase 的 golden/parity 测试断言；`bash scripts/parity.sh --area <area> --check`。 |
| **A7** | `cargo test -p motor-coordinator --test process_topology`、`--test reuseport`、`--test shutdown_order`（p18）。 |
| **A8** | `MOTOR_RUNTIME_STRICT=1` 的 rust-only 门禁；`bash scripts/motor-run --component <c> --role <r> --print-entry`；`bash scripts/assert_runtime_matrix.sh --expect all-rust`。 |
| **A9** | `bash scripts/record_phase_gate.sh --phase pN --gate-rc <rc> --rollback-rc <rc> --env host\|linux-gate --source-head <sha> --snapshot-sha <sha> --snapshot-tree <tree> --artifact <path>@sha256:<hex> --junit <junit.xml> --commit <sha>... --acceptance <id>=<artifact:path@sha256\|host:path@sha256\|gate:pN>... --rollback-reverted <sha>... --rollback-extra-commit <sha>=<reason>=<decision>... --rollback-segment <commits>@<base>@<log_artifact>... --rollback-log <path>@sha256:<hex>`（日志须含 `revert_rc=0`；`rollback_log` 进 gate 记录） → `out/gate-pN.json` 的 `env`/`evidence[]`/`artifacts[].sha256`/`junit_sha256`/`acceptance[]`/`rollback_reverted[]`/`rollback_extra_commits[]`/`rollback_segments[]`；每条 phase 验收必须有可解析指针（缺 ⇒ 记录无效）；一个 artifact 只能作一个 phase 的唯一证据；一条 linux-gate evidence 行只允许一个 `snapshot_tree`（`--source-head` 与 artifact 首部同树）；`rollback_reverted[]` 按 `commits[]` 逆序完整覆盖、`rollback_verified_for==commits[-1]`；linux-gate 行必须带 `source_head`/`snapshot_sha`/`snapshot_tree` 与至少一个 artifact，host 行不得带 artifact；pytest 腿 = junit artifact 或非 null `junit_sha256`；`commits[]` 逆序 `git revert`。run 终态机检入口：`bash scripts/record_run_terminal.sh --record-history`（轮首）、`--status DONE\|TERMINATED_BLOCKED`、`--clear-terminal --reason <text>`、`--backfill`、`--migrate-predicate`，产物 `out/run-terminal.json` + append-only `out/not-proven-history.json` + `out/not-proven-run.json`（见 PLAN A9 与 A34.9/10）。 |
| **A10** | Python 闭集豁免逐 phase 具名于 `PROGRESS.md`；`python -I tools/parity/record.py` 的 dev-only 语义由 `acceptance_selftest.sh` 反例守护。 |
| **A11** | `bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json [--wheel-dir dist]`；`required_members` 使用**精确成员路径**（`motor/kv_conductor/bin/motor-kv-conductor`），禁止 `'/'` 后缀兜底；传 `--expect` 但 `required_members` 为空必须 rc=1；`required_suffixes` 另立；p22 **不继承** p0 的 `required_members`，改用 `capabilities/wheel-expect-p22.json` 的 10 条带版本字面精确成员（`.data/scripts/motor-*`）+ `forbidden_suffixes:[".py"]`。 |
| **A12** | golden/期望值文件必须位于 `fixtures/` 下并由 `fixtures/manifests/pN.json` 登记（`git_commit` + `cmd`（生成器入库或 decision）+ sha256），crate 内 `tests/data` 只放非期望值输入；`python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json`；`python -I scripts/check_manifest_append_only.py --phase pN --at <phase-baseline> --path fixtures/manifests/pN.json`（`--at` 不得等于分片首个提交或本 phase 提交）；`fixtures/manifests/p0.json` 为 bootstrap 分片；tag 绑定 `git rev-parse python-reference^{commit}`；pytest 统一按平台基线 `parity/baseline/pytest-baseline.<platform>.json`：`python -I scripts/check_pytest_baseline.py --junit <junit.xml> --platform <platform>`（唯一权威；`tools/parity/` 为 forwarder）；skip 用 `python -I tools/parity/check_skips.py --junit <junit.xml> --platform <platform>`；junit 绑定 `junit_sha256`、总量 ≥ 基线 `total`、`<testsuite errors>==0`；`bash scripts/acceptance_selftest.sh` 按类别覆盖。 |
| **A13** | `bash scripts/check_no_importable_motor.sh --root <sys.path 根>`；p22 先做正控制再断言。 |
| **A14** | 三个 grep 锚点由 p3 的 `log_format` 测试与 p22 的终态 grep 断言。 |
| **A15** | `HTTP 错误体` 矩阵由 `--test error_mapping`（p14）断言；启动期 fail-closed 由 p14 的 `obfuscation_fail_closed` 断言。 |
| **A16** | 启动路径只 emit `bash scripts/motor-run ...`；p20 批 A 的启动路径资产清单逐项登记处置与 owner。 |
| **A17** | `capabilities/python-exempt.txt` + `capabilities/capability-matrix.md` 是唯一登记表；`bash scripts/verify_no_python_process.sh --allowlist capabilities/python-exempt.txt`。 |
| **A18** | `bash scripts/verify_no_python_process.sh --allowlist capabilities/python-exempt.txt --duration 60 --strict --require-motor-binary --out out/no-python-process.json`。 |
| **A19** | 每 phase 只跑 `cargo test -p <本 phase 的 crate>`；全链路归 p21。 |
| **A20/A30/A31** | `cargo tree -p motor-coordinator-domain` 不含 `tokio\|reqwest\|hyper\|zmq\|openssl\|rusqlite`；`cargo tree -p motor-api-client` 不含组件 crate；库 crate 只用 `tracing` facade。 |
| **A21** | `cargo test -p motor-conformance --test supervisor_contract`（p1）。 |
| **A22** | `cargo test -p motor-conformance --test config_snapshot`（p1）。 |
| **A23** | `cargo test -p motor-coordinator --test role_shm`（p18）。 |
| **A26** | `rust-toolchain.toml` 允许 `channel = "stable"`，但 `rustc --version`/`cargo --version` 必须命中 `1.95.0` 前缀断言（`rust_ci.sh`）；`git diff --exit-code HEAD -- Cargo.lock`（挂入 `scripts/rust_ci.sh`）；全程 `--locked`。 |
| **A27** | p0 只定死产物格式规范；`find_packages()==[]` 是 **p22 断言**（不前置到 p0）；p22 用 `capabilities/wheel-expect-p22.json`（`required_members` + `forbidden_suffixes:[".py"]`）。 |
| **A32** | `bash scripts/role_supervision_drill.sh`（p17）+ 每批 `record_phase_gate.sh` 的角色行证据。 |
| **A33** | `bash tools/deploy/run_smoke_suite.sh --profile local --cases ... --out out/smoke.json`；`overall` 含 `DEFERRED`；`overall`/rc 映射、`deferred_probe` 与 `blocked-hardware` 写入门槛见 PLAN A33（第 28 轮 deferred 契约）。 |
| **A34** | `bash scripts/write_not_proven.sh --phase pN --check`；`status` 含 `deferred`（第 28 轮五字段契约与聚合见 PLAN A34）；`closeable_by=local\|hardware\|phase\|never`；`closeable_by=phase` 必须带 `close_by_phase`+`owner`，关闭（`status=closed`）时要求 `out/gate-<close_by_phase>.json` 的 `gate_exit==0`，open 的 phase 承诺（`close_by_phase > pN`）不要求 gate 已存在；每个 closed 条目必须带 `artifact:<path>@sha256:<hex>` 或 `gate: pN`；p21 用 `--from-smoke out/smoke.json` 与 `--aggregate --from out/not-proven-p0.json ...`；`--p21-status PASS` 要求 open local==0（`closeable_by=local`）且 open `phase`==0；`bash scripts/write_gate_summary.sh --out out/gate-summary.json --not-proven out/not-proven.json` 的 `all_green` 必须读取聚合；run 级条目载体 `out/not-proven-run.json` 的机检入口是 `bash scripts/record_run_terminal.sh --record-history` / `--status`（三套谓词独立，见 PLAN A34.10/11；`run-terminal.json` 字段拆分 `phase_commitments` / `deferred_not_proven` / `waived_not_proven` 见 PLAN A34.10）。 |
| **A35** | `examples/features/**` 以 `scope-residual` 登记；p22 删除集合 = `examples/deployer/**/*.py` 减 A17 豁免。 |
| **A36** | `bin/motor-kv-shim --kind <kind> --print-argv`；`MOTOR_KV_STORE_PYTHON=/nonexistent bin/motor-kv-shim ...` 必须非零退出。 |
| **A37** | `python-reference` tag 与 `fixtures/MANIFEST.json.git_commit` 绑定；p22 只断言 `git cat-file -e python-reference:tests/` 与文件数。 |
| **A38** | 依赖拓扑只以 `PLAN.md §Phases` 的 Depends 列为准；`cargo metadata`/`check_deps_dag.sh --stage cargo-exact` 机检。 |
| **A39** | `cargo test -p motor-deployer --no-default-features`；`cargo test -p motor-deployer --features tools,kafka`；`--stage features` 保证默认关闭。 |
| **A40** | `bash scripts/check_plan_roadmap_sync.sh --check-allowlist-edges`（纳入 `scripts/rust_ci.sh` 与 p0 G10）：锚点双向、必含 token、禁词、**命令块路径存在性/typo**、p21/p22 断言集合（`fixtures_missing`、`min_corpus_ok`、`motor-kv-conductor`）、PLAN A2 边 ↔ `[allowed]` 镜像；反例进 `--selftest`。 |

## 附：估算（非承诺）

| 维度 | 估算值 | 说明 |
|---|---|---|
| 各 phase 相加 | ≈118k Rust LOC ±15% | 含既有 Rust ≈12.7k（p5 存量 1.7k + kv-conductor ≈11k）的复用与扩展；**不构成工期/人力承诺** |
| 净新增 Rust LOC | ≈105k ±15% | `PROGRESS.md` 的完成度分母必须分列"新增/既有" |
| phase 数 / Wave 数 / 批数 | 23 / 12 / ≈36 | 关键路径 12 个 phase |
| 峰值并行支线 | 7（W5） | Wave 内并行是可选加速，串行执行同样合法 |
| 范围规模 | `motor/` 302 文件 79,335 行；`examples/deployer` 50 个 `.py` / 18,797 行；`examples/features` 7,514 行（含 `observability/ccae_reporter` ≈2.4k 行）；`tests/` 267 文件 95,462 行；`model_configs` 25 份 `user_config.json` + 25 份 `env.json`；`examples/deployer/yaml_template` 9 个模板（2,211 行） | 来自 discovery 实测与本轮只读复核 |
