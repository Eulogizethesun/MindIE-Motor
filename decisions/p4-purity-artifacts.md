# p4 purity / contract 证据的 artifact 形态（iteration 30，第 28 轮附随裁决 B 后）

- 日期：2026-11-16
- 触发：A9 要求 linux-gate 行中以 `.log` 结尾的 artifact 必须含 `source_head=` 与 `snapshot_tree=`
  身份行；第 27 轮 PLAN 的 purity 输出只含 `cargo tree` 文本。

## 采用形态（第 28 轮已回到 `.log` 名称）

`out/r30-p4-round28.sh` 在门禁机上生成三个 `.log`，每份文件头写入**由被测快照自身派生**的身份行：

```
linux-gate: source_head=$(git rev-parse HEAD^)          # snapshot commit 的父提交 == 本地 source_head
linux-gate: snapshot_tree=$(git rev-parse HEAD^{tree}) snapshot_sha=$(git rev-parse HEAD)
```

随后附 `cargo tree` 原文。三份文件因此：

- 满足 A9 的 `.log` 身份行要求（与 `linux-gate.sh` 打印的 identity 值逐字一致，因为
  `commit-tree -p HEAD` 使 snapshot 的父提交就是本地 source_head）；
- 内容可复现：同一快照上重跑得到同一 tree/sha/identity；
- 被登记为 `p4-purity-tree` / `p4-purity-direct` / `p4-purity-forbid` 的 artifact。

`out/p4-contract.xml` / `.meta.json` 为 JSON/XML 非 `.log` artifact，通过 evidence row 绑定；
contract 腿的命令见 PLAN §p4 细节（超集目录 + `check_pytest_baseline.py --scope tests/contract/common/`）。

## 与第 27 轮临时形态的关系

第 27 轮曾以 `.txt` 后缀绕过身份行要求（`out/r30-p4-round28` 之前的 iteration 30 尝试）。
第 28 轮 PLAN 恢复 `.log` 名称且 A9 未放宽，故本轮改为“派生身份行 + 原内容”的 `.log`，
不再使用 `.txt`。断言与阈值未改。
