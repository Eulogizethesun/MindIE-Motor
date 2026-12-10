# decision.md — mindie-motor-master 初稿裁决

- run_id: `20261115T083604Z-a9a77b`
- goal（唯一来源）：`workflow/bootstrap/goal.md` =「把 motor 整体迁移到 Rust」
- 事实基线：`workflow/bootstrap/discovery.md`
- 裁决输入：`workflow/bootstrap/reviews/` 六份（r1 架构/模块/阶段/验收 + r2 架构/阶段 交叉复核）
- 产物：`openspec/changes/mindie-motor-master/roadmap.md`（23 phase）、`PLAN.md`、`draft-summary.md`、`assumptions.md`
- 边界声明：本文件与三份产物均由本环节产出（`artifacts: derived`），未修改任何源码、测试、已有 change 的 tasks/proposal/specs，未写 `PROGRESS.md` 状态。

---

## 裁决

### 1. 迁移策略（采纳：组件级 strangler）

**裁决**：以**进程/协议边界**为最小替换单元，逐组件把 Python 实现替换为 Rust 二进制/库；
迁移期保留双运行时开关（默认 Python），每次翻转都有 env 开关级回滚；最终态为"运行时 + 启动路径无 Motor 自有 Python"。

**理由**：

1. 边界真实存在且已被验证：4 个主进程入口（`controller/main.py:46`、`coordinator/main.py:58`、`node_manager/main.py:38`、
   `register.py:530`）+ ZMQ/HTTP/SHM-C-ABI/ETCD-JSON 四类协议边界；`kv-conductor` 已是独立 Rust 二进制。
2. 回滚可执行：组件级切回只需一个环境变量 + 进程重启，实测口径 RTO ≤120s；big-bang 无回滚通道。
3. 可证伪：每条边界都能录制字节级夹具（ZMQ 帧、SSE 转录、SHM hexdump、ETCD checksum），
   期望值来自冻结的 Python 参考实现（tag `python-reference`），而不是被测 Rust。

**被否方案**：

| 被否方案 | 理由 |
|---|---|
| Big-bang 全量重写后一次性切换 | 无中途验收点、无回滚通道；`goal` 明确要求可逐阶段推进 |
| PyO3 混合主体（保留 Python 编排，核心下沉 Rust） | 最终态仍依赖 CPython 运行时，与 goal 直接冲突 |
| Rust 侧车（Rust 只做加速旁路，Python 仍是主体） | 同上；且会长期维护两套语义 |
| 直接翻译（逐文件 Python→Rust） | 会产出与进程模型脱节的库，验收退化为 `cargo check`；且 Python 的白盒单测不可迁移（198 文件/877 处 `import motor`） |

### 2. Phase 切割（采纳：23 phase / 12 Wave，crate 交付轴 + 角色验收轴）

**裁决**：维持 p0–p22 / W0–W11 骨架；Coordinator 按**域**切，进程语义由 p18 显式交付；
角色翻转规则由"每个 Coordinator phase 恰好翻转一个角色"改为 **A32 逐批翻转**（每批恰好一个角色，前批契约+回滚双绿才开下一批）。

**理由**：

1. 按进程切时 Infer 单刀 ≈30k 行（超单轮可收敛上界 2.5 倍），且域类型会被实现三次；
   按域切每刀都能做纯函数差分，是最便宜的证伪手段。
2. 原规则与事实互斥：p17 明确 obs→mgmt 两次翻转，3 角色 / 2 phase 算术不闭合；
   拆 p17a/p17b 不产生新验证单元，只增加一套账本 → 改规则比拆 phase 便宜，且同时覆盖 p18 的 infer+daemon 两次开关。
3. 规模纪律改为按**批**计量（≤6k LOC / ≤25 文件，phase ≤3 批 / ≤12k，机械类文件上限 ≤40），
   解决 p2/p4/p11/p12/p15/p17/p19/p20 的贴限/越限问题，且不新增 phase、不改 Wave。

**被否方案**：

| 被否方案 | 理由 |
|---|---|
| 按进程/角色切（Obs/Mgmt/Infer 三刀） | Infer 单刀过大，中间态不可运行，域类型重复实现 |
| 按依赖层切（全仓 config→domain→…） | 横切三个进程，中间态无法启动；config 语义是组件私有的 |
| 把 p17 拆为 p17a/p17b（24 phase） | 同 crate、同 Wave、同测试面，拆分只增账本；越限即拆规则已覆盖 |
| 把 p4 拆成两个 phase（p4-core / p4-io） | 会把 W4 的松弛支线变成两个 Wave 的串行；同 phase 两批 + 两条门禁已能独立验证 |

### 3. 模块归属（crate 划分）

**裁决**：**18 个生产 crate（含 2 个既有）+ 1 个 test-only `motor-conformance`**。
新增两个叶子 crate：

- `motor-log` → **p3 批 A**（日志格式化/`%s`/级别/`processName` 名表/`{hostname}_{pid}.log`/gzip 旋转），只依赖 `motor-types`；
  **ZMQ log handler/collector 留 `motor-rt`**。
- `motor-api-client` → **p4 批 B**（conductor `/query`、native-engine 管理端点、controller 健康/注册子集），
  依赖 `types/protocol/config/rt`，**不依赖任何组件 crate**，只做传输与编码。

**理由**：

1. 不拆则形成两个**编译期环**（Python 靠函数内 lazy import 掩盖）：`config ↔ rt`（12 个 config 文件 import logger 等）、
   `scheduler/metrics → coordinator-api`（`kv_cache_affinity.py:40`、`metrics_collector.py:26`）。
   Rust 无法编译环，唯一选择是拆叶子 crate 或 trait 倒置；trait 倒置会让 p13/p16 失去真实 HTTP 编码覆盖。
2. `motor-log` 必须早于 `motor-config`：config 在 p3 就 import logger。若 log 放 p4（模块视角默认），phase DAG 立刻成 p3→p4→p3 环。
   放 p2 会把 p2 推到 7.2k/30 文件并稀释"字节级线协议"这一单一门禁；放 p3 批 A 则两批各 ≤6k，且不改依赖与 Wave。
3. 两个 crate 都不是"桶 crate"：单一职责、无业务规则、被 ≥2 crate 依赖。
4. 删除两条实测不存在的边：`mindie-workload-shm → motor-types`（该 crate 现状仅 `libc`）、
   `motor-coordinator-domain → mindie-workload-shm`（`domain/probe.py` 只读 9B role SHM，用 stdlib `shared_memory`）。
