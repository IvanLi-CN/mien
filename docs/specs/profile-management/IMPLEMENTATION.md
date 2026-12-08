# 环境档案管理实现状态

> 当前有效规范以 `./SPEC.md` 为准；本文件记录实现覆盖、交付状态与 rollout 事实。

## Current Status

- Implementation: 已实现。SQLite 档案仓储（创建/读取/列表/更新/归档/恢复/软删除/清理/复制）、`profiles/<id>` 与 `trash/<id>` 目录、路径越界拒绝、下载目录 0700、`proxy_id` 绑定、分组标签关联、导入导出与控制面端点、每档案内核迁移均已落地。
- Lifecycle: active
- Catalog note: 领域模型、迁移 0002/0003 与控制面端点齐备；桌面宿主通过 Tauri IPC 暴露等价命令。

## Implementation Coverage

- Requirement coverage: `REQ-PROFILE-001` 至 `REQ-PROFILE-015` 由 `mien-core` 的 profile 领域与存储模块、`mien-server` 的 `profiles` 路由，以及桌面 IPC 命令共同覆盖。
- Verification commands: `cargo test -p mien-core`、`cargo test -p mien-server`、`cargo test --manifest-path src-tauri/Cargo.toml`，都是 `cargo run -q -p xtask -- check` 的子步骤，CI 的 `integration` job 会跑。
- Rollout facts: SQLite schema、迁移规则与错误码已建立；`profiles.deletion_error`、下载目录与 `trash/<id>` 布局随迁移落地。

## Coverage / rollout summary

- 四个迁移幂等可重跑，`PRAGMA foreign_key_check` 为空、`integrity_check=ok`，`schema_migrations` 版本为 4。
- 档案目录与 `downloads` 子目录以 0700 创建（`crates/mien-core/src/storage/profile.rs` 的 `builder.mode(0o700)`），Chromium 的下载目录经 `--download-directory=<data_dir>/downloads` 钉住。

## Remaining Gaps

- None

## Verification Status

Verification Status 使用 `pending|pass|fail|blocked`。本表的 `pass` 表示仓库内存在可运行命令、CI 实际跑过且通过，命令写在行内；其余保持 `pending` 并写明缺什么。发布门禁只接受 pass 或有效 waiver。

`--test slice_e2e` 需 `MIEN_KERNEL_BIN`，其余命令无需额外变量。

