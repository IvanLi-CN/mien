# 控制面 API 实现状态

> 当前有效规范以 `./SPEC.md` 为准；本文件记录实现覆盖、交付状态与 rollout 事实。

## Current Status

- Implementation: 已实现。`mien-server` 提供 `/api/v1` 的 REST、WebSocket、静态 UI 与认证门禁；桌面默认只经 Tauri IPC，回环 HTTP 需显式开启。
- Lifecycle: active
- Catalog note: 公开白名单、`ticketAuth`、HTTP Bearer 的 `x-required-scope`、日志尾部、导入导出与查看器端点均已落地并有测试。

## Implementation Coverage

- Requirement coverage: `REQ-API-001` 至 `REQ-API-021` 由 `mien-server` 的路由、认证、WebSocket 与静态资源模块覆盖。
- Verification commands: `cargo test -p mien-server` 与 `cargo test -p mien-core`，两者都是 `cargo run -q -p xtask -- check` 的子步骤，CI 的 `integration` job 会跑。
- Rollout facts: 首个实现仅服务端提供 HTTP 控制面；桌面自动化 API 默认关闭。重放窗口在 SPEC 固定为 7 天与 100 MiB payload 上限，回放使用一致的 floor/high_water 快照并拒绝窗口外游标。

## Coverage / rollout summary

- `xtask contracts` 通过：OpenAPI 与 events/fingerprint 等 schema 可解析，前端类型仍能生成。
- `ErrorCode` 与 `docs/ERROR-CODES.md` 完全一致，且每个码可往返解析。

## Remaining Gaps

- **`VER-API-002` 的剩余部分**：运行时端点已建立（`GET /api/v1/openapi.json` 内嵌生成快照），`.d.ts` 与 `.json` 两份快照都有漂移检查。仍缺：**运行时路由与文档的双向比对**——当前文档多写了 `/api/v1/groups`、`/api/v1/tags`、`/api/v1/engines*` 六条没有路由的路径（三者都不在 PRD/SPEC 需求里，UI 也不调用），以及「生成客户端可编译」的显式作业。

## Verification Status

Verification Status 使用 `pending|pass|fail|blocked`。本表的 `pass` 表示仓库内存在可运行命令、CI 实际跑过且通过，命令写在行内；其余保持 `pending` 并写明缺什么。发布门禁只接受 pass 或有效 waiver。

