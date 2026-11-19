# r98：`memcache_meta_service.py` 的 A17 处置（第三方载荷豁免）

decision_id: R98-P20-MEMCACHE-A17
owner: p20
触发: 第 98 轮 plan-audit（`workflow/plan-audit/PLAN_UPDATE.md`）指出
`fixtures/a17-exempt-path-set.txt` 把 `memcache_meta_service.py` 记为
`a17-exempt`，而 `capabilities/python-exempt.txt` 为 0 条目、矩阵无登记；
PLAN §p20 细节要求二选一。

## 事实

- `examples/deployer/startup/roles/kv_store_backends/memcache/memcache_meta_service.py`
  是 71 行 env 适配层：读取 `POD_IP`/`MMC_CONFIG_STORE_URL`/`MMC_METRICS_URL`/
  `KV_CACHE_STORE_PORT`，构造 `MetaConfig` 后调用 **第三方**
  `memcache_hybrid.MetaService.setup/main`。真正的载荷是 `memcache_hybrid`
  （镜像内三方包），不是 Motor 自有实现。
- 启动点两处（均以 `kv_store_backend=memcache` 为触发）：
  - `examples/deployer/startup/roles/kv_store_backends/memcache/memcache.sh`
  - `examples/deployer/startup/roles/all_combine_in_single_container.sh` 的
    `memcache)` 分支。
- `motor` 包内无该 payload 副本（A17 允许）。

## 裁决（选项 i：按 A17 登记为第三方载荷）

1. `capabilities/python-exempt.txt` 登记两条精确 argv（两个启动点，逐 token：
   `["python3", "$MEMCACHE_HOME/kv_store_backends.memcache.memcache_meta_service.py"]`
   与 `["python3", "$CONFIGMAP_PATH/kv_store_backends.memcache.memcache_meta_service.py"]`）。
2. `capabilities/capability-matrix.md` 的 Runtime exemptions 表登记能力名、
   触发配置（`kv_store_backend=memcache`）、argv、fail-closed 证明、owner、
   移除条件与本 decision。
3. **fail-closed 证明**：两个启动点在 import payload 之前检查
   `MOTOR_A17_EXEMPT_DISABLE=1`，命中即 `exit 1` 并打印
   `A17_EXEMPT_DISABLED ...`；置位后 memcache 后端不可启动（显式失败，
   不静默降级）。
4. `fixtures/a17-exempt-path-set.txt` 的处置列保持 `a17-exempt`（三列不变），
   p20 gate 的 `P20_A17_EXEMPT_VALID` 机检：每行必须在 registry 与矩阵命中
   同名条目、带可解析 decision，且不得位于 `motor/` 包内。

## 移除条件

memcache 后端退出受支持的 KV store 集合时（p22 决策面），删除两个 argv
条目、矩阵行、启动点 guard 与该 `.py`；p22 的删除集合 =
`cut -d'|' -f1 fixtures/a17-exempt-path-set.txt | sort -u` 已排除该路径。

## 理由（为何不选 ii）

`memcache_hybrid` 无 Rust 等价物；在没有第三方 protocol 实现的前提下把它
Rust 化会重新实现三方协议。`p22-delete` 会让默认 KV 后端（memcache）在
p21/p22 失去 meta service。第三方载荷豁免是 A17 为这类情形保留的形态。
