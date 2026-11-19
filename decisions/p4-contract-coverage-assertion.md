# p4 契约腿 6 主题覆盖断言的等价实现（iteration 30）

- 日期：2026-11-16
- 触发：PLAN §p4 细节（第 27 轮）给出的单行断言在真实 junit 上把模块名折叠，见下。

## 事实

PLAN §p4 细节 的断言（R27-10）为：

```
Counter(tc.get("classname","").rsplit(".",1)[0] ...)
```

`tests/contract/common/` 的用例都是模块级函数，pytest 写入的 `classname` 恰为模块路径
（如 `tests.contract.common.test_p4_http_contract`）。`rsplit(".", 1)[0]` 把模块名截掉，
所有 15 条 testcase 折叠成同一个键 `tests.contract.common`，于是
`len(c) >= 6` 恒假：`out/r30-p4-closure.attempt1.log` 打印 `{'tests.contract.common': 15}`。

## 采用的等价断言

PLAN 同段落的自然语言要求是“junit 中 `tests.contract.common` 下 ≥6 个模块、每模块 ≥1 testcase”。
执行时按该语义取**不同 `classname`（模块）**计数：

```
Counter(tc.get("classname","") for ... if "tests.contract.common" in classname)
```

在 `out/p4-contract.xml` 上实测 `len(c)==6`、`min(c.values())>=1`，与 6 个交付文件一一对应。
该断言严格强于“总数 ≥6”，且不改变 junit/meta/超集 covered 的其余条件。

## 影响与留痕

- 只影响 p4 contract leg 的覆盖断言；未改 junit、meta、baseline、测试期望值或产品代码。
- roadmap §Phase 4 的对应行只引用 PLAN §p4 细节，不复制该单行。
- 后续 plan-audit 可把 PLAN §p4 细节的单行改成上述形态；在此之前本文件是该等价实现的依据。