| VER | 状态 | 命令与 fixture |
| --- | --- | --- |
| `VER-API-001` | `pass` | `cargo test -p mien-server --test http`：`discovery_reports_version_and_deprecation_window`（`GET /api/v1` 报版本与弃用窗口）、`unknown_api_version_is_404_with_the_error_envelope`（未知版本走统一错误信封）。fixture 根 `fixtures/api/` |
| `VER-API-002` | `pending` | 运行时端点：`GET /api/v1/openapi.json` 内嵌 `docs/contracts/generated/openapi.json`（`cargo test -p mien-server --test http` 的 `the_openapi_document_is_served_without_authentication`）；该快照由 `bun run contracts:generate` 从 `openapi.yaml` 产出，`bun scripts/contracts/check.mjs` 对 `.d.ts` 与 `.json` 两份快照都拒绝漂移。仍缺：运行时路由与文档的双向比对（文档目前多写六条无路由的路径），以及「生成客户端可编译」的显式作业。fixture 根 `fixtures/api/` |
| `VER-API-003` | `pass` | `cargo test -p mien-server --test profiles_api`（`authentication_precedes_existence_and_authorization`、`a_scope_limited_token_cannot_write`、`starting_a_soft_deleted_profile_is_409_profile_deleted`）、`--test proxies_api` 的 `scope_and_existence_precedence_is_401_then_403_then_404`、`--test auth` 的 `authentication_precedes_authorization_and_existence`。401 先于 403，403 先于 404；软删除启动 409 `PROFILE_DELETED`。fixture 根 `fixtures/api/` |
| `VER-API-004` | `pass` | `cargo test -p mien-server --test http`（`non_loopback_bind_without_a_public_url_fails_startup_validation`、`loopback_bind_needs_no_public_url`）、`--test tokens` 的 `create_use_revoke_and_fail_closed`（撤销后请求失败）、`--test settings_api` 的 `a_host_without_a_listener_reports_desktop_and_no_port`。fixture 根 `fixtures/api/` |
| `VER-API-005` | `pass` | `cargo test -p mien-server --test tokens`：`create_use_revoke_and_fail_closed`、`the_database_files_never_contain_the_plaintext_token`（只存前缀与 HMAC）、`one_time_secrets_are_rejected_as_request_fields`、`route_scopes_match_the_openapi_contract` 与 `token_scope_enum_matches_the_contract`（`x-required-scope` 属于 `TokenScope`，CI 校验）、`forged_tokens_of_any_shape_are_401_without_panicking`。fixture 根 `fixtures/api/` |
| `VER-API-006` | `pass` | `cargo test -p mien-server --test auth`：`a_cookie_write_without_csrf_is_rejected`、`a_cross_origin_cookie_write_is_rejected`、`bearer_requests_do_not_need_csrf_but_must_authenticate`。fixture 根 `fixtures/api/` |
| `VER-API-007` | `pass` | `cargo test -p mien-server --test auth`：`repeated_failures_return_429_with_retry_after`、`wrong_password_and_unknown_account_share_one_code_and_status`（不泄露用户是否存在）。fixture 根 `fixtures/api/` |
| `VER-API-008` | `pass` | `cargo test -p mien-server --test http` 的 `unknown_routes_use_the_same_envelope_and_headers`（统一错误结构与请求标识，404 兜底同样带头）、`cargo test -p mien-core --lib error` 的 `enum_matches_the_documented_catalog_bidirectionally` 与 `every_code_round_trips_and_display_is_the_code`。fixture 根 `fixtures/api/` |
| `VER-API-009` | `pass` | `cargo test -p mien-server --test audit_api`：`every_row_is_returned_once_across_pages_with_stable_order`、`rows_sharing_one_millisecond_appear_exactly_once_each`（稳定排序与无重复）、`each_filter_narrows_the_page`、`invalid_filters_and_cursors_are_rejected`、`events_carry_both_event_type_and_profile_id`、`action_mirrors_event_type_and_the_profile_filter_finds_every_event`。fixture 根 `fixtures/api/` |
| `VER-API-010` | `pass` | `cargo test -p mien-server --test profiles_api`（`idempotent_start_does_not_start_twice_and_conflicts_on_a_different_body`、`an_idempotency_key_expires_and_can_be_reused`）、`--test tokens` 的 `a_repeated_idempotency_key_is_409_without_plaintext`（409 `IDEMPOTENCY_CONFLICT`，不重放明文）、`--test audit_api` 的 `replayed_idempotent_create_writes_one_audit_row`。fixture 根 `fixtures/api/` |
| `VER-API-011` | `pass` | `cargo test -p mien-server --test events`：`after_boundaries_and_replay_semantics`（floor/high_water 边界）、`retention_prunes_the_oldest_prefix_and_advances_the_floor`、`time_based_pruning_keeps_high_water_and_rejects_stale_cursors`、`a_single_event_larger_than_the_budget_is_rejected`、`ticket_is_single_use_and_bound_to_a_live_session`、`expired_ticket_is_rejected`、`cross_origin_upgrade_is_forbidden_and_does_not_burn_the_ticket`、`long_lived_tokens_in_the_url_are_rejected`。fixture 根 `fixtures/api/` |
| `VER-API-012` | `pass` | `cargo test -p mien-server --test http`：`healthz_is_200_without_any_dependency`、`healthz_stays_200_after_the_database_file_disappears`、`readyz_is_200_when_database_and_kernel_are_available`、`readyz_is_503_when_the_database_file_is_gone`、`readyz_is_503_without_an_open_database_but_reports_kernel_state`。存活与就绪语义不同，就绪在依赖缺失时失败。fixture 根 `fixtures/api/` |
| `VER-API-013` | `pass` | `cargo test -p mien-server --test http`：`an_oversized_json_body_is_rejected_before_it_is_parsed`（超过 `MAX_REQUEST_BODY_BYTES` 的 JSON 在解析前 413）、`a_request_that_outlives_the_timeout_is_closed_with_408`（慢速请求体在 1ms 超时后 408）；导入上限独立生效见 `--test export_import` 的 `an_import_body_above_the_global_limit_still_reaches_the_handler`（3 MiB 信封不被全局 2 MiB 层拦，路由级覆盖为 8 MiB）。fixture 根 `fixtures/api/` |
| `VER-API-014` | `pass` | `cargo test -p mien-server --test audit_api`：`every_lifecycle_endpoint_writes_its_event_with_the_profile_target`、`records_written_through_the_api_carry_their_profile_id`、`lifecycle_metadata_carries_no_seed_credential_notes_or_url`（敏感值脱敏）、`export_still_writes_its_own_events_after_the_lifecycle_change`；`--test logs_api` 的 `credentials_and_urls_never_reach_the_client`。fixture 根 `fixtures/api/` |
| `VER-API-015` | `pass` | `cargo test -p mien-server --test http` 的 `assert_security_headers`（每个响应断言 `content-security-policy`、`x-content-type-options`、`referrer-policy`），策略常量在 `crates/mien-server/src/lib.rs` 的 `CONTENT_SECURITY_POLICY`（含 `frame-ancestors 'none'`）；`--test static_ui` 的 `index_is_served_as_html_with_a_strict_csp`、`unknown_api_paths_stay_json_even_with_an_html_accept`。fixture 根 `fixtures/api/` |
| `VER-API-016` | `pass` | `cargo test -p mien-server --test viewer`：`the_viewer_is_closed_until_a_base_url_is_configured`（默认不可用）、`a_viewer_link_is_single_use_and_stored_only_as_a_hash`（一次性、只存哈希）；`--test settings_api` 的 `configuring_the_viewer_entry_turns_the_flag_on`。fixture 根 `fixtures/api/` |
| `VER-API-017` | `pass` | `cargo test -p mien-server --test proxies_api`：`crud_round_trip_returns_only_redacted_views`（响应只含脱敏字段）、`import_link_parses_without_saving_or_starting`、`import_round_trip_for_shadowsocks_keeps_credentials_off_the_wire`、`check_reports_a_classified_failure_and_keeps_the_engine_alive`（检查结果来自协议引擎）、`scope_and_existence_precedence_is_401_then_403_then_404`。fixture 根 `fixtures/api/` |
| `VER-API-018` | `pass` | `cargo test -p mien-server --test auth`：`login_sets_a_hardened_cookie_and_reports_the_first_login_flag`（`must_change_password`）、`a_write_before_the_password_change_is_403_with_the_required_code`（403 `AUTH_PASSWORD_CHANGE_REQUIRED`）、`changing_the_password_clears_the_flag_and_revokes_other_sessions`（旧会话失效）。fixture 根 `fixtures/api/` |
| `VER-API-019` | `pass` | `cargo test -p mien-server --test logs_api`：`an_unauthenticated_read_is_401`、`an_unknown_profile_is_404_profile_not_found`、`a_profile_that_never_ran_is_404_runtime_not_found`、`a_limit_outside_the_range_is_422`、`an_unknown_query_parameter_is_rejected`、`retained_logs_are_returned_newest_last_and_bounded`、`credentials_and_urls_never_reach_the_client`。fixture 根 `fixtures/api/` |
| `VER-API-020` | `pass` | `cargo test -p mien-server --test export_import`（11 项）：明文载荷逐键独立校验 `profile-export.schema.json` 且无凭据值/顶层 `window`/秘密键；plain 与 encrypted 的 passphrase 存在性不匹配都是 422；加密往返后指纹逐字段相等；错误口令只报字段名且不回显口令；`validate` 是零写入 dry run；`abort` 冲突在写入前返回且 `new_id` 保留来源；第二项写入失败时首行与目录全部回滚；口令不出现在日志、审计与事件载荷。fixture 根 `fixtures/api/` |
| `VER-API-021` | `pass` | `cargo test -p mien-server --test boot_reconcile`（`boot_settles_a_running_row_without_metadata`，说明运行时状态确实落库）、`--test profiles_api` 的 `a_failed_purge_keeps_the_profile_deleted_and_reports_the_deletion_error`（`deletion_error` 可观察且可重试）与 `reduced_assurance_truth_table_holds_for_profile_payloads`。fixture 根 `fixtures/api/` |

## Related Changes

- None

## References

- [`./SPEC.md`](./SPEC.md)
- [`./HISTORY.md`](./HISTORY.md)
- [`../../contracts/openapi.yaml`](../../contracts/openapi.yaml)
- [`../../contracts/events.schema.json`](../../contracts/events.schema.json)
- [`../../ERROR-CODES.md`](../../ERROR-CODES.md)
