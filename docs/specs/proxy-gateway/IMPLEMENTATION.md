# 正向代理协议与网络泄漏防护实现状态

> 当前有效规范以 `./SPEC.md` 为准；本文件记录实现覆盖、交付状态与 rollout 事实。

## Current Status

- Implementation: 已实现。共享 Xray 引擎、按档案入站与 `ruleTag` 规则、按 key 共享出站与引用计数、回环管理 API、凭据密文存储与脱敏视图、五种协议的端到端连通、分享链接解析、代理检查、远程 DNS、失败关闭、非代理 UDP 的高级确认与审计、直连档案的服务端开关。
- Lifecycle: active
- Catalog note: Tier A（VLESS/VMess/Shadowsocks/Trojan）已进 CI 的 `proxy e2e` job；HTTP 认证代理的正路径也已接通。TUIC 按清单拒绝。

## Implementation Coverage

- Requirement coverage: `REQ-PROXY-001` 至 `REQ-PROXY-025` 由 `crates/mien-core/src/proxy/*`、`crates/mien-core/src/network/*` 与控制面 `/api/v1/proxies` 覆盖。
- Verification commands: `cargo test -p mien-core --test proxy_e2e`（需 `MIEN_XRAY_BIN`，CI 的 `proxy e2e` job 提供）、`cargo test -p mien-server --test proxies_api`、`cargo test -p mien-core --test network_canary`（需 `MIEN_KERNEL_BIN`）。
- Rollout facts: 引擎管理 API 只绑定回环。凭据以 AEAD 密文存库，视图只回脱敏字段与 `credential_fields`。

## Coverage / rollout summary

- SOCKS5 客户端配置在 v26.11.9 是空消息，地址与凭据无处安放，因此 `proxy::api` 明确拒绝 `socks` 而不是静默降级；`PROXY-001` 因此只按 Tier A 映射。
- IPv6 与 DoH 的实测结论：pinned 148 没有 IPv6 阻断开关，直连有头下 IPv6 走真实出口。代理档案的 IPv6 阻断由启动路径承担：每档案回环 HTTP 入站是唯一出站路径、共享引擎默认出站为 `block`、WebRTC 使用 `disable_non_proxied_udp`；清单声明 `unsupported` 时代理启动返回 `KERNEL_UNSUPPORTED`，直连档案不声称代理级 IPv6 失败关闭（见 `VER-PROXY-011`）。

## Remaining Gaps

- **`VER-PROXY-011`**：代理启动路径已阻止 IPv6 直连并拒绝 `unsupported` 清单；缺「在启用 IPv6 的容器中访问 IPv6-only 目标并抓取直连尝试」的端到端用例。
- **`VER-PROXY-017`**：回环管理 API 与非回环拒绝有测试；缺「运行时结束后入站端口关闭」与容器内外沙箱模式的探测结论。
- **`VER-PROXY-022`**：失败关闭、原端口有界重建、`stopping`→`failed`、清理未完成保留非终态、已终态不复活与无直连回退都有断言；缺生产接线「检测共享引擎进程退出 → `GatewayAttach::recover`」，`crash()` 取不到 `SharedEngine` 持有的进程，`proxy.engine.failed`/`proxy.engine.rebuilt` 事件也未发布。
- **`VER-PROXY-023`**：对账分类有覆盖；缺「控制面崩溃后接管清除遗留 `chk:` 入站/规则/出站并保留有效 `rt:` 资源」的注入用例。

## Verification Status

Verification Status 使用 `pending|pass|fail|blocked`。本表的 `pass` 表示仓库内存在可运行命令、CI 实际跑过且通过，命令写在行内；其余保持 `pending` 并写明缺什么。发布门禁只接受 pass 或受 waiver 的例外。