5. domain 的 IO 触点改为 **trait 端口**（`RoleShmLivenessPort` 等），实现放 p17；用 `cargo tree` 断言其第三方树无 tokio/reqwest/zmq/openssl。

**被否方案**：

| 被否方案 | 理由 |
|---|---|
| 不拆 crate，用 trait 倒置打断两个环 | 可行但 p13/p16 失去真实 HTTP 编码覆盖；且 p14 会被 p13 串行化（并行度损失） |
| 设 `motor-core` / `motor-common` 桶 crate | 破坏依赖可审计性，成为新的环入口 |
| `motor-log` 放 p2 或 p4 | p2 越软上限且稀释线协议门；p4 会产生 p3↔p4 环 |
| `mindie-workload-shm → motor-types`（保留旧边） | 实测无依赖需要；ABI 隔离产物应保持零内部依赖 |
| 把 `precision_sample` 留在 p15 | p15 → p17 倒挂，且与 p17 重复归属；已下沉 p11 纯状态机 |
| 保留 `motor_shims/*.py` Python 包 | 违反"无可导入 Motor Python 模块"，且命名能绕过 p22 的 `grep motor\.` 与 `pgrep motor-` |

---

## 冲突裁决（C1–C10）

### C1 新增 leaf crate 与 A2 边增删（crate 16→18）

**裁决**：接受两个新 crate（18 生产 + 1 test-only）。A2 整块重写：
补 `motor-log → motor-types`、`motor-config → motor-types, motor-log`、`motor-rt → …, motor-log, motor-sys`、
`motor-api-client → types/protocol/config/rt`、`scheduler/router/metrics → config, rt`、`scheduler/metrics → motor-api-client`、
`coordinator-api → …, motor-api-client, motor-sys`；删 `mindie-workload-shm → motor-types` 与 `domain → mindie-workload-shm`。
新增 A20 纯度双门禁、A30 log 契约、A31 api-client 边界。

**理由**：两份 r2 均主张接受新 crate（架构 r2 给边表，阶段 r2 给归属与规模规则）；
环是编译期事实而非风格问题。归属分歧（p2 vs p3）由我裁决为 **p3 批 A**，理由见上"模块归属"。

**残余风险**：`motor-log` 与 `motor-rt` 的 collector 边界靠 A2 断言而非编译期强制；
`motor-api-client` 与组件 `::client` 的边界靠 review 纪律，误入会在下次重构时复现环。

### C2 p21 硬件门语义

**裁决**：采用**三态硬门**（PASS/FAIL/BLOCKED/NOT RUN/RESTORATION FAILED）；`blocked/not_run/restoration_failed`
任一非零即 BLOCKED，p22 不得启动，p21 单次终止（不重试、不轮询）。唯一放行通道是 `decision.md` 的
`cutover-hw-waiver` **双签**记录（字段固定，`scope` 为精确 case id），只能覆盖"硬件不可得"类，
不得覆盖 FAIL/restoration_failed/任何非硬件门，**禁止时间豁免**。本轮 `discussion=off` 且无人工输入 → **不得自签**，
因此本轮长跑以 p21 `BLOCKED` + `out/not-proven.json` 收尾。新增 A33。

**理由**：验收视角与两份 r2 在机制上一致（三态 + not-proven 机读 + 禁止折算）；阶段 r1 的"必须有 waiver 否则永久空转"
被改写为"BLOCKED 是一次性终态"，从而同时满足"不许假通过"与"不许无限空转"。

**被否方案**：① 硬件门缺失时判 PASS（等于把未验证当已验证）；② 时间豁免（到期自动放行）；③ 本轮自签 waiver（无授权主体）。

### C3 Deployer p19/p20 是否阻塞 cutover

**裁决**：**阻塞**。`p21` 依赖改为 `p7 p10 p18 p19 p20`；删除"未完成不阻塞 cutover"的旧表述，
改为"未完成不阻塞其它组件 phase 的启动路径切换，但阻塞 cutover 判定"；环境受限子项（真实 docker/slurm/k8s exec）记 not-proven。
p19/p20 各拆两批；"启动路径子集"作为 p20 批 A 显式收口。

**理由**：

1. p22 的 `grep` 门覆盖 `examples/deployer`，p20 的 0 匹配门又依赖 roles/模板已切换 → 旧表述与 p22 自相矛盾。
2. p19/p20 在 W5、p21 在 W10，有 5 个 Wave 松弛，**关键路径不变**；"阻塞"在结构上零成本。
3. 若选"不阻塞"，必须同时改 p21 依赖、p22 的 grep 范围、decision 三处，改动面更大，且容易留下半 Python 运行时。

**被否方案**：① 保留"不阻塞"并把 p19/p20 降级为 cutover 后长尾（阶段 r2 的 B 方案）——与 goal 的"整体迁移"冲突，
且需放宽 p22 门禁；② arch-r2 的 p20a/p20b 子批 + `p21 → p20a`（只阻塞启动路径子集）——方向正确但"子集"边界不可机检，
且仍无法解释 p22 对 `examples/deployer` 的 grep；我把"批 A 必须完成"保留为 p20 的批结构，但依赖仍按 phase 计。
③ arch-r2 的 `scope-residual` 登记仍被采纳，用于 `examples/features/**` 与可选 ccae，而非 deployer 主体。

### C4 p17 obs→mgmt 两次角色翻转

**裁决**：**改规则、不拆 phase**。逐批翻转：p17 批 A = obs、批 B = mgmt，obs 的契约绿 + `role_supervision_drill.sh`
回滚绿是 mgmt 翻转的进入条件；p18 = infer 翻转 + daemon 接管（daemon 最后）。PROGRESS 按"每个开关一行"记录；
单 phase 内第二次翻转前若实测 >8k 则拆 phase。新增 A32。

**理由**：两份 r2 结论一致；原"恰好一个"规则在 p17/p18 都违规，且 3 角色/2 phase 算术不闭合；
拆 phase 不产生新验证单元。验收价值（可单独翻转、单独回滚）由逐批门禁保留。

**被否方案**：① 严格执行"恰好一个"并拆 p17a/p17b（+1 phase、+1 Wave，账本成本大于收益）；
② 允许 p17 一次性整体翻转（失去单角色回滚能力，明确禁止）。

### C5 p7 `motor_shims/*.py`

