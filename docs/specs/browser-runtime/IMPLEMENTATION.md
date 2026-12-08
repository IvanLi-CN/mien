# 浏览器运行时与显示环境实现状态

> 当前有效规范以 `./SPEC.md` 为准；本文件记录实现覆盖、交付状态与 rollout 事实。

## Current Status

- Implementation: 已实现 macOS 有头与无头切片：状态机、进程组、白名单环境、日志（JSONL + 脱敏 + 轮转 + 有界尾部）、准入上限、崩溃退避、控制面重启对账、关闭与停机、查看器、`/healthz` 与 `/readyz`。
- Lifecycle: active
- Catalog note: 运行时状态落库（`runtimes` 表），`isolation`/`last_known_isolation` 与控制面响应可观察。Docker 有头显示由 `deploy/docker/entrypoint.sh` 的共享 Xvfb（`DISPLAY=:99`，几何由 `MIEN_SCREEN` 决定）与 openbox 提供。

## Implementation Coverage

- Requirement coverage: `REQ-RUNTIME-001` 至 `REQ-RUNTIME-021` 由 `crates/mien-core/src/runtime/*`、`mien-core` 的运行时集成测试与 `mien-server` 的 `shutdown_stop`/`boot_reconcile`/`logs_api` 覆盖。
- Verification commands: `cargo test -p mien-core`、`cargo test -p mien-server`、`cargo test --manifest-path src-tauri/Cargo.toml`；需真实内核的用例由 CI 的 `kernel tests` job 提供 `MIEN_KERNEL_BIN`。
- Rollout facts: 默认不重启；开启后有界阶梯。`window_close` 用例用脚本内核，不需要真实 Chromium。

## Coverage / rollout summary

- 一处与 SPEC 的实质冲突：SPEC 写「最多 3 次递增退避」，实现是四次（1、2、4、8 秒，见 `cargo test -p mien-core --lib runtime::admission` 的 `the_default_ladder_is_one_two_four_eight_seconds`）。两者必须有一处改，见 `VER-RUNTIME-010`。
- 日志在写入与读取两侧都脱敏，超限 `limit` 返回 422。

## Remaining Gaps

- **`VER-RUNTIME-002`**：启动/停止/崩溃/对账有覆盖，但取消、就绪前退出、pre-resource 与 post-resource `failed` 的完整事件序列没有断言。
- **`VER-RUNTIME-004`**：`KERNEL_NOT_FOUND` 与摘要不符都有测试；缺「只改发布资产摘要而 `binary_sha256` 仍匹配时启动成功」这条反向用例，也没有「两种失败都没有子进程、入站、路由或出站引用残留」的运行时级断言。
- **`VER-RUNTIME-006`**：真实内核有头启动、CDP 可达、停止后窗口进程消失都有覆盖；未验证真实窗口出现，也未验证应用退出路径。
- **`VER-RUNTIME-007`**：共享 Xvfb、`MIEN_SCREEN` 的默认与自定义几何、openbox 运行、内核窗口取自 `fingerprint.window` 都有静态与容器内断言；SPEC 要求的 `screen.*` 共享显示值在 `docs/ARCHITECTURE.md` 与 `docs/contracts/openapi.yaml` 中没有契约字段，UI 也没有可键控的共享显示披露（`DeploymentSettings.host_kind` 只区分 `server`/`desktop`，不描述显示），所以仍为 `pending`。
- **`VER-RUNTIME-010`**：崩溃经 `stopping` 写 `crashed`、默认不重启、阶梯耗尽写 `failed`、显式停止优先均有证据；但阶梯是四次而非 SPEC 写的「最多 3 次」，「稳定运行后计数重置」没有用例，teardown 失败保留 `stopping` 也无断言。
- **`VER-RUNTIME-011`**：停止优先优雅退出、超时后整组终止有 `stop_process`；入站/规则按 `ruleTag` 删除只在代理侧，`proxy_*` 同事务清空未实现，审计事件与 `ref_count` 不漂移均无断言。
- **`VER-RUNTIME-012`**：控制面重启接管、可归属残留清理、外来进程不误杀有覆盖；缺 `starting`/`stopping` 中段强杀、PID 复用与「无法确认退出时保留端口与 `stopping`」的用例。
- **`VER-RUNTIME-014`**：macOS 有 `probe_macos_sandbox` 且先于 spawn；服务端 `ALLOW_UNSANDBOXED`、Linux 命名空间启动前校验与「未创建出站/入站/规则」的顺序断言都未实现。
- **`VER-RUNTIME-018`**：`reduced_assurance` 真值表与 UI 证明条有测试；缺「只有进入 `running` 的事务更新 `last_known_isolation`」与「探针成功但 spawn/CDP 失败不改上次结论」的端到端断言。
- **`VER-RUNTIME-019`**：引擎崩溃后绑定保留、重建成功恢复、阶梯耗尽写 `failed` 有引擎层证据；运行时层「保留 `running` 与原端口、清理未完成保留 `stopping`、已终态不复活」的端到端断言缺失。