| VER | 状态 | 命令与 fixture |
| --- | --- | --- |
| `VER-PROXY-001` | `pass` | `cargo test -p mien-core --test proxy_e2e`（需 `MIEN_XRAY_BIN`）：`vless_traffic_traverses_shared_engine`、`vmess_traffic_traverses_shared_engine`、`shadowsocks_traffic_traverses_shared_engine`、`trojan_traffic_traverses_shared_engine`、`http_auth_traffic_traverses_shared_engine`；TUIC 被拒绝见 `--lib proxy::keys` 的 `tuic_has_stable_rejection`，未声明协议走目录错误码见 `--lib proxy::api` 的 `declared_protocols_use_catalogue_codes`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-002` | `pass` | `cargo test -p mien-core --lib proxy::api`：`vmess_encodes_account_with_auto_security`、`shadowsocks_encodes_mapped_cipher`、`trojan_encodes_password`、`unknown_cipher_is_config_invalid`、`missing_credentials_report_stable_messages`；`cargo test -p mien-server --test proxies_api` 的 `crud_round_trip_returns_only_redacted_views`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-003` | `pass` | `cargo test -p mien-core --lib proxy::engine` 的 `one_engine_isolates_runtimes_and_shares_the_same_key_outbound`（三个档案独立入站/端口/规则、相同 key 共享出站、停止只释放自己的资源且归零才删出站）；`cargo test -p mien-core --lib runtime::starter` 的 `a_sandbox_refusal_creates_no_proxy_resource_and_no_child`（`SANDBOX_UNAVAILABLE` 时 `attach` 未被调用、无入站/出站/规则、无运行时记录与子进程）；`cargo test -p mien-core --test proxy_e2e`（需 `MIEN_XRAY_BIN`）的 `one_engine_serves_isolated_runtimes_and_shares_the_same_key_outbound`（按引擎私有配置目录数进程，全宿主只有一个 Xray 进程）。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-004` | `pass` | 安装阶段：`cargo test -p mien-core --lib proxy::installs` 的 `install_rejects_a_release_asset_that_does_not_match_the_manifest`（清单 `sha256` 与 `asset_sha256` 不符 → `PROXY_ENGINE_CHECKSUM_MISMATCH` 且不写安装行）与 `a_manifest_without_a_release_digest_is_refused`；运行时：同组 `a_matching_install_records_and_verifies_the_executable`、`a_missing_executable_reports_not_found_at_runtime`（缺失 → `PROXY_ENGINE_NOT_FOUND`）、`a_tampered_unpacked_executable_reports_a_checksum_mismatch`（解包后文件被篡改）、`a_mismatched_binary_digest_in_the_install_record_is_caught_at_runtime`（记录里的 `binary_sha256` 被换）与 `runtime_verification_reads_only_the_binary_digest`（运行时忽略 `asset_sha256`）；每条失败路径都断言无入站、出站或规则残留。底层摘要判定另见 `--lib proxy::gateway` 的 `a_missing_engine_binary_reports_not_found`、`a_swapped_engine_binary_reports_a_checksum_mismatch`、`a_matching_digest_is_accepted`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-005` | `pass` | `cargo test -p mien-core --lib proxy::gateway`：`allocated_config_is_fixed_loopback`（每档案一个回环 HTTP 入站）、`bootstrap_is_loopback_block_first_and_ephemeral_request`（默认出站为 block）、`tags_and_proxy_arg`（带稳定 `ruleTag` 的路由规则）；`--lib proxy::engine` 的 `the_engine_argv_is_only_the_config_path`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-006` | `pass` | `cargo test -p mien-core --lib proxy::api` 的 `loopback_only`、`--lib proxy::keys` 的 `credentials_never_serialize`、`cargo test -p mien-core --test proxy_storage` 的 `credentials_never_appear_in_database_bytes`、`cargo test -p mien-server --test proxies_api` 的 `crud_round_trip_returns_only_redacted_views`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-007` | `pass` | `cargo test -p mien-core --lib proxy::gateway` 的 `allocated_config_is_fixed_loopback`（浏览器只看到本档案的回环地址）与 `cargo test -p mien-core --test proxy_e2e` 的 `engine_api_is_not_reachable_from_a_lan_address`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-008` | `pass` | `cargo test -p mien-core --lib network`：`network_classify_dns_reports_a_local_target_lookup`、`network_classify_dns_accepts_unrelated_queries_as_not_leaked`、`network_classify_dns_is_inconclusive_without_observations`；`cargo test -p mien-core --test network_canary`（需 `MIEN_KERNEL_BIN`）的 `dns_stub_answers_canary_names_and_denies_the_rest`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-009` | `pass` | `cargo test -p mien-core --test proxy_e2e` 的负向控制（错误凭据对全部场景都拒绝且不触达源站）与 `--lib proxy::engine` 的 `crash_fails_closed_and_keeps_bindings_for_replay`；错误类在 UI 的呈现见 `bun run test` 的 `src/ui/pages/__tests__/proxies.test.tsx`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-010` | `pass` | `cargo test -p mien-server --test viewer` 的 `disabling_non_proxied_udp_needs_acknowledgement_and_is_audited`：默认开启，关闭需高级确认并写审计，风险标记持续显示。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-011` | `pending` | `cargo test -p mien-core --lib runtime::starter` 的 `proxied_profiles_launch_when_the_manifest_declares_the_controls`（代理档案启动时带 `--proxy-server` 回环路径，并写入/读回 `webrtc.ip_handling_policy=disable_non_proxied_udp`）与 `proxied_profiles_refuse_an_unsupported_manifest_before_attaching`（`KERNEL_UNSUPPORTED`，无代理资源）；判定逻辑见 `cargo test -p mien-core --lib network` 的 `network_ipv6_reports_global_egress`、`network_ipv6_reports_a_blocked_attempt`、`network_ipv6_is_inconclusive_for_loopback_or_no_attempt`，直连实测见 `cargo test -p mien-core --test network_canary`。仍缺在启用 IPv6 的容器中对 IPv6-only 目标抓取直连尝试的端到端用例，因此保持 `pending`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-012` | `pass` | `cargo test -p mien-core --lib runtime::probe` 的 `network_preferences_are_written_and_verified`（`dns_over_https.mode=off` 写入并读回，读回失败即拒绝启动）与 `a_missing_preference_is_not_reported_as_enforced`；`cargo test -p mien-core --lib network` 的 `network_doh_states_cover_all_three_outcomes`、`network_doh_reads_each_secure_signal`、`network_doh_needs_the_lookups_too_when_the_config_reads_off` 覆盖实测判定，`cargo test -p mien-core --test network_canary` 的反转对照证明探针能看见 DoH 开启方向。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-013` | `pass` | `cargo test -p mien-core --lib proxy::api` 的 `check_*` 与 `cargo test -p mien-server --test proxies_api` 的 `check_reports_a_classified_failure_and_keeps_the_engine_alive`（HTTP 200 `ProxyCheck`、`ok=false` 且 `error_code` 具体、无 502）；桌面侧见 `cargo test --manifest-path src-tauri/Cargo.toml` 的 `check_reports_a_stable_code_for_an_unreachable_node`、`check_succeeds_through_the_shared_engine`、`proxy_check_result_is_persisted_even_when_it_fails`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-014` | `pass` | `cargo test -p mien-core --test proxy_storage` 的 `missing_proxy_reports_proxy_not_found`、`invalid_kind_and_secret_options_are_rejected` 与 `--lib proxy::api` 的 `missing_credentials_report_stable_messages`、`unknown_cipher_is_config_invalid`；秘密不回显见 `cargo test -p mien-core --test share_link` 的 `rejected_links_never_echo_secret_values`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-015` | `pass` | `cargo test -p mien-core --test share_link`（8 项）：`fixture_table_matches_the_parser`、`every_supported_protocol_has_accepted_and_missing_field_cases`、`oversized_and_malformed_links_are_rejected_without_panicking`、`rejected_links_never_echo_secret_values`；不自动保存或启动见 `cargo test -p mien-server --test proxies_api` 的 `import_link_parses_without_saving_or_starting`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-016` | `pass` | `cargo test -p mien-server --test proxies_api` 的 `crud_round_trip_returns_only_redacted_views`（只显示非秘密字段与 `credential_fields`）、`import_round_trip_for_shadowsocks_keeps_credentials_off_the_wire`；替换凭据见 `cargo test -p mien-core --test proxy_storage` 的 `update_merges_fields_and_replaces_credentials`、`moved_ciphertext_between_rows_fails_to_load`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-017` | `pending` | `cargo test -p mien-core --lib proxy::api` 的 `loopback_only` 与 `cargo test -p mien-core --test proxy_e2e` 的 `engine_api_is_not_reachable_from_a_lan_address` 覆盖管理 API 只绑定回环；缺「运行时结束后入站端口关闭」与容器内外沙箱模式下的探测结论。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-018` | `pass` | `cargo test -p mien-server --test profiles_api` 的 `starting_a_direct_profile_requires_the_server_direct_egress_switch`（服务端未设开关时拒绝启动，设置后启动）；降低保证与 `direct=true` 见 `cargo test -p mien-core --test mode_matrix` 的 `reduced_assurance_truth_table` 与 `--test profiles_api` 的 `reduced_assurance_truth_table_holds_for_profile_payloads`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-019` | `pass` | `cargo test -p mien-core --lib proxy::engine`：`the_engine_log_buffer_keeps_only_the_most_recent_lines`（环形缓冲只保留最近 `RECENT_LOG_LINES` 行）、`engine_output_is_redacted_in_the_buffer_and_on_disk`（目标 URL、授权头与 `?token=` 分享链接查询在落盘与入环前经 `runtime::logs::redact` 脱敏）、`engine_log_rotation_is_bounded`（`RuntimeLogs` 轮转后目录最多 `rotate_keep + 1` 个文件，每个文件不超过上限加一行）、`engine_log_rotation_matches_the_spec_limits`（生产常量 10 MB / 5 个文件）。引擎输出写进 0700 私有目录的 `runtime.jsonl`，复用 `RuntimeLogs` 的轮转实现。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-020` | `pass` | `cargo test -p mien-core --test license_compliance` 的 `the_pinned_engine_manifest_declares_mpl_and_a_versioned_source`；能力差异与门禁见 `cargo test -p mien-core --lib kernel::admission` 的 `protocol_capabilities_are_diffed_and_gated`、`an_invalid_engine_manifest_is_a_validation_error`、`a_tier_downgrade_is_refused_and_an_upgrade_is_admitted`；UI 只显示声明能力见 `bun run test` 的 `src/ui/pages/__tests__/kernels.test.tsx`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-021` | `pass` | `cargo test -p mien-core --lib proxy::engine`：`refcounts_share_and_remove_last`、`release_idempotent`、`replay_restores_the_shared_outbound_once`、`a_different_credential_set_never_shares_an_outbound`（不同凭据是不同 key 与不同出站）、`a_last_release_racing_a_same_key_start_keeps_routing_on_a_live_outbound`（64 轮并发下绑定完整、计数为 1、路由不指向已删出站）；`cargo test -p mien-server --lib profiles::runtime_store::tests`：`a_release_decrements_and_clears_once`（先快照 tag、同事务递减并清空、重试不重复释放）、`a_zero_ref_sweep_cannot_delete_an_outbound_a_start_is_acquiring`（归零删除等待启动事务提交，条件删除不删新引用）、`a_start_after_the_zero_ref_row_was_swept_recreates_the_reference`（旧行删完后重建完整绑定）。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-022` | `pending` | `cargo test -p mien-core --lib proxy::engine`：`crash_fails_closed_and_keeps_bindings_for_replay`、`a_failed_engine_refuses_new_bindings_and_keeps_the_live_ones`、`rebuild_window_is_bounded`；运行时层 `cargo test -p mien-core --lib runtime::starter::tests`：`engine_teardown_settles_failed_only_after_the_stopping_cleanup`（`stopping`→清理→`failed`、无 `stopped` 事件）、`engine_teardown_never_revives_an_already_failed_runtime`、`a_direct_runtime_survives_the_engine_failure_that_fails_a_proxied_runtime`（直连不受影响、失败档案不回退直连）；清理未完成保留非终态见 `cargo test -p mien-server --lib profiles::runtime_store::tests` 的 `a_non_terminal_stop_keeps_the_bindings_and_the_reference` 与 `runtime::supervisor::tests` 的 `a_failing_teardown_keeps_the_record_stopping`；原端口重建与失败关闭见 `cargo test -p mien-core --test proxy_e2e`（需 `MIEN_XRAY_BIN`）的 `live_xray_rebuild_restores_a_live_kernel_on_its_original_port`。仍缺：生产路径没有共享引擎进程退出检测与 `GatewayAttach::recover` 调用点，`crash()` 取不到 `SharedEngine` 持有的进程，测试只能经控制器入口驱动；`proxy.engine.failed`/`proxy.engine.rebuilt` 事件尚未发布。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-023` | `pending` | 对账分类见 `cargo test -p mien-core --test reconcile`（需 `MIEN_KERNEL_BIN`）；缺「控制面崩溃后接管清除遗留 `chk:` 入站、规则与出站并保留有效 `rt:` 资源」的注入用例。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-024` | `pass` | `cargo test -p mien-core --lib proxy::engine` 的 `rules_are_appended_without_reordering_and_only_the_target_tag_is_removed`（`shouldAppend=true`、顺序不清空、按 `ruleTag` 删除且幂等）；`--lib proxy::gateway` 的 `runtime_rule_tags_are_stable_and_distinct`（稳定 `ruleTag`）、`the_generated_config_never_carries_routing_final`（配置无 `routing.final`，注入即拒绝）、`tags_and_proxy_arg`。fixture 根 `fixtures/proxy/` |
| `VER-PROXY-025` | `pass` | `cargo test -p mien-core --lib proxy::gateway`：`bootstrap_is_loopback_block_first_and_ephemeral_request`（正常引导中 block 是首出站）、`bad_bootstrap_rejected`（错误引导被启动断言拒绝且不回退直连）。fixture 根 `fixtures/proxy/` |

## Related Changes

- None

## References

- [`./SPEC.md`](./SPEC.md)
- [`./HISTORY.md`](./HISTORY.md)
- [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)
- [`../../contracts/manifests`](../../contracts/manifests)