**裁决**：**改 Rust launcher `bin/motor-kv-shim --kind {memcache-ls,mooncake-ascend-850,mooncake-ascend-800i,mooncake-tcp}`**，
删除 `motor_shims` 包；Motor 侧全部决策（kind→argv/env、进程组、SIGKILL+wait 5s、启动即退检测、`_STARTUP_GRACE_SEC`）在 Rust；
Python 侧只剩"第三方 API 的最小调用序列"，以**冻结的 `python3 -c` 字面量**实现（逐 token 登记 + sha256，只含第三方 API，
禁止 `import motor`/`motor_shims`）；`MOTOR_KV_STORE_PYTHON` → `python3` 解析，失败 fail-closed。
同时把最终态措辞精确化为"**没有可导入的 Motor Python 包/模块**"而不是笼统的"没有 Python shim"。新增 A36。

**理由**：① `motor_shims` 在仓库中不存在（全仓 grep 只命中评审与旧 roadmap），原 p7 的验收对象是未定义模块；
② 它与 Why/A13/A17 互斥，且命名能同时绕过 `grep 'motor\.'`（p22:572）与 `pgrep -f "motor-"`（p22:570），是假通过通道；
③ "零 Python 进程"不可达（memcache/mooncake 载荷必须进入 Python 进程，`worker.py:31`、`ascend_850.py:55`），
所以正确目标是"零 Motor 自有 Python 模块/进程"。

**已知行为差**（登记而非假装等价）：进程 comm 跨 `exec` 重置，`LocalService` 标题与 `motor.common.logger` 格式无法对子进程复现
→ launcher 设 `argv[0]=LocalService`，并在 `not-proven-p7.json` 登记"comm 不等价"。

**被否方案**：① 保留 `motor_shims` 并把它登记进豁免表 → 最终态自相矛盾，且豁免表只应收第三方 argv；
② 宣称"镜像内零 Python 进程" → 与引擎/第三方载荷需要解释器的事实冲突；
③ 用 `execve` 直接调第三方入口而不保留 `-c` 字面量 → 缺少 ACL init / `DistributedObjectStore().init(0)` 等必需调用序列。

### C6 p22 测试树处置

**裁决**：p0 在基座 commit 打 annotated tag **`python-reference`**，`fixtures/MANIFEST.json.git_sha` 绑定该 tag；
`tests/`（267 文件）与 `tools/parity/record.py` 归档在 tag 内，p22 从工作树删除；**p22 不运行任何 pytest**，
门禁 = cargo + conformance + 镜像/进程/命名空间包 + cutover smoke + rollback drill + not-proven 一致性 + `git cat-file -e`；
p21 是 Python 套件最后一次合法执行点，若期间有 Python 行为修复，p21 重打 tag 并重录受影响夹具；p22 不重打。新增 A37。

**理由**：删 302 个 Python 文件后 `tests/` 必然收集失败（198 文件/877 处 `import motor`），原 p22 的两条判据互斥；
三条评审（架构 r1、验收 r1、两份 r2）方向一致。tag 比目录归档更便宜且不可被工作树误改；
`record.py` 留在 tag 内即可复现，关闭了"记录器被删后无法再录基线"的风险。

**被否方案**：① 删除 tests 且不留 tag（丢证据）；② 保留 tests 并保留 Python（目标未达成）；
③ 另开 dev-only 分支保存 record.py（多一条长命分支，维护成本高于 tag）。

### C7 p21 依赖补 p7、p10

**裁决**：采纳。`p21 → p7 p10 p18 p19 p20`（p7 W6、p10 W7 < W10，无环、Wave 单调）。并落成数据契约：
每 phase 输出 `out/not-proven-pN.json`（`closeable_by: ci|hardware|never`），p21 聚合；hardware 类无 case id 映射 = FAIL，
never 类无 decision 接受记录 = BLOCKED，存在 open 的 hardware 条目 = BLOCKED。新增 A34。

**理由**：p7/p10 是原 DAG 的叶节点，不补依赖则"Controller 策略层 / NodeManager 辅助面未完成也可 cutover"，
与 A19"全链路统一由 p21 负责"冲突；两份 r2 与阶段 r1 的 M1 一致。

**代价（明确记录）**：Controller 支线松弛归零（p10 W7 → p21 W10），任何 p10 延期直接推迟 p21。

### C8 phase 级缺口

**裁决**：全部采纳并落成门禁 ——
① p0 十项（CI required job、`--locked` 断言、`crates/*` glob、rust-toolchain、PROGRESS 模板、源码覆盖矩阵、
MANIFEST 冻结 + sha256 入 PROGRESS、`acceptance.sh` + `acceptance_selftest.sh` 七类反例、`wheel_gate` 去 Python 化、
`python-reference` tag、门禁脚本必须在 p0 创建并 smoke）；
② p2 吸收共享符号（`AlarmSink`/`DispatchProfile`/`Metric`/`MetricType`/image header/`/query` msgpack/HTTP 错误体生成器）；
③ p3 两批（log→config）+ role SHM 常量 + `common/utils/{env,ip,validators,patch_check}` 归属；
④ p4 两批 + 证书/密钥/端口/日志 collector 门禁 + etcd 与 OTLP 选型写死；
⑤ p7 QT launcher/yuanrong/`registry.py`+`protocols.py` 归属；⑥ p8 `bin/motor-controller` + observability/recovery；
⑦ p10 8 策略 + `not-proven-p10.json`；⑧ p11 必选两批 + IO 纯度门；⑨ p12 必选两批 + Python SHM 包装标冻结（**不删除**）；
⑩ p15 必补 `dispatch_replay` 差分门 + 两批；⑪ p17 补 p4 依赖 + `motor-register` + 两批；⑫ p18 role SHM writer/接管 +
`MOTOR_STANDALONE_MODEL` + `/proc/<pid>/exe` 断言；⑬ p19 语料 25+1、9 模板、`bin/motor-deploy`、两批；
⑭ p20 probe/prestop 退出码矩阵、`pod_hooks`、roles `ccae` 守卫、两批；⑮ 每 phase 增加 `- **回滚**：<动作> + <验证命令>`；
⑯ `grep -c` 陷阱统一改 `awk`/`! grep -q`/`jq`；⑰ `cargo metadata` 改 `jq` 断言。新增 A39。

**关键修正（本环节新增，非评审原文）**：p12 **不得删除** Python `scheduler/runtime/workload_shm/*` —— 该 phase 之后
Python Coordinator 仍是默认运行时，删除会摧毁回滚通道。改为"标记冻结参考 + CI 禁止新增 offset 常量"，删除时点移到 p22。