| VER | 状态 | 命令与 fixture |
| --- | --- | --- |
| `VER-PROFILE-001` | `pass` | `cargo test -p mien-core --lib storage::sqlite`：`creates_and_copies_isolated_profiles` 断言源与副本的标识都是合法 ULID 且互不相同；`rejects_unsafe_paths` 覆盖非法标识被拒。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-002` | `pass` | `cargo test -p mien-server --test profiles_api`：`crud_covers_create_read_update_duplicate_archive_restore_and_delete`（成功路径与状态）、`permanent_delete_of_a_live_profile_is_rejected_with_profile_not_deleted`、`a_failed_purge_keeps_the_profile_deleted_and_reports_the_deletion_error`、`starting_a_direct_profile_requires_the_server_direct_egress_switch`。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-003` | `pass` | `cargo test -p mien-server --test profiles_api`：`cursor_pagination_has_no_duplicates_and_no_gaps`、`listing_one_hundred_profiles_returns_the_first_page_within_the_budget`（100 档案量级）、`limit=201` 被拒（`MAX_LIMIT=200`，`crates/mien-server/src/profiles/mod.rs` 的范围校验）；筛选经 `src-tauri` 的 `profile_filters_and_kernel_capabilities_reach_the_command_payload`。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-004` | `pass` | `cargo test -p mien-core --test fingerprint_consistency`：`repository_copy_regenerates_the_seed_for_both_copy_modes`（两种 `copy_fingerprint`）、`duplicate_redraws_the_seed_and_drops_derived_traits`、`different_seeds_change_only_the_fingerprint_flag_value`；`cargo test -p mien-core --lib storage::sqlite` 的 `copying_without_fingerprint_creates_a_valid_spec_with_a_new_seed` 与 `copying_fingerprint_preserves_platform_and_generates_a_new_seed`。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-005` | `pass` | `cargo test -p mien-core --lib storage::sqlite`：`creates_and_copies_isolated_profiles`（两个档案的目录与下载目录互不包含）、`a_new_profile_downloads_directory_is_owner_only`（0700）；下载目录绑定见 `cargo test -p mien-core --lib runtime::supervisor` 的 `every_launch_pins_the_download_directory_to_the_profile`。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-006` | `pass` | `cargo test -p mien-core --lib storage::sqlite` 的 `lifecycle_moves_and_restores_directory`（归档→恢复→软删除→`trash/<id>`→恢复→清理）；`cargo test -p mien-server --test profiles_api` 的 `starting_a_soft_deleted_profile_is_409_profile_deleted`、`permanent_delete_of_a_live_profile_is_rejected_with_profile_not_deleted`（运行中删除 `RUNTIME_CONFLICT` 且不移动目录）、`a_failed_soft_delete_leaves_the_row_and_directory_untouched`。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-007` | `pass` | `cargo test -p mien-core --lib storage::sqlite` 的 `migration_runner_is_idempotent_and_database_is_consistent`（迁移可重入且数据库一致）；失败写入整体回滚见 `cargo test -p mien-server --test export_import` 的 `a_failure_in_a_later_item_rolls_back_every_row_and_directory`（同事务内的行、关联与目录一起回滚）。fixture 根 `fixtures/profile/`、`fixtures/db/` |
| `VER-PROFILE-008` | `pass` | `cargo test -p mien-server --test profiles_api` 的 `grouping_and_tagging_round_trip_through_relations`（分组与多标签关联往返、重复关联幂等）；`cargo test --manifest-path src-tauri/Cargo.toml` 的 `create_persists_group_tags_and_proxy`。重复名称由 `groups.name`/`tags.name` 的 UNIQUE 约束拒绝。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-009` | `pass` | `cargo test -p mien-server --test export_import`：`validate_is_a_zero_write_dry_run`、`abort_conflicts_before_writing_and_new_id_keeps_the_source`、`a_failure_in_a_later_item_rolls_back_every_row_and_directory`、`startup_reconciliation_removes_only_uncommitted_import_directories`；路径安全由 `--lib storage::sqlite` 的 `rejects_unsafe_paths` 覆盖。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-010` | `pass` | `cargo test -p mien-server --test export_import`：`plain_export_matches_the_schema_and_redacts_proxies`、`passphrase_presence_must_match_the_format`、`encrypted_round_trip_preserves_the_fingerprint`、`wrong_passphrase_reports_only_the_field`、`passphrase_never_reaches_logs_audits_or_events`。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-011` | `pass` | `cargo test -p mien-core --test proxy_storage` 的 `credentials_never_appear_in_database_bytes`；`cargo test -p mien-server --test proxies_api` 的 `crud_round_trip_returns_only_redacted_views`（响应只含脱敏字段）；`--test logs_api` 的 `credentials_and_urls_never_reach_the_client`；`--test audit_api` 的 `lifecycle_metadata_carries_no_seed_credential_notes_or_url`。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-012` | `pass` | `cargo test -p mien-core --lib storage::sqlite` 的 `rejects_unsafe_paths`（`../`、绝对路径与符号链接都被拒）；0700 见同模块的 `a_new_profile_downloads_directory_is_owner_only` 与 `a_created_database_is_owner_only`（`--lib storage::migrations`）。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-013` | `pass` | `cargo test -p mien-core --lib storage::sqlite` 的 `timestamps_are_utc_iso8601_and_survive_archive_and_restore`：创建、归档、恢复、软删除后各时间戳都是 `YYYY-MM-DDTHH:MM:SS.mmmZ`；归档与软删除分别写 `archived_at`/`deleted_at`；两次恢复都清空对应字段，且 `created_at` 全程不变。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-014` | `pass` | `cargo test -p mien-server --test profiles_api` 的 `create_rejects_a_top_level_window_and_unknown_fields`：顶层 `window` 与任意未知字段都是 422 `VALIDATION_FAILED`，且被拒请求不写档案，只含 `fingerprint.window` 的请求返回 201；`cargo test -p mien-core --test profile_input_strictness` 的 `create_input_rejects_a_top_level_window`、`create_input_rejects_any_unknown_top_level_field`、`patch_input_rejects_a_top_level_window`、`patch_input_rejects_any_unknown_top_level_field`（`CreateProfile`/`ProfilePatch` 的 `deny_unknown_fields`）；桌面 IPC 见 `cargo test --manifest-path src-tauri/Cargo.toml --test ipc` 的 `profile_inputs_reject_unknown_top_level_fields`。窗口只从 `fingerprint.window` 读并在 argv 生效（`cargo test -p mien-core --test fingerprint_consistency`）、不支持的模式被明确拒绝（`cargo test -p mien-core --test mode_matrix` 的 `pseudo_headful_is_refused_without_the_ua_patch_capability` 与 `reduced_assurance_truth_table`）。fixture 根 `fixtures/profile/` |
| `VER-PROFILE-015` | `pass` | `cargo test -p mien-server --test migrate_kernel`：`migrating_to_the_current_version_is_a_no_op`、`a_missing_target_kernel_leaves_the_binding_untouched`、`a_malformed_version_is_rejected_before_preflight`、`a_deleted_profile_cannot_migrate`；成功迁移写审计事件 `profile.kernel_migrated`（`crates/mien-server/src/profiles/routes.rs`）。fixture 根 `fixtures/profile/` |

## Related Changes

- None

## References

- [`./SPEC.md`](./SPEC.md)
- [`./HISTORY.md`](./HISTORY.md)
- [`../../DATABASE-SCHEMA.md`](../../DATABASE-SCHEMA.md)
- [`../../ERROR-CODES.md`](../../ERROR-CODES.md)
