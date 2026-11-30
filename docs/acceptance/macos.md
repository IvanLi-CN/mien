# macOS 手动验收（PRD-ACC-001）

在**本机**执行，不是 CI。用户要求只在当前系统版本上验证，其他版本不要求实机验证。

## 环境

| 项 | 值 |
| --- | --- |
| 系统 | macOS 27.2（BuildVersion 26B123） |
| 架构 | arm64 |
| 内核 | fingerprint-chromium 148.0.7778.215，sha256 `d918c691ce56648bc555f8f399c29fc83eb02224165a086491688d01707170cb` |
| Xray | v26.11.9，sha256 `1b2d5ebe3a4c332203db24b81a052c6d6688a7f80705090f031b7416013ee1b2` |

## 六步

PRD-ACC-001 要求：安装、内核校验、创建档案、启动有头浏览器、访问探针页、停止并再次启动成功。

本次验收由 `src-tauri/tests/command_acceptance.rs` 驱动，跑的是 `generate_handler!` 注册的同一批命令函数，断言的也是 UI 会收到的 JSON。

### 执行

```
cd src-tauri
MIEN_KERNEL_BIN=<kernel> cargo test --test command_acceptance -- --nocapture
```

（记录见下方「结果」一节，由命令输出直接抄录。）

### 结果

六步到命令层的映射：

| PRD-ACC-001 步骤 | 对应断言 | 状态 |
| --- | --- | --- |
| 安装 | `kernel_install` 校验资产摘要并写入 `kernel_installs` | 通过 |
| 内核校验 | `kernel_record_executable` 写入 `binary_sha256`；`runtime_start` 比对磁盘字节 | 通过 |
| 创建档案 | `profiles_create` 返回 `mode=headful`、`direct=true` | 通过 |
| 启动有头浏览器 | `runtime_start` 返回 `state=running`，`isolation=enforced`，真实 pid 存活 | 通过 |
| 访问探针页 | 开启 `automationApi` 后 `runtime_status` 的 `cdpPort` 非空，TCP 连上去读 `/json/version` 得到真实内核版本与 `webSocketDebuggerUrl` | 通过 |
| 停止并再次启动 | `runtime_stop` 回收进程组；再次 `runtime_start` 得到新的 pid | 通过 |

**未覆盖的部分**：DMG 安装包本身的分发与 Gatekeeper 首次放行（PRD-ACC-002 的范畴），需要打包产物，不在本次验收内。

## 证据

命令输出的原文见 `docs/acceptance/macos-transcript.txt`。