### C9 规模与语料修正

**裁决**：
- 总 LOC 口径：各 phase 相加 **≈118k ±15%**（含既有 ≈12.7k 的复用与扩展），**净新增 ≈105k**；PROGRESS 分母分列"新增/既有"。
  与旧版 ≈108k 的差异来自新增两个 crate、p3/p4/p7/p10/p17 的补齐与 p19/p20 的重新估算。
- `ccae_reporter`：实测 **19–20 个 `.py` / 2,382 行**，路径 `examples/features/observability/ccae_reporter`（旧文 3.9k / 路径错）。
- YAML 模板：**9 个** `yaml_template/*.yaml`（2,211 行）；"11" 是 generator 模块数，不再混用。
- deployer 语料：**25 份 `model_configs/**/user_config.json` + 1 份 `examples/deployer/config_tool/output_config/user_config.json`** = 26；
  `examples/**/user_config.json` 仅 1 份（已只读复核）。
- 归属补齐：`motor-register` → p17 bin；`bin/motor-controller` → p8；yuanrong `lifecycle.py`（484 行）→ p7；
  `common/resources/dispatch.py`（151 行）→ `motor-types`(p2)；`common/utils/image_utils.py` → `motor-types` image header；
  `kv_conductor` Python 包装层（157 行）→ p22 随 `import motor` 同批删除；`coordinator/tracer/tracing.py` → `motor-rt`(p4)。

**理由**：三份评审（模块 r1 实测表、阶段 r1 的 B13、验收 r1 的语料表）互相印证；我做了只读复核确认 25/1/9 三个数字。

### C10 最终态与范围

**裁决**：
- `examples/features/**`（除 ccae）：不改写，只更新文档；`ras_monitor` 排除（Dockerfile `rm -rf`）；
  `secure_h2d/secure_patch` 排除（引擎侧 Python 扩展，非 Motor 自有进程，A13 补边界声明）。
- `ccae_reporter`：p20 批 B 可选子项；默认镜像不安装；若保留 Python 以 `scope-residual` 登记。
- **"仓库级 Python 清零"显式降级为 post-cutover 独立 change**；本 roadmap 的"整体迁移"定义 = 运行时 + 启动路径无 Motor 自有 Python，
  并写进 Why/What/A35。p22 的删除清单因此明确为 `motor/**/*.py`(302) + `examples/deployer/**/*.py`(50) + `tests/**`（工作树）。

**理由**：goal 只说"把 motor 整体迁移到 Rust"；把 `examples/features` 并入会让 cutover 不可判定（阶段 r1 与验收 r1 共同指出）。
该降级不缩小运行时目标，只把"非运行时样例"推到独立 change，避免既过度扩张又静默缩水。

**被否方案**：① 把 `examples/features/**` 全量并入 p22（cutover 不可判定，且样例与运行时无耦合）；
② 完全不声明范围边界（会留下"目标未达成"的长期争议）。

---

## 接受项（来自哪些 review）

| 接受项 | 来源 | 落点 |
|---|---|---|
| 组件级 strangler + 进程/协议边界 | 架构 r1 / 模块 r1 / 阶段 r1 一致 | Why / 切割策略 |
| 两个新 leaf crate + A2 整块重写 + 纯度双门禁 | 模块 r1 §5.2、架构 r2 §C1、阶段 r2 §C1 | A1/A2/A20/A30/A31 |
| `mindie-workload-shm` 零内部依赖、删 domain→shm | 架构 r1 建议 3、模块 r1 §5.2、架构 r2 §C1.5 | A2、p5 |
| 配置跨进程快照（argv 下发、原子写） | 架构 r1 建议 4、架构 r2 A22、阶段 r2 C8/p1 | A22、p1 |
| 子进程监督契约（name 表/exitcode≠0 致命/三阶段终止） | 架构 r1 建议（依据 `inference_manager.py:388-401`）、架构 r2 A21 | A21、p1/p18 |
| role SHM 常量→config、reader 在 p17、writer 在 p18 | 架构 r1 建议、模块 r1 §8、阶段 r2 C8/p17/p18 | A3/A23/A24、p3/p17/p18 |
| 日志 `processName` 是名表而非 prctl；文件名/旋转冻结 | 架构 r1 依据 10/11、模块 r1 Q8 | A14/A25、p3 |
| p22 门禁必须在"Python 已删除"世界可跑 | 架构 r1 建议 5、验收 r1 E5、两份 r2 | A28/A37、p22 |
| 产物格式在 p0 定死为纯数据 wheel | 架构 r1 建议 6、架构 r2 A27、阶段 r2 C5 | A27、p0/p22 |
| `motor-register` 归 p17、`bin/motor-controller` 归 p8 | 架构 r1 建议 5/开放问题、模块 r1 必须补 1、阶段 r1 M8 | p17 / p8 |
| 无主模块归属（yuanrong / dispatch / image / tracer / kv_conductor 包装） | 模块 r1 §4、§12 | p7 / p2 / p4 / p22 |
| 外部依赖落点（tokenizer / obfuscation / cert / etcd proto） | 模块 r1 §7、§12 10–12 | p4/p13/p14、A5/A17 |
| deployer 语料 25+1、模板 9、ccae 2.4k | 模块 r1 §2.1、验收 r1 E13、阶段 r2 C8/p19 | p19/p20、附：估算 |
| 每 phase 回滚字段（命令 + 验证） | 阶段 r1 M6、阶段 r2 C7 全表 | A9、p0–p22 |
| p4/p11/p15/p17/p19/p20 批结构与规模规则 | 阶段 r1 M12、阶段 r2 C1/C2/C8 | A39、对应 phase |
| p15 差分门 | 阶段 r1 M7、阶段 r2 C8/p15 | p15 `dispatch_replay` |
| p21 补 p7/p10 | 阶段 r1 M1、架构 r2 C7、阶段 r2 C4 | p21、A34 |
| p21 必须显式 `MOTOR_RUNTIME=rust` + provenance | 验收 r1 E4、阶段 r1 M2、阶段 r2 C4 | A8、p21 |
| 硬件门三态 + 双签 waiver + 禁时间豁免 | 验收 r1 E16/§反向验收 14、架构 r2 A33、阶段 r2 C4 | A33、p21 |
| `python-reference` tag + p22 无 pytest | 验收 r1 开放问题 3/§p22 审计 9、两份 r2 | A37、p0/p21/p22 |
| Rust launcher 取代 `motor_shims` | 验收 r1 E6/E15、阶段 r1 M9、架构 r2 C5、阶段 r2 C8/p7 | A36、p7/p22 |
| `grep -c` 陷阱与 `cargo metadata` 单行 JSON | 验收 r1 E1/E2 | p0/p20/p22 门禁 |
| `acceptance.sh` + 反向自检 | 验收 r1 §方案要点 1 | p0 |
| MANIFEST 不可变 / 改夹具需评审 | 阶段 r1 M10、验收 r1 §反向验收 4 | A12、p0/p21 |
| 源码覆盖矩阵（302 文件 → phase） | 阶段 r1 M10 | p0 交付 / A35 |
| 测试跳过不算通过 | 验收 r1 E11 | A12(9) |
| p18 冒烟补 `MOTOR_STANDALONE_MODEL` + `/proc/<pid>/exe` 断言 | 验收 r1 E3 | p18 |

