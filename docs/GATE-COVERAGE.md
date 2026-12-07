# 门禁映射进度

> 本文件由 `scripts/release/gate-coverage.mjs` 生成，请勿手改。
> CI 用 `bun scripts/release/gate-coverage.mjs --check` 比对，文档与映射不一致即失败。

它只回答一件事：**每个门禁 ID 有没有指向测试**。它不声称任何一条通过 ——
通过与否取决于测试是否在这台机器上真跑过，由 `scripts/release/evidence-from-tests.mjs`
绑定 `source_sha` 后写入 `release-gate.json`。

## 总量

| 项 | 值 |
| --- | --- |
| 门禁 ID 总数 | 166 |
| 已映射到测试 | 166 |
| 尚未映射 | 0 |

非门禁 ID（可记录但不参与门禁）：`PERF-006`、`PROXY-007`、`PROXY-030`、`PKG-007`。

## 按族

| 族 | ID 数 | 已映射 | 未映射 |
| --- | --- | --- | --- |
| `FP-*` | 13 | 13 | 0 |
| `KERNEL-*` | 10 | 10 | 0 |
| `ENGINE-*` | 9 | 9 | 0 |
| `PROXY-*` | 28 | 28 | 0 |
| `EXPORT-*` | 6 | 6 | 0 |
| `UI-*` | 22 | 22 | 0 |
| `RT-*` | 26 | 26 | 0 |
| `API-*` | 20 | 20 | 0 |
| `SEC-*` | 9 | 9 | 0 |
| `PRD-ACC-*` | 10 | 10 | 0 |
| `PKG-*` | 8 | 8 | 0 |
| `PERF-*` | 5 | 5 | 0 |

## 尚无任何映射的族

无：每个族的至少一条已有测试指向。

## 如何补一条

1. 在 `docs/release/id-map.json` 给该 ID 加上测试名（测试名要能被
   `evidence-from-tests.mjs` 从运行输出里认出来）。
2. 重跑 `bun scripts/release/gate-coverage.mjs` 更新本文件。
3. 不要为了让数字好看把 ID 指向只覆盖一行的部分行为的测试 —— 撤回映射比错误映射便宜。
