# p13 rollback extra：`680a8ef5`（iteration 64）

`git rev-list da202f74..6f7b9e78` 内、归属解析为 `None` 且只触及 `scripts/rust_ci.sh`
的提交：

- `680a8ef5` — `[fix-up] rust_ci: run progress schema and acceptance --audit`

它只改门禁脚本、不触产品路径（`crates/`、`fixtures/`、`capabilities/`、`parity/`、
`tests/`、`build.sh`、`setup.py`、`motor/**`），按 §Phases R38-12 的 `scripts/**`
准入登记进 p13 `rollback_extra_commits[]`：不进 `commits[]`、不进回滚、不改变批数。