---

## 拒绝项（单份主张且无旁证，或与 goal 冲突）

| 主张 | 来源（单份） | 拒绝理由 |
|---|---|---|
| p20 拆成 `p20a`/`p20b` **并让 p21 只依赖 p20a** | 架构 r2 §C3 | 只有一份评审主张；"启动路径子集"边界不可机检，且 p22 对 `examples/deployer` 的 grep 门要求模板/roles 全部切换，仍会回落到 p19/p20 整体。已采纳其**批结构**（p20 批 A = 启动路径），但依赖按 phase 计 |
| 保留"deployer 不阻塞 cutover"并把 p19/p20 降级为 post-cutover 长尾 | 阶段 r1 S1 方案 (b) | 与 p22 的 grep 门自相矛盾，且需放宽 p22 范围；被阶段 r2 自身反转（默认 A） |
| `motor-log` 放 p2（扩展为 3 个叶子 crate、7.2k） | 架构 r2 §C1.2 | 单份主张；p2 会越软上限 20% 并稀释"线协议逐字节"这一单一门禁。采其"log 必须先于 config"的约束，改落 p3 批 A |
| `motor-log` 承载 ZMQ handler/collector | 架构 r2 A30 | 单份主张；handler 依赖 protocol，会引入 `motor-log → motor-protocol` 并让 leaf 依赖膨胀。改判：handler 留 `motor-rt`（阶段 r2 同倾向） |
| `motor-log` 放 p4 | 模块 r1 §4.1 | 会产生 p3↔p4 环，模块 r1 自己也写了"必须先于 p3"，互相矛盾 |
| 开发分支保存 `record.py` | 架构 r1 R7 建议 | 单份主张；tag 内已完整保留，`git worktree add` 即可复现，长期分支维护成本更高 |
| 可选加强 E18–E22（双架构 wheel_gate、`ldd` 递归、docs grep 全覆盖、mutation） | 验收 r1 | 属"可选加强"，非本次硬约束；仅 `ldd` 复查被并入 p22（成本低且直接支撑最终态断言），其余留待后续 change |
| 用 `p4-core` / `p4-etcd-http-alarm` 两个**子刀**并加批级依赖边 | 阶段 r1 M12 | 会引入批级 DAG 边（A19 的跨 crate 组合责任会被批级化），且把 W4 松弛支线变成串行；改采同 phase 两批 + 两条门禁 |
| 把 `tests/contract/` 排除在归档之外（保留可运行的 dev-only 契约） | 无评审主张（对立面） | 反向拒绝：它依赖 `import motor`，cutover 后不可运行，必须随 `tests/` 一并归档（A37） |

---

## 未决项（需后续 phase 验证的假设）

| ID | 未决内容 | 由谁验证 | 不成立时的影响 |
|---|---|---|---|
| U1 | effective-config 快照能完全复刻现状 pickle 下发的可观察行为（含热加载中间态） | p1 `config_snapshot` + p21 差异清单 | p17 混合栈出现"同配置不同行为"，需回退到"文件为唯一真相"并登记行为变更 |
| U2 | `tokenizers` crate 能覆盖 `AutoTokenizer(trust_remote_code=True)` 的 special token / chat template 语义 | p11 批 2 / p13 `tokenizer_equivalence` spike | KV 命中率与调度决策漂移（表现为"负载不均"），需 fail-closed 并进 not-proven，或扩 FFI |
| U3 | `ai_asset_obfuscate`（含 `libs/*.so`）能否 FFI 直调；否则只能 fail-closed | p14 `obfuscation_fail_closed` | 混淆能力丢失（安全缺陷风险），或 cutover 被阻塞 |
| U4 | CI 能否提供单节点 etcd（否则 etcd 门只能显式 BLOCKED） | p4/p8 门禁 | ETCD checksum/lease 合同无法在 CI 验证 |
| U5 | yuanrong（`dscli`）是否在发布范围内 | p7 + `source-coverage.md` | 若不发布则降级为 OUT；若发布则 `dscli` 必须进精确 argv 豁免 |
| U6 | 真机 NPU/k8s 在何时可得 | p21 硬件门 | p21 BLOCKED、p22 不启动（本轮预期终态） |
| U7 | p17 两次翻转后实测 LOC 是否 >8k（需拆 phase） | p17 完成后 | 拆 p17a/p17b，+1 phase（不改 Wave 依赖） |
| U8 | p12/p20 是否真的贴住硬上限（±15% 估算） | p12/p20 实施时 | 按 A39 越限即拆批，不延长 phase |
| U9 | 日志 `processName`/合并日志的写入并发语义能否在 Rust 侧逐字复刻 | p3 `file_naming` / p18 日志断言 | 下游 grep/告警静默失效 |
| U10 | `bin/motor-kv-shim` 的 `-c` 字面量能否满足"无可导入 Motor Python"的审查口径 | p7 + 安全评审 | 若不允许，只能退回"登记为 capability 例外"，最终态更弱 |

---

## 采纳的用户答复

**无。** `workflow/bootstrap/ANSWERS.md` 不存在，`discussion=off`，本环节未收到任何用户答复；
所有不确定项按默认值推进并记录在 `workflow/bootstrap/assumptions.md`（19 条，含 3 条 `confidence: low`）。

---

## 证据充分性

