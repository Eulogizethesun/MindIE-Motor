# R86 p17 夹具分片 LF 与 MANIFEST sha 修正

decision_id: R86-P17-MANIFEST-LF
owner: p0（夹具登记面/harness），不新增 p17 产品批次
trigger: iteration 86 的 p17 `--final` 在 Linux 门禁机实测
`P17_STEP_RC manifest-history=1`：
`fixtures/manifests/p17.json sha256 dbdd2c37… != MANIFEST 143249a2…`。

## 1. 缺陷

- 提交树中的 `fixtures/manifests/p17.json` blob 是 **LF**（sha256 `dbdd2c37…`）；
- 但 `fixtures/MANIFEST.json` 的 `shards[]` 对该文件登记的是 **CRLF 工作区**的 sha
  `143249a2…`（Windows 写入时未按 A12 的 LF 规则落盘）。
- 因此 `record.py --check` 在 Windows 工作区“绿”，在 Linux 检出（LF）必红：
  这是典型的平台相关假绿，属于 PROMPT 第 2 类真缺陷。

## 2. 修复（只改登记与工作区字节，不改夹具语义）

- 将工作区 `fixtures/manifests/p17.json` 规范化为 LF，使其与已提交 blob 一致；
  JSON 内容逐字节语义不变（仅换行）。
- `fixtures/MANIFEST.json` 的 p17 分片 sha 改为 `dbdd2c37cc13635d8ffa4b6c654222c091c34e67a09e12e5e6cd81a0721b30ff`。
- `parity/baseline/manifest.sha256` 随 MANIFEST 字节更新为
  `bb7e97842fb99ecd36f630fe4dc2122df7a5f44cc4881bae365a5964c466d33c`。

校验：

- `python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json`
  → `0 missing / 0 drift (99 entries / 18 shards)`
- `check_manifest_append_only.py --at 18180b78 --path fixtures/manifests/p17.json`
  → `appended 2`
- `check_manifest_append_only.py --history --path fixtures/manifests/` → 18 shards rc0

## 3. 归属

- 该缺陷位于 p0 的夹具登记面（LF 规则与 MANIFEST 生成），不是 p17 新增产品行为；
  修复提交标 `[fix-up] p0`，**不进 p17 `commits[]`**，也不改变 p17 的三批交付。
- 它不改 `scripts/**` harness 文件，因此不触发 §p0 (v) 的新回滚段；p0 gate 仍以
  `2fa91d94` 为 `commits[-1]`，`_harness_changed()` 为假。
- p17 `--batch b`/`--final` 需在修复树上重跑（同一记录树），批 A 重放树不受影响
  （产品基线仍为 `e168f15c`）。