## Verification Status

Verification Status 使用 `pending|pass|fail|blocked`。本表的 `pass` 表示仓库内存在可运行命令、CI 实际跑过且通过，命令写在行内；其余保持 `pending` 并写明缺什么。发布门禁只接受 pass 或有效 waiver。

| VER | 状态 | 命令与 fixture |
| --- | --- | --- |
| `VER-RUNTIME-001` | `pass` | `cargo test -p mien-core --lib runtime::supervisor` 的 `child_environment_is_limited_to_the_documented_whitelist`（`Command::args` 按数组传递、`env_clear` 后按白名单注入，秘密与配置变量不外泄）；进程组与重复启停见 `cargo test -p mien-core --test slice_e2e`（需 `MIEN_KERNEL_BIN`）的 `slice_starts_stops_and_restarts`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-002` | `pending` | `cargo test -p mien-core --test runtime_integration --test reconcile`（需 `MIEN_KERNEL_BIN`）覆盖启动/停止/崩溃/控制面重启；缺取消、就绪前退出、pre-resource 与 post-resource `failed` 的完整事件序列断言。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-003` | `pass` | 同 id 重复启动返回既有快照、重复停止在 `stopped` 上为空操作见 `cargo test -p mien-core --test slice_e2e` 的 `slice_starts_stops_and_restarts`；API 层幂等见 `cargo test -p mien-server --test profiles_api` 的 `idempotent_start_does_not_start_twice_and_conflicts_on_a_different_body`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-004` | `pending` | `KERNEL_NOT_FOUND` 有单测与 IPC 测试（`cargo test -p mien-core --lib runtime::probe` 的 `missing_kernel_has_stable_code_in_message`、`cargo test --manifest-path src-tauri/Cargo.toml` 的 `runtime_start_with_a_missing_kernel_bin_fails_closed`）；`KERNEL_CHECKSUM_MISMATCH` 见 `cargo test -p mien-core --lib kernel::installs` 的 `an_unregistered_kernel_is_refused`、`an_install_without_a_binary_digest_is_refused`、`a_swapped_binary_is_refused`。缺「只改资产摘要仍启动成功」的反向用例与「失败无子进程/入站/路由/出站残留」的运行时级断言。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-005` | `pass` | `cargo test -p mien-core --test admission` 与 `--lib runtime::admission`：`the_default_gate_admits_ten_and_refuses_the_eleventh`（超出返回 `RUNTIME_CONFLICT`）、`a_stopped_runtime_frees_its_slot`、`admission_rejects_beyond_the_limit_and_frees_on_drop`、`a_zero_limit_still_admits_one_runtime`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-006` | `pending` | 真实内核在 macOS 上有头启动、CDP 可达、停止后窗口进程消失（`cargo test -p mien-core --test runtime_integration`、`cargo test --manifest-path src-tauri/Cargo.toml` 的 `ui_payloads_drive_the_real_kernel_lifecycle`，均需 `MIEN_KERNEL_BIN`）；未验证真实窗口出现，也未验证应用退出路径。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-007` | `pending` | `cargo test -p mien-core --test container_contract` 锁定 `DISPLAY=:99`、`MIEN_SCREEN` 默认/自定义解析、Xvfb `-screen 0`、openbox 启动，以及 `fingerprint.window` → `--window-size` 与屏幕解耦；容器内真值由 `deploy/docker/verify-server.sh` 的 `display` 阶段和有头启动段断言 `xdpyinfo` 几何、openbox 进程、内核 `DISPLAY`/`XAUTHORITY` 与窗口参数，CI `Docker + Xvfb` job 在默认与 `MIEN_SCREEN=1280x1024x24` 两种配置下运行。缺 `screen.*` 契约字段与 UI 的共享显示披露。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-008` | `pass` | `cargo test -p mien-server --test viewer`：`the_viewer_is_closed_until_a_base_url_is_configured`（默认关闭且未映射到公网）、`a_viewer_link_is_single_use_and_stored_only_as_a_hash`（一次性、只存哈希，第二次失败）；启用入口见 `--test settings_api` 的 `configuring_the_viewer_entry_turns_the_flag_on`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-009` | `pass` | `cargo test -p mien-core --lib runtime::supervisor` 的 `event_payload_marks_non_headful_as_reduced`、`pseudo_headful_without_the_ua_patch_is_rejected_before_spawn`（有头请求不会被静默改成无头）与 `cargo test -p mien-core --test mode_matrix` 的 `reduced_assurance_truth_table`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-010` | `pending` | 崩溃经 `stopping` 写 `crashed`、默认不重启、阶梯耗尽写 `failed`、显式停止优先均有证据（`cargo test -p mien-core --test reconcile` 需 `MIEN_KERNEL_BIN`；`--lib runtime::admission` 的 `the_default_ladder_is_one_two_four_eight_seconds` 与 `reset_restores_the_full_window`）。**阶梯是四次，SPEC 写的是最多 3 次**，且「稳定运行后计数重置」与 teardown 失败保留 `stopping` 没有断言。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-011` | `pending` | 停止优先优雅退出、超时后整组终止有 `stop_process`；入站/规则按 `ruleTag` 删除只在代理侧，`proxy_*` 同事务清空未实现，审计事件与 `ref_count` 不漂移均无断言。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-012` | `pending` | `cargo test -p mien-core --test reconcile`（需 `MIEN_KERNEL_BIN`）覆盖控制面重启接管、可归属残留清理、外来进程不误杀；缺 `starting`/`stopping` 中段强杀、PID 复用与「无法确认退出时保留端口与 `stopping`」的用例。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-013` | `pass` | `cargo test -p mien-core --lib runtime::supervisor`：`automation_binds_cdp_to_loopback_explicitly`（`--remote-debugging-address=127.0.0.1` 显式写入，调用方给的 `0.0.0.0` 被剔除，地址标志只出现一次）、`a_launch_without_automation_has_no_debug_port`（未开自动化时没有任何 `--remote-debugging-` 标志）；回环可达见 `cargo test --manifest-path src-tauri/Cargo.toml` 的 `automation_api_exposes_a_reachable_cdp_port`；代理与直连的启动差异见 `cargo test -p mien-core --test slice_e2e`（需 `MIEN_KERNEL_BIN`）的 `slice_binds_a_proxy_and_releases_it` 与 `slice_starts_stops_and_restarts`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-014` | `pending` | macOS 有 `probe_macos_sandbox` 且先于 spawn（`--lib runtime::probe`）；服务端 `ALLOW_UNSANDBOXED`、Linux 命名空间启动前校验与「未创建出站/入站/规则」的顺序断言都未实现。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-015` | `pass` | `cargo test -p mien-core --lib runtime::logs`：`redacts_secrets_and_urls`、`tail_is_bounded`、`rotation_caps_the_file_and_keeps_one_previous`、`the_structured_prefix_survives_rotation`；端点侧见 `cargo test -p mien-server --test logs_api` 的 `retained_logs_are_returned_newest_last_and_bounded`、`a_limit_outside_the_range_is_422`、`credentials_and_urls_never_reach_the_client`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-016` | `pass` | `cargo test -p mien-server --test http`：`healthz_is_200_without_any_dependency`、`healthz_stays_200_after_the_database_file_disappears`、`readyz_is_503_when_the_database_file_is_gone`、`readyz_is_503_without_an_open_database_but_reports_kernel_state`、`readyz_is_200_when_database_and_kernel_are_available`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-017` | `pass` | `cargo test -p mien-core --test mode_matrix`：`pseudo_headful_is_refused_without_the_ua_patch_capability`（未声明时拒绝且不静默降级）、`reduced_assurance_truth_table`；UI 侧的降低保证展示见 `bun run test`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-018` | `pending` | `reduced_assurance` 真值表与 UI 证明条有测试（`cargo test -p mien-core --test mode_matrix`、`cargo test -p mien-server --test profiles_api` 的 `reduced_assurance_truth_table_holds_for_profile_payloads`）；缺「只有进入 `running` 的事务更新 `last_known_isolation`」与「探针成功但 spawn/CDP 失败不改上次结论」的端到端断言。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-019` | `pending` | 引擎崩溃后绑定保留、重建成功恢复、阶梯耗尽写 `failed` 有引擎层证据（`cargo test -p mien-core --lib proxy::engine` 的 `crash_fails_closed_and_keeps_bindings_for_replay`、`rebuild_window_is_bounded`）；运行时层「保留 `running` 与原端口、清理未完成保留 `stopping`、已终态不复活」的端到端断言缺失。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-020` | `pass` | `cargo test -p mien-core --lib runtime::supervisor` 的 `every_launch_blocks_the_host_keychain`：每次启动都注入 `--use-mock-keychain` 与 `--password-store=basic`，缺失时启动被拒绝且错误码稳定。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-021` | `pass` | `cargo test -p mien-core --test window_close`（脚本内核，无需真实 Chromium）：`exit 0` 落到 `stopped`、`exit_code=Some(0)`、只出现一次 `runtime.starting`、无新进程；关闭最后一个窗口同样落到 `stopped`。fixture 根 `fixtures/runtime/` |

## Related Changes

- None

## References

- [`./SPEC.md`](./SPEC.md)
- [`./HISTORY.md`](./HISTORY.md)
- [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)
- [`../../SECURITY.md`](../../SECURITY.md)