| 项 | 值 |
|---|---|
| review 份数 | **6**（4 个不同 perspective 的 r1 + 2 份 r2 交叉复核），超过"≥3 份不同 perspective"门槛 |
| 覆盖 perspective | architecture / module-breakdown / roadmap-phases / verification-risk（4/4） |
| r2 交叉复核 | architecture-r2（C1–C7）、roadmap-phases-r2（C1–C8） |
| 证据级别 | 绝大多数结论带文件:行号，可在仓库复核；约 5 条属推断（标注为 assumptions） |
| 本环节只读复核 | `model_configs/**/user_config.json` = 25、`examples/**/user_config.json` = 1、`yaml_template/*.yaml` = 9、`ccae_reporter` = 19–20 `.py`、`yuanyong/lifecycle.py` 存在、`register.py` 存在、`kv_conductor` 2 个 `.py`、全仓 `motor_shims` 仅存在于文档 |
| 未运行 | cargo build/test、pytest、docker、集群探测（按角色边界禁止） |
| 整体 confidence | **high**（策略/切割/模块归属/门禁语义）；**medium** 的部分：LOC 估算、快照语义等价（U1）、yuanrong 范围（U5） |
| 已知证据不足 | 无 NPU/k8s 实测；`examples/features` 的发布路径未逐个核对（沿用评审结论）；性能阈值未实测 |

**结论**：证据充分，初稿可执行；最高风险不是"没写全"，而是**门禁假绿**（Python 模式冒充 Rust、skip 当通过、
改夹具凑绿、硬件门没跑当通过），四类均已落成机械门禁（A8/A12/A33/A34，p0 的 `acceptance_selftest.sh` 为总闸）。

---

## R3 工具链证据采集（2026-11-16，iteration 4）

**授权链**：`workflow/exception/iter-3/exception-tools-1.md`（R3，round 4，scope/risk 两份 review 均 APPROVED）
→ `adjudication-1.md`（APPROVED）→ `adjudication-2.md`（APPROVED，补充裁决：用 per-command env injection 替代修改远端 `run.sh`）。
用户裁决（2026-11-16，PROMPT.md 顶部）优先：本地/Linux 门禁机执行面是 p0 的 B1/B2/B3 证据来源，B7 作废。

**run.sh 未改**（无 operator 改文件授权）：sha256 pre==post=`c3258b32f8cb87cf7369d16092608bd9ab44760773208d5ae985eea5196f4fe5`；
无 `run.sh.r3-venv-active` 标记。注入模板（逐命令，非持久）：
`export PATH=/srv/workspace/mindie-motor-gate/venv311/bin:$PATH; export PYTHON_BIN=/srv/workspace/mindie-motor-gate/venv311/bin/python3; ...`
probe `out/r3-env-inject-probe.txt@sha256:cab26124b26b8bd41117209f8f64afec115cd56fe9f01e02a28076df16ff8100`
断言 `sys.executable`/`sys.prefix` = `/srv/workspace/mindie-motor-gate/venv311`，python/python3/pytest/pip 全部解析到 venv。

**环境**：apt `libzmq3-dev 4.3.4-2`（pkg-config libzmq 4.3.4，`/usr/include/zmq.h`）；
隔离 venv `venv311`（uv 3.11.18）；安装白名单后 freeze
`out/r3-uv-freeze.post.txt@sha256:552101badfa0f3577c0a555f09e759529afe5d3e0ddddf5e7e50d55e8b9b6560`；
grpcio/grpcio-tools 1.85.1、protobuf 7.36.2、wheel 0.48.0、pytest 9.2.0、pytest-xdist 3.8.0。
host key TOFU 指纹：`out/r3-hostkey.txt`（operator 可带外比对）。

**门禁（Linux 门禁机）**：
- G1 `scripts/rust_ci.sh` rc=0（`out/linux-gate-rust-ci-r3.attempt1.log`；wheel 步 NOT-RUN，不作 G3/G4 证据）。
- G2 `build.sh` rc=0（`out/linux-gate-build.attempt1.log`）：两条 `cargo-built` + wheel
  `dist/motor-3.1.0-py3-none-linux_x86_64.whl`。
- G3 `wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist` rc=0，319 members accepted
  （`out/linux-gate-wheel.attempt1.log`）。
- G4 `rust_ci.sh --require-wheel` rc=0（`out/linux-gate-rust-ci-require-wheel.attempt1.log`）。
- G6 pytest #1 rc=0：`tests/config tests/common` = **487 passed / 0 failed / 0 collection error / 0 skip**
  （`out/pytest-linux-1.xml@sha256:08260eea5d5b86ecaa404e37ecdfa9548940343695149de454edc477437ae3fc`）；
  `MOTOR_TEST_NO_INSTALL=1` 下无 pip 安装。win32 的 3 条 watchdog 失败在 Linux 未复现，Linux 分片 `failures=[]`。
- 快照身份：G3/G4/P1 的 `source_head=7156fb79…`；`snapshot_tree=e0d084ac…`；P1 `snapshot_sha=46f84df7…`
  （见各 `out/linux-gate-*.attempt*.log` 首部与 `out/r3-tree-commit.tsv`）。

**C2 快照修复**：`workflow/linux-gate.sh` 由 `git add -A` 改为 `read-tree HEAD` + `add -A` + 无条件
`git rm -r --cached`；B1 `bash -n` rc0、B3 三脚本 `100755`、B5 排除前缀无输出。B4 的“仅 100644→100755”
期望不成立：旧方法在 Windows 对 CRLF 工作区重新规范化文本（并丢弃 tracked-but-ignored `*.log`），
新方法保留 HEAD blob（未改动文件）并纳入 tracked 日志；`git diff-tree HEAD <tree>` 仅 PLAN.md/PROMPT.md 与
本轮新增 `out/r3-*` 为真实差异，属预期，记录为偏差而非代码缺陷。

**状态**：用户裁决允许以本地执行面证据关闭 `p0-b2`/`p0-b3`；`p0-b6` 仍 open（`close_by_phase=p7`）。
未运行 `record_phase_gate.sh` 的 CI 形态；未推送项目远端、未开 MR。

