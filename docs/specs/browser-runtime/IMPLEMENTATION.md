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

- 崩溃退避与 SPEC 一致：默认阶梯是 1、2、4 秒三次（`cargo test -p mien-core --lib runtime::admission` 的 `the_default_ladder_is_one_two_four_seconds`），第四次连续崩溃不再重启；teardown 失败时 `settle_stop` 在终态前返回错误，记录保持 `stopping` 并保留 pid/pgid。
- 日志在写入与读取两侧都脱敏，超限 `limit` 返回 422。

## Remaining Gaps

- **`VER-RUNTIME-002`**：取消、pre-resource 启动失败、post-resource 启动失败、就绪前退出、运行中意外退出与引擎重建耗尽的完整事件序列、非法转移拒绝、teardown 失败保留 `stopping`、终态无内核/代理残留以及控制面写回的行与快照一致均已断言。就绪前退出的 `crashed` 已经由启动错误路径落库（`persist_start_failure` 读取监督器终态）。仍缺一条：监视循环在运行中产生的 `crashed` 不落库——`RuntimeSupervisor` 只有内存事件缓冲，没有订阅者、回调或推送通道；`mien-server` 也没有消费运行时事件的泵（`event_log` 只接收内核安装与代理检查事件），`runtimes` 行只由启动/停止处理器与启动对账写入，因此该行停留在 `running`，直到停止或控制面重启对账。补齐它需要新增推送钩子或轮询清扫，属于本任务约束排除的后台机制。
- **`VER-RUNTIME-006`**：真实内核有头启动、CDP 可达、停止后窗口进程消失都有覆盖；未验证真实窗口出现，也未验证应用退出路径。
- **`VER-RUNTIME-012`**：控制面重启接管、可归属残留清理、外来进程不误杀有覆盖；缺 `starting`/`stopping` 中段强杀、PID 复用与「无法确认退出时保留端口与 `stopping`」的用例。
- **`VER-RUNTIME-018`**：`reduced_assurance` 真值表与 UI 证明条有测试；缺「只有进入 `running` 的事务更新 `last_known_isolation`」与「探针成功但 spawn/CDP 失败不改上次结论」的端到端断言。
- **`VER-RUNTIME-019`**：引擎崩溃后绑定保留、重建成功恢复、阶梯耗尽写 `failed` 有引擎层证据；运行时层「保留 `running` 与原端口、清理未完成保留 `stopping`、已终态不复活」的端到端断言缺失。

## Verification Status

Verification Status 使用 `pending|pass|fail|blocked`。本表的 `pass` 表示仓库内存在可运行命令、CI 实际跑过且通过，命令写在行内；其余保持 `pending` 并写明缺什么。发布门禁只接受 pass 或有效 waiver。

| VER | 状态 | 命令与 fixture |
| --- | --- | --- |
| `VER-RUNTIME-001` | `pass` | `cargo test -p mien-core --lib runtime::supervisor` 的 `child_environment_is_limited_to_the_documented_whitelist`（`Command::args` 按数组传递、`env_clear` 后按白名单注入，秘密与配置变量不外泄）；进程组与重复启停见 `cargo test -p mien-core --test slice_e2e`（需 `MIEN_KERNEL_BIN`）的 `slice_starts_stops_and_restarts`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-002` | `pending` | `cargo test -p mien-core --test reconcile` 的 `a_cancelled_start_settles_through_stopping_to_stopped`（`starting -> stopping -> stopped`）、`a_pre_resource_start_failure_settles_straight_to_failed`（`starting -> failed`）、`a_post_resource_start_failure_tears_down_through_stopping_to_failed`（`starting -> stopping -> failed`）、`a_readiness_exit_settles_through_stopping_to_crashed`（`starting -> stopping -> crashed`，退出码被记录）、`an_unexpected_kernel_exit_settles_through_stopping_to_crashed`（`running -> stopping -> crashed`）、`an_engine_failure_settles_through_stopping_to_failed`（`running -> stopping -> failed`）、`the_state_machine_rejects_every_undeclared_transition`（24 种非法组合全部拒绝，每条事件流逐对重放合法）；teardown 失败保留 `stopping` 见 `cargo test -p mien-core --lib runtime::supervisor` 的 `a_failing_teardown_keeps_the_record_stopping`（事件与 `runtime.json` 都停在 `stopping` 并保留 pid/pgid）；控制面写回的 `runtimes` 行与快照一致见 `cargo test -p mien-server --test runtime_state_db` 的 `a_successful_start_and_stop_keep_the_row_in_step_with_the_runtime` 与 `a_readiness_exit_is_persisted_as_crashed`（行落 `crashed`、退出码落库），终态映射见 `cargo test -p mien-server --lib profiles::tests::a_readiness_exit_is_persisted_as_crashed`。仍缺监视循环产生的 `crashed` 落库：监督器只有内存事件缓冲，没有订阅者或回调；控制面也没有消费运行时事件的泵，`runtimes` 行只在停止或启动对账时收敛。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-003` | `pass` | 同 id 重复启动返回既有快照、重复停止在 `stopped` 上为空操作见 `cargo test -p mien-core --test slice_e2e` 的 `slice_starts_stops_and_restarts`；API 层幂等见 `cargo test -p mien-server --test profiles_api` 的 `idempotent_start_does_not_start_twice_and_conflicts_on_a_different_body`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-004` | `pass` | `cargo test --manifest-path src-tauri/Cargo.toml --test host`（macOS 宿主）的 `a_changed_asset_digest_with_a_matching_binary_digest_still_starts`（只改 `asset_sha256` 而 `binary_sha256` 仍匹配时启动到 `running`）、`a_missing_kernel_file_is_kernel_not_found_without_residue`（`KERNEL_NOT_FOUND`）、`a_swapped_executable_is_a_checksum_mismatch_even_when_the_asset_digest_matches`（`KERNEL_CHECKSUM_MISMATCH`，发布资产摘要仍等于清单值）；两条失败路径都断言无子进程、无 `runtime.json` 租约、共享引擎未落地（因此无入站/路由/出站引用）、`runtimes` 无行。安装记录层见 `cargo test -p mien-core --lib kernel::installs` 的 `a_swapped_binary_is_refused` 与 `cargo test -p mien-core --lib runtime::probe` 的 `missing_kernel_has_stable_code_in_message`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-005` | `pass` | `cargo test -p mien-core --test admission` 与 `--lib runtime::admission`：`the_default_gate_admits_ten_and_refuses_the_eleventh`（超出返回 `RUNTIME_CONFLICT`）、`a_stopped_runtime_frees_its_slot`、`admission_rejects_beyond_the_limit_and_frees_on_drop`、`a_zero_limit_still_admits_one_runtime`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-006` | `pending` | 真实内核在 macOS 上有头启动、CDP 可达、停止后窗口进程消失（`cargo test -p mien-core --test runtime_integration`、`cargo test --manifest-path src-tauri/Cargo.toml` 的 `ui_payloads_drive_the_real_kernel_lifecycle`，均需 `MIEN_KERNEL_BIN`）；未验证真实窗口出现，也未验证应用退出路径。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-007` | `pass` | `cargo test -p mien-core --test container_contract` 锁定 `DISPLAY=:99`、`MIEN_SCREEN` 默认/自定义解析、Xvfb `-screen 0`、openbox 启动，以及 `fingerprint.window` → `--window-size` 与屏幕解耦；容器内真值由 `deploy/docker/verify-server.sh` 的 `display` 阶段与有头启动段断言 `xdpyinfo` 几何、openbox 进程、内核 `DISPLAY`/`XAUTHORITY` 与窗口参数，CI 的 `Docker + Xvfb` job 在默认与 `MIEN_SCREEN=1280x1024x24` 两种配置下运行；共享显示按部署披露：`cargo test -p mien-server --lib profiles::tests::a_shared_display_is_disclosed_and_a_desktop_is_not` 断言 `DISPLAY` 存在时档案与运行时 `limitations` 都带共享显示说明、桌面宿主不带，详情页渲染的正是这份 `limitations`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-008` | `pass` | `cargo test -p mien-server --test viewer`：`the_viewer_is_closed_until_a_base_url_is_configured`（默认关闭且未映射到公网）、`a_viewer_link_is_single_use_and_stored_only_as_a_hash`（一次性、只存哈希，第二次失败）；启用入口见 `--test settings_api` 的 `configuring_the_viewer_entry_turns_the_flag_on`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-009` | `pass` | `cargo test -p mien-core --lib runtime::supervisor` 的 `event_payload_marks_non_headful_as_reduced`、`pseudo_headful_without_the_ua_patch_is_rejected_before_spawn`（有头请求不会被静默改成无头）与 `cargo test -p mien-core --test mode_matrix` 的 `reduced_assurance_truth_table`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-010` | `pass` | `cargo test -p mien-core --test reconcile` 的 `bounded_restart_escalates_then_fails`（脚本内核：1s/2s/4s 三次递增退避，第四次崩溃不再重启并写 `failed`）与 `a_stable_run_resets_the_restart_ladder`（稳定运行后计数重置）；显式停止优先见 `explicit_stop_wins_over_pending_restart`（需 `MIEN_KERNEL_BIN`）；阶梯见 `cargo test -p mien-core --lib runtime::admission` 的 `the_default_ladder_is_one_two_four_seconds` 与 `reset_restores_the_full_window`；teardown 失败保持 `stopping` 与成功结算见 `cargo test -p mien-core --lib runtime::supervisor` 的 `a_failing_teardown_keeps_the_record_stopping`、`a_successful_teardown_settles_stopped_and_clears_the_process`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-011` | `pass` | `cargo test -p mien-core --test stop_teardown`：`a_cooperative_kernel_stops_gracefully_before_the_deadline`（优先正常退出，`forced=false`）与 `a_kernel_that_ignores_sigterm_is_force_killed_with_its_whole_group`（300ms 宽限后整组 `SIGKILL`，后台子进程一并终止）；`cargo test -p mien-core --lib proxy::engine` 的 `releasing_one_runtime_keeps_the_shared_engine_and_the_other_binding`（共享引擎继续运行）与 `release_removes_the_snapshot_tags_only`（只按快照 tag 删除路由/入站，不清表）；`cargo test -p mien-server --lib profiles::runtime_store` 的 `a_release_decrements_and_clears_once`（递减与清空同事务、重试不重复递减）、`a_terminal_row_is_cleared_but_never_decrements`（终态行不抬高 `ref_count`）、`a_missing_outbound_row_rolls_the_release_back`（计数不一致回滚并保留绑定）；`cargo test -p mien-server --test stop_teardown`（脚本内核忽略 `SIGTERM`，200ms 后强杀；断言四个 `proxy_*` 清空、`ref_count` 归零、`runtime.stopped` 审计带 `forced=true` 且重试不重复写）。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-012` | `pending` | `cargo test -p mien-core --test reconcile`（需 `MIEN_KERNEL_BIN`）覆盖控制面重启接管、可归属残留清理、外来进程不误杀；缺 `starting`/`stopping` 中段强杀、PID 复用与「无法确认退出时保留端口与 `stopping`」的用例。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-013` | `pass` | `cargo test -p mien-core --lib runtime::supervisor`：`automation_binds_cdp_to_loopback_explicitly`（`--remote-debugging-address=127.0.0.1` 显式写入，调用方给的 `0.0.0.0` 被剔除，地址标志只出现一次）、`a_launch_without_automation_has_no_debug_port`（未开自动化时没有任何 `--remote-debugging-` 标志）；回环可达见 `cargo test --manifest-path src-tauri/Cargo.toml` 的 `automation_api_exposes_a_reachable_cdp_port`；代理与直连的启动差异见 `cargo test -p mien-core --test slice_e2e`（需 `MIEN_KERNEL_BIN`）的 `slice_binds_a_proxy_and_releases_it` 与 `slice_starts_stops_and_restarts`。fixture 根 `fixtures/runtime/` |
| `VER-RUNTIME-014` | `pass` | 判定与门禁见 `cargo test -p mien-core --lib runtime::sandbox`（`a_none_manifest_is_refused_on_desktop`、`a_none_manifest_needs_the_explicit_server_switch`、`the_server_switch_without_a_containment_probe_is_refused`、`a_failing_containment_probe_refuses_the_launch`、`the_server_gate_admits_an_audited_unsandboxed_launch`、`an_unknown_mechanism_is_refused_on_desktop`、`seatbelt_is_confirmed_on_macos`、`a_linux_host_is_confirmed_or_refused_before_any_resource`，最后一条需 Linux 宿主）；Linux 启动前 `seccomp`/用户命名空间证据见 `cargo test -p mien-core --lib runtime::probe` 的 `the_linux_namespace_verdict_requires_seccomp_userns_and_a_working_probe`；顺序与零资源断言见 `cargo test -p mien-core --lib runtime::starter` 的 `a_sandbox_refusal_creates_no_proxy_resource_and_no_child`（门禁作为参数：桌面端、未开 `ALLOW_UNSANDBOXED` 的服务端，以及 Linux 上跨平台的 `seatbelt` 声明；`attach` 未调用、无运行时行、无准入槽、脚本内核未执行；macOS 能确认 seatbelt，打印跳过原因）与 `a_confirmed_sandbox_starts_with_isolation_enforced`（macOS，`isolation=enforced`）；服务端 `ALLOW_UNSANDBOXED` 门禁、包含性探针与审计见 `cargo test -p mien-server --lib state::tests` 的 `the_server_gate_needs_both_the_switch_and_the_containment_probe`、`the_explicit_switch_without_a_probe_still_refuses`，`cargo test -p mien-server --lib profiles::containment` 的 `a_shared_uid_deployment_is_never_contained`、`a_missing_protected_file_cannot_confirm_containment`，以及 `cargo test -p mien-server --lib profiles::routes` 的 `an_unsandboxed_start_writes_an_audit_row`；宿主无法确认钉住清单声明的机制时，HTTP 端到端见 `cargo test -p mien-server --test profiles_api` 的 `an_unconfirmable_sandbox_refuses_before_any_proxy_resource`（触发条件取自清单声明与平台规则，宿主可能确认该机制时打印跳过原因），`SANDBOX_UNAVAILABLE` 的 500 映射见同文件的 `a_sandbox_refusal_maps_to_500_sandbox_unavailable`。fixture 根 `fixtures/runtime/` |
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