**最终门禁记录（iteration 4）**：`out/gate-p0.json` 以 `record_phase_gate.sh --env linux-gate` 重记：
`gate_exit=0`、`rollback_verified=true`、`env` = linux-gate 对象（source_head `3f44271a…`、snapshot_sha
`3bf5e1c9…`、snapshot_tree `c91490ea…`、rustc 1.95.0、6 个 artifact 含 sha256）、`evidence[]` 含 host 与
linux-gate 两行、`commits[]` = `0ac96433 e2477d03 2953b120 bf1f418f 3f44271a`、`rollback_verified_for=3f44271a`。
回滚演练 `out/r3-rollback-drill.log`：在 HEAD 的临时 worktree 逆序 revert 全部 6 个提交（含 `7156fb79`）后工作区干净，
post-revert pytest = 484 passed / 3 failed（win32 冻结基线），HEAD checker `new failures=0`、skip 0 越界，tag 保留。
pytest #2 `out/pytest-linux-2.xml@sha256:63d2b96c…`（487 passed / 0 failed / 0 collection error）与两个 Linux checker rc0。
`out/not-proven-history.json` 记录本轮 open_hash（剩余 p0-b6）；未写 `out/run-terminal.json`（open 集合已变化）。

---

## iteration 7（2026-11-16）：R3 环境预置 C1–C5 与 p1-b1 / p1-b2 关闭证据

**裁决 id**：`workflow/exception/iter-6/adjudication-1.md`（APPROVED，rounds=5，reviewers=2，perspectives=scope/risk）；
补充裁决 `workflow/exception/iter-3/adjudication-2.md`（per-command env injection，`run.sh` 零改动）。
本记录只覆盖已批准范围（§3.1–§3.7、§5 证据串），不改 PLAN/roadmap/测试/期望值/基线/门禁谓词。

### C1 环境预置（executor 批准内容；本轮由 session 续跑完成）

- 安装前置：`out/r6-uv-freeze.pre.txt`（48 包，sha 已生成）、`out/r6-pip-check.pre.txt`（`No broken requirements found` + `rc=0`）。
- 输入：`/tmp/r6-requirements.txt`，sha256 `4e60a1c457294018b2c676eb3fc7a360bdc1f1a151375d2d2b67e655b413c7f9`，
  与 round 4 探针同输入一致；`file` = ASCII text（无 CRLF）。
- dry-run：`uv 0.13.8` 输出 `Would install 19 packages` + 19 条 `+ pkg==ver`，解析器断言 `N == len(明细)`；
  `out/r6-uv-dryrun.plan.txt` 落库；受保护集合（22 包）**未出现在计划中**（安装前判定 rc0）。
- 安装：`uv pip install` 19 包（6 主 + 13 传递）rc0；freeze 48 → 67；`out/r6-uv-install.attempt1.log`。
- 安装后：受保护集合 post==pre（22/22）；`pip check` post 无新冲突（pre=0/post=0）；V4 import 探针 rc0
  （sdk、grpc/http trace exporter、kubernetes、ApiException、tqdm、confluent_kafka、grpc_tools、xdist）；
  V6 版本断言：OTel 1.45.2、tqdm 4.67.1、kubernetes 35.0.0、confluent-kafka 2.16.1。
- 边界：`run.sh` pre/post sha 均 `c3258b32…`，无 `.r3-venv-active`，`bash -n` rc0；注入脚本
  `/tmp/r6-inject.sh` sha `efa7b96c…` 与 `out/r6-inject.sha256` 相同；probe `R3_ENV` 的 `exec` 为
  `venv311/bin/python`（pre 也是该形态；`python3` 与 `PYTHON_BIN` 均解析到 `venv311/bin/python3`）。
- 基础解释器：uv-managed 3.11.18 无 pip（`pip freeze` 空），按“存在且非空才比较”记 **absent**；
  系统 python3.10 freeze pre==post（`out/r6-sys-freeze.{pre,post}.txt` 逐字节相同）。
- `capabilities/runner-deps.txt` 增补 6 行与 notes。**`requirements.txt` 未改**（tqdm 缺口只记录）；
  follow-up：是否补依赖声明/锁文件由后续 phase 决定（本轮不视为已补齐）。
- 后备白名单 **未使用**：全量日志点名 `transformers`，但参考树 `bed3374c` 的同名测试以同一
  `ModuleNotFoundError` 失败（见 C3），安装它会破坏 attempt2/attempt3 的环境稳定性（§11-1 需要两轮一致），
  因此保留该失败为“参考树同源”。

### C2 覆盖子集回归（linux-gate）

- `pytest-p1-covered.linux.attempt1.xml`：487 passed / 0 failed / 0 error（sha `14d7e83a…`）；
  `check_pytest_baseline.py --platform linux` rc0（new failures=0）、`check_skips.py --platform linux` rc0（0 skip）。

### C3 全量零回归（nodeid + 失败指纹 + skip 集合差分）

- p1 全量 attempt2：`5150 tests / errors=0 / 2 failed / 5095 passed / 51 skipped + 2 xfailed`
  （junit sha `4383d929…`，snapshot `470b1d35…`）；attempt3：同计数，junit sha `de1fb3af…`，
  snapshot `5233219b…`；新鲜度（sha 不同、captured_at 更晚、snapshot_sha 不同）全部通过
  （`out/r6-attempt-fresh.txt`），meta↔log↔junit 绑定见 `out/r6-meta-bind.attempt{2,3}.txt`。
- 参考树 `bed3374c`：`5150 -> 5103 tests / errors=0 / 2 failed / 5048 passed / 51 skipped`
  （junit sha `03e8bf40…`，snapshot `0c26896d…`）；worktree tree `75839b91…`；harness 5 文件源=目标 sha
  （`out/r6-ref-harness.sha256`）；快照差异只含允许的 harness 文件（`out/r6-ref-bind.txt`：M parity.sh、
  M run_tests.sh、A collect_http.py；`workflow/linux-gate.sh` 在排除集内单独记 sha）。
- 差分（`out/r6-pytest-diff.{json,txt}`）：`p1_only=[]`、`fingerprint_mismatch=0`、`ref_only=[]`、
  attempt2/attempt3 失败集一致（stable=true）。归一规则：nodeid=classname::name；消息去 ANSI、
  hex 地址与 `id='…'` → `#`、路径 token 取 basename、数字 → `#`、空白折叠；原始消息摘录保留。
- skip 差分（`out/r6-skip-diff.{json,txt}`）：`p1_only_skips_attempt2=[]`、`p1_only_skips_attempt3=[]`、
  `p1_skip_stable=true`、`ref_only_skips=[]`；参考侧 53 skip 与 p1 两侧逐 nodeid 相同。
- common_nodeids 逐条 triage（2 条，均为参考树同源失败）：
  1. `tests.coordinator.render.test_tokenization_service::test_render_fallback_loads_local_tokenizer_lazily_without_conductor`
     —— 参考树文件 `.git/r7-ref/tests/coordinator/render/test_tokenization_service.py` 存在；两侧失败均为
     `ModuleNotFoundError: No module named 'transformers'`（diff.json `failures.reference/p1_attempt2/p1_attempt3` 摘录一致）。
  2. `tests.coordinator.scheduler.test_ensure_rust::test_failed_kv_conductor_cargo_does_not_abort_caller`
     —— 参考树文件 `.git/r7-ref/tests/coordinator/scheduler/test_ensure_rust.py` 存在；两侧失败均为
     `AssertionError: [WARNING] kv-conductor cargo build --release failed ... assert 1 == 0`。
  非执行方确认：见下节“非执行方 triage 确认”。
- **A12 全量 skip 记账未完成**（本轮按 §11-1 以差分替代）：不写“全量 pytest 已绿”，
  `parity/baseline/*pytest-baseline*` 与 `fixtures/skip-baseline.json` 零改动（A17 status/diff 均 rc0）；
  形式化 skip 分片列入 R2/plan-audit follow-up。

### C4 http 路由集（预期 / 实测 / 冻结 / 注册）

- expected（参考 worktree，`ROOT` 解析到 `bed3374c`）：`out/r6-parity-expected-ref.attempt1.json`
  sha `c444eb80…`（25 routes；source_head=bed3374c，snapshot `3f40e5b4…`）。
- actual #1（p1 树）：同 sha `c444eb80…`；`check_route_set.sh` rc0（`route sets identical (25 routes)`）。
- 注册（§11-4 批准）：`fixtures/http/routes-expected.json` sha `c444eb80…`；
  `record.py --write --dev --only-kinds http --register-only --phase p1` rc0，写 4 条语料。
  p1 shard `4cb0741d…` → `e01b34a8…`；MANIFEST 工作区 `15298805…`（git blob `e21cc02b…`）→ `a971de7f…`；
  **纯追加证明**（`out/r6-append-proof.txt`）：既有 3 条 `id/component/kind/path/sha256/provenance` 逐字段不变、
  新增 1 条 `kind=http`、`min_corpus.contract==3`、`allowlist.contract==[]`、p0 shard sha 不变、
  `git_commit==bed3374c`、`deps_lock.sha256` 与 `tests_files` 不变。
- 注册后：`record.py --check` 全量 rc0（10 entries / 2 shards / 0 missing / 0 drift）、`--kind http` rc0；
  `parity/baseline/manifest.sha256` 与 `fixtures-sha256.txt` 第 1 行同步，`sha256sum -c` 均 rc0。
- actual #2 与 check 同一次运行：`dump-only && --check` rc0，actual #2 sha 仍 `c444eb80…`
  （`out/r6-parity-actual-p1.attempt2.json`）。
- MANIFEST 的 `recorded_at/host/platform/python_version` 是**注册机（Windows）**身份，不是采集机身份；
  expected 字节来自 linux-gate 参考树。
- p21 follow-up：`git log --diff-filter=M -- fixtures/manifests/` 会命中本次提交；按 §11-4 只用本记录中的
  纯追加证明解释为“p1 自身新增语料”，p21 谓词细化（append-only vs 改写）交 R2/plan-audit，不在本轮改命令。
- 边界：p1 两端均为 Python 参考实现；**不宣称跨语言对拍**（Rust 路由面在 p15/p17）。

### C5 其余门禁与回滚

- contract default rc0（47 passed）；strict1 rc1（`RuntimeUnavailableError`）；strict0 rc0（47 passed，
  provenance coordinator.degraded=true、roles 四行齐备）；bogus role rc1（`RuntimeSwitchError`）。
- cargo：`role_adapter_contract` / `supervisor_contract` / `config_snapshot` / `dispatcher_contract` 均 rc0；
  `cargo test -p kv-conductor -p motor-conformance --locked` rc0。
- `scripts/rust_ci.sh`（linux-gate，venv 注入）rc0：含 workspace 形制、check/fmt/clippy/test、DAG、
  acceptance 25 反例、sync、wheel gate（319 members）。
- `acceptance_selftest.sh` rc0（25 反例全拒）；`assert_runtime_matrix.sh --expect python` rc0；
  `motor-run --component coordinator --role obs --print-entry` rc0。
- **执行面说明**：宿主 `python3` 为 WindowsApps 3.7.9 且无测试包，C5 的 pytest 类命令无法在 host 执行；
  本轮在 linux-gate 以逐命令 venv 注入运行同一条命令（§3.7 允许的执行面），provenance 文件取回宿主断言。
- **回滚**：worktree 内逆序 revert `ab880029`（C4 注册）→ `6f3eb23b`（p1 功能），两步 rc0、工作树干净；
  `REV_SHA=e8a897f3…`、`REV_TREE=21b0b0ef…`；covered 子集 `487 passed / new failures=0`（junit sha `2f66e622…`）、
  `cargo test -p kv-conductor -p motor-conformance --locked` rc0（140+21+6）。
  `source_head==REV_SHA`；`snapshot_tree==REV_TREE 去掉 operator 排除集后的树`（`c181a350…`，与重算的
  expected snapshot tree 相等）；字面 `REV_TREE` 与 `snapshot_tree` 的差异仅为 `D workflow/bootstrap/decision.md`
  ——该文件在 `workflow/` 排除集内、由 operator 门禁脚本按设计剔除。绑定见 `out/r6-rollback-bind.txt`。
- **rollback deviation**：`roadmap Phase 1 full-suite rc0 不可达；采用 p1 既有 covered 子集 + cargo 口径
  （reference tree 同源失败，不改测试期望）`。

### 非执行方 triage 确认

`workflow/exception/iter-6/adjudication-2.md`：`status: CONFIRMED`（rb-exception-adjudicator，非执行方；rounds=1，
reviewers=2，沿用 scope/risk）。两条 common_nodeids 均判定为参考树 `bed3374c` 同源失败、非 p1 回归；
该文件同时明确不确认 p1-b2/C4 注册/A12 全量 skip 记账/roadmap 全量 rc0 口径（分别由 adjudication-1 §3.5、
本记录与后续 follow-up 承担）。

### 停止点检查

adjudication-1 §3.8 的 14 条停止点均未命中：无新增失败/新 skip、参考 junit errors=0、两轮失败集与指纹一致、
dry-run/受保护集合正常、pre/post freeze 正常、run.sh 未变、注入 sha 与 probe 正常、`$REF` 身份成立、
expected/actual sha 全等、record/append/旁证全绿、C2/C5 与回滚 rc 符合预期、无越界修改。
