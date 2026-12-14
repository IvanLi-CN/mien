# PRD 需求实现台账

`docs/PRD.md` 的 88 条需求逐条对照实现位置：68 条 `PRD-FR-*` 功能需求、10 条
`PRD-NFR-*` 非功能需求、10 条 `PRD-ACC-*` 验收场景。

**每条 `done` 必须写成 `路径::测试名`**，而不是只写文件路径。只写路径证明不了
是哪条断言在守这条需求——最初那版台账就是这么写的，`PRD-FR-021`（引擎故障时
失败关闭）指向了 `proxy/gateway.rs`，而那个文件里的测试讲的是回环 bootstrap，
真正守这条需求的是 `proxy/engine.rs::crash_fails_closed_and_keeps_bindings_for_replay`。

`scripts/contracts/prd-coverage.mjs` 校验：每个 ID 出现且只出现一次、`status` 在
允许集合内、路径真实存在、**且被指名的测试确实在该文件里**（Rust 找 `fn 名字(`、
JS/TS 找字符串字面量、shell 找 `pass 名字`）。

**被指名的测试还必须自己声明这条需求。** 在测试紧邻的注解块里写一行 `// PRD-FR-021`
（shell 用 `#`），`scripts/contracts/prd-coverage.mjs` 会核对这行确实存在。

这一条拦的是光靠名字拦不住的那类错配：测试存在、名字对、文件对，但它守的是别的
东西。上面 `PRD-FR-021` 那个例子就是——`gateway.rs` 里的测试没有一个会声明
`PRD-FR-021`，于是一条指向它的台账行现在会被拒。

它仍然不能证明声明是真的（那要读需求原文对断言），但它把「事后在台账里猜」变成
「作者在测试旁边写下的、可被第二个人核对的声明」。改测试实现或挪测试时，声明跟着走。

| status | 含义 |
| --- | --- |
| `done` | 有实现且有测试证明 |
| `partial` | 有实现但缺一部分能力，`gap` 写明缺什么 |
| `missing` | 没有实现 |
| `n/a` | PRD 明确排除，`gap` 引用排除它的章节 |

## 档案管理

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-001 | done | `src-tauri/tests/command_acceptance.rs::profile_lifecycle_duplicate_archive_restore_delete`, `crates/mien-server/tests/profiles_api.rs::crud_covers_create_read_update_duplicate_archive_restore_and_delete` | — |
| PRD-FR-002 | done | `crates/mien-server/tests/profiles_api.rs::cursor_pagination_has_no_duplicates_and_no_gaps`, `src-tauri/tests/command_acceptance.rs::profile_filters_and_kernel_capabilities_reach_the_command_payload` | — |
| PRD-FR-003 | done | `crates/mien-core/tests/fingerprint_consistency.rs::repository_copy_regenerates_the_seed_for_both_copy_modes`, `crates/mien-core/src/storage/sqlite.rs::copying_fingerprint_preserves_platform_and_generates_a_new_seed` | — |
| PRD-FR-004 | done | `crates/mien-core/src/storage/sqlite.rs::lifecycle_moves_and_restores_directory`, `crates/mien-server/tests/profiles_api.rs::permanent_delete_of_a_live_profile_is_rejected_with_profile_not_deleted` | — |
| PRD-FR-005 | done | `crates/mien-core/src/storage/sqlite.rs::creates_and_copies_isolated_profiles` | — |
| PRD-FR-006 | done | `crates/mien-server/tests/export_import.rs::a_failure_in_a_later_item_rolls_back_every_row_and_directory`, `crates/mien-core/src/storage/sqlite.rs::migration_runner_is_idempotent_and_database_is_consistent` | — |

## 指纹规格

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-007 | done | `crates/mien-core/src/fingerprint/tests.rs::validates_verified_spec_and_keeps_derived_traits_separate` | — |
| PRD-FR-008 | done | `crates/mien-core/src/fingerprint/tests.rs::generated_seed_is_cryptographically_sourced_and_nonzero`, `crates/mien-core/tests/fingerprint_consistency.rs::fresh_specs_never_repeat_a_seed_within_one_process` | — |
| PRD-FR-009 | done | `src-tauri/tests/host.rs::a_desktop_profile_defaults_to_the_macos_persona` | — |
| PRD-FR-010 | done | `crates/mien-core/src/fingerprint/golden_tests.rs::rejects_each_negative_capability_case_with_stable_error_code`, `crates/mien-core/src/fingerprint/tests.rs::rejects_unsafe_network_settings_with_stable_codes` | — |
| PRD-FR-011 | done | `crates/mien-core/tests/fingerprint_consistency.rs::repeated_launches_of_one_profile_produce_byte_identical_argv`, `crates/mien-core/tests/fingerprint_consistency.rs::golden_consistency_fixture_matches_all_three_launches` | — |
| PRD-FR-012 | done | `crates/mien-core/src/fingerprint/tests.rs::rejects_unverified_manifest_values` | — |
| PRD-FR-013 | done | `crates/mien-core/src/fingerprint/tests.rs::rejects_schema_version_with_stable_code` | — |
| PRD-FR-014 | done | `crates/mien-core/src/fingerprint/golden_tests.rs::golden_argv_matches_exactly_and_builds_repeatably` | — |
| PRD-FR-015 | done | `src/ui/pages/__tests__/host-bound-fields.test.ts::are still disclosed as host-bound in both locales` | — |

## 代理与网络

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-016 | done | `crates/mien-core/tests/proxy_e2e.rs::vless_traffic_traverses_shared_engine`, `crates/mien-core/tests/proxy_e2e.rs::vmess_traffic_traverses_shared_engine`, `crates/mien-core/tests/proxy_e2e.rs::shadowsocks_traffic_traverses_shared_engine`, `crates/mien-core/tests/proxy_e2e.rs::trojan_traffic_traverses_shared_engine`, `crates/mien-server/tests/profiles_api.rs::starting_a_direct_profile_requires_the_server_direct_egress_switch` | — |
| PRD-FR-017 | done | `crates/mien-core/tests/proxy_storage.rs::credentials_never_appear_in_database_bytes`, `crates/mien-server/tests/proxies_api.rs::crud_round_trip_returns_only_redacted_views` | — |
| PRD-FR-018 | done | `crates/mien-core/src/proxy/gateway.rs::allocated_config_is_fixed_loopback`, `crates/mien-core/tests/proxy_e2e.rs::http_auth_traffic_traverses_shared_engine` | — |
| PRD-FR-019 | done | `crates/mien-core/src/network/mod.rs::network_classify_dns_reports_a_local_target_lookup`, `crates/mien-core/tests/network_canary.rs::network_canary_measures_dns_webrtc_ipv6_and_doh` | — |
| PRD-FR-020 | done | `crates/mien-server/tests/viewer.rs::disabling_non_proxied_udp_needs_acknowledgement_and_is_audited` | — |
| PRD-FR-021 | done | `crates/mien-core/src/proxy/engine.rs::crash_fails_closed_and_keeps_bindings_for_replay`, `crates/mien-core/tests/proxy_e2e.rs::dead_node_never_reaches_origin` | — |
| PRD-FR-022 | done | `crates/mien-server/tests/proxies_api.rs::check_reports_a_classified_failure_and_keeps_the_engine_alive`, `src-tauri/tests/command_acceptance.rs::check_succeeds_through_the_shared_engine` | — |
| PRD-FR-023 | done | `crates/mien-core/tests/network_canary.rs::network_canary_measures_dns_webrtc_ipv6_and_doh` | — |
| PRD-FR-065 | done | `crates/mien-core/src/proxy/engine.rs::refcounts_share_and_remove_last`, `crates/mien-core/tests/xray_integration.rs::live_xray_gateway_and_refcounts` | — |
| PRD-FR-066 | done | `crates/mien-core/src/proxy/engine.rs::replay_restores_the_shared_outbound_once` | — |
| PRD-FR-067 | done | `crates/mien-core/tests/xray_integration.rs::live_xray_crash_then_rebuild_original_api_port`, `crates/mien-core/src/proxy/engine.rs::rebuild_window_is_bounded` | — |

## 运行时

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-024 | done | `crates/mien-server/tests/profiles_api.rs::idempotent_start_does_not_start_twice_and_conflicts_on_a_different_body` | — |
| PRD-FR-025 | done | `crates/mien-core/tests/runtime_integration.rs::real_kernel_lifecycle_crash_and_hundred_cycles` | — |
| PRD-FR-026 | done | `crates/mien-core/tests/reconcile.rs::bounded_restart_escalates_then_fails`, `crates/mien-core/src/proxy/engine.rs::rebuild_window_is_bounded` | — |
| PRD-FR-027 | done | `crates/mien-core/tests/xray_integration.rs::live_xray_gateway_and_refcounts`, `crates/mien-core/src/proxy/engine.rs::refcounts_share_and_remove_last` | — |
| PRD-FR-028 | done | `crates/mien-core/tests/reconcile.rs::reconcile_kills_only_attributable_leftovers`, `crates/mien-core/tests/reconcile.rs::real_kernel_reconciles_after_control_plane_restart` | — |
| PRD-FR-029 | done | `crates/mien-core/src/runtime/admission.rs::admission_rejects_beyond_the_limit_and_frees_on_drop`, `crates/mien-core/tests/admission.rs::the_default_gate_admits_ten_and_refuses_the_eleventh` | — |
| PRD-FR-030 | done | `crates/mien-core/src/runtime/logs.rs::redacts_secrets_and_urls`, `crates/mien-server/tests/logs_api.rs::retained_logs_are_returned_newest_last_and_bounded` | — |
| PRD-FR-031 | done | `src-tauri/tests/command_acceptance.rs::automation_api_exposes_a_reachable_cdp_port` | — |
| PRD-FR-032 | done | `crates/mien-core/tests/host_bundle.rs::the_bundle_declares_macos_13_as_the_minimum`, `crates/mien-core/src/runtime/supervisor.rs::every_launch_blocks_the_host_keychain` | — |

## 运行形态

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-033 | done | `crates/mien-core/tests/container_contract.rs::the_runtime_stage_switches_to_a_non_root_user`, `crates/mien-server/tests/static_ui.rs::index_is_served_as_html_with_a_strict_csp` | — |
| PRD-FR-034 | done | `crates/mien-core/tests/container_contract.rs::the_entrypoint_makes_the_x11_socket_directory_usable` | — |
| PRD-FR-035 | done | `crates/mien-server/tests/viewer.rs::the_viewer_is_closed_until_a_base_url_is_configured`, `crates/mien-server/tests/viewer.rs::a_viewer_link_is_single_use_and_stored_only_as_a_hash` | — |
| PRD-FR-036 | done | `crates/mien-core/tests/mode_matrix.rs::reduced_assurance_truth_table` | — |
| PRD-FR-037 | done | `crates/mien-core/src/runtime/supervisor.rs::event_payload_marks_non_headful_as_reduced`, `crates/mien-core/tests/mode_matrix.rs::three_modes_launch_with_explicit_guarantees` | — |
| PRD-FR-068 | done | `crates/mien-core/src/runtime/supervisor.rs::pseudo_headful_without_the_ua_patch_is_rejected_before_spawn`, `crates/mien-core/tests/mode_matrix.rs::pseudo_headful_is_refused_without_the_ua_patch_capability` | — |

## 控制面与自动化

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-038 | done | `crates/mien-server/tests/auth.rs::login_sets_a_hardened_cookie_and_reports_the_first_login_flag`, `crates/mien-server/tests/tokens.rs::create_use_revoke_and_fail_closed` | — |
| PRD-FR-039 | done | `crates/mien-server/tests/http.rs::discovery_reports_version_and_deprecation_window`, `crates/mien-server/tests/events.rs::after_boundaries_and_replay_semantics` | — |
| PRD-FR-040 | done | `crates/mien-server/tests/profiles_api.rs::runtime_endpoint_reports_stopped_and_unknown_before_any_start`, `crates/mien-server/tests/profiles_api.rs::idempotent_start_does_not_start_twice_and_conflicts_on_a_different_body` | — |
| PRD-FR-041 | done | `crates/mien-server/tests/auth.rs::a_cookie_write_without_csrf_is_rejected`, `crates/mien-server/tests/auth.rs::bearer_requests_do_not_need_csrf_but_must_authenticate` | — |
| PRD-FR-042 | done | `crates/mien-server/tests/http.rs::healthz_is_200_without_any_dependency`, `crates/mien-server/tests/http.rs::readyz_is_200_when_database_and_kernel_are_available` | — |
| PRD-FR-043 | done | `crates/mien-core/src/error.rs::every_code_round_trips_and_display_is_the_code`, `crates/mien-server/tests/http.rs::unknown_routes_use_the_same_envelope_and_headers` | — |
| PRD-FR-044 | done | `crates/mien-server/tests/audit_api.rs::every_lifecycle_endpoint_writes_its_event_with_the_profile_target` | — |
| PRD-FR-064 | done | `src-tauri/tests/ipc.rs::authorized_commands_create_list_and_report_runtime_state` | — |

## 导入导出与备份

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-045 | done | `crates/mien-server/tests/export_import.rs::plain_export_matches_the_schema_and_redacts_proxies` | — |
| PRD-FR-046 | done | `crates/mien-server/tests/export_import.rs::encrypted_round_trip_preserves_the_fingerprint`, `crates/mien-server/tests/export_import.rs::passphrase_never_reaches_logs_audits_or_events` | — |
| PRD-FR-047 | done | `crates/mien-server/tests/export_import.rs::validate_is_a_zero_write_dry_run`, `crates/mien-server/tests/export_import.rs::an_oversized_kdf_header_is_rejected_before_any_key_derivation` | — |
| PRD-FR-048 | done | `crates/mien-server/tests/export_import.rs::abort_conflicts_before_writing_and_new_id_keeps_the_source` | — |
| PRD-FR-049 | done | `crates/mien-core/tests/backup_restore.rs::a_backup_restores_both_the_profiles_and_the_decryptable_credentials` | — |

## 分享链接与代理配置

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-060 | done | `crates/mien-core/tests/share_link.rs::every_supported_protocol_has_accepted_and_missing_field_cases` | — |
| PRD-FR-061 | done | `crates/mien-core/tests/proxy_storage.rs::create_get_and_roundtrip_through_storage`, `crates/mien-core/tests/proxy_storage.rs::invalid_kind_and_secret_options_are_rejected` | — |
| PRD-FR-062 | done | `crates/mien-core/tests/license_compliance.rs::the_pinned_engine_manifest_declares_mpl_and_a_versioned_source`, `crates/mien-core/src/proxy/engine.rs::the_engine_argv_is_only_the_config_path` | — |
| PRD-FR-063 | done | `crates/mien-core/tests/proxy_e2e.rs::engine_api_is_not_reachable_from_a_lan_address`, `crates/mien-server/tests/proxies_api.rs::crud_round_trip_returns_only_redacted_views` | — |

## 内核与协议引擎管理

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-050 | done | `crates/mien-core/src/kernel/installs.rs::a_swapped_binary_is_refused`, `crates/mien-core/src/kernel/installs.rs::an_unregistered_kernel_is_refused` | — |
| PRD-FR-051 | done | `crates/mien-core/src/kernel/admission.rs::added_capabilities_are_listed_and_admitted` | — |
| PRD-FR-052 | done | `crates/mien-server/tests/kernels_api.rs::activation_moves_the_default_and_keeps_exactly_one_active`, `crates/mien-core/src/kernel/admission.rs::the_same_version_is_admitted_with_no_diff` | — |
| PRD-FR-053 | done | `crates/mien-core/src/kernel/admission.rs::a_removed_flag_or_stricter_value_set_is_refused`, `crates/mien-server/tests/migrate_kernel.rs::migrating_to_the_current_version_is_a_no_op` | — |
| PRD-FR-054 | done | `crates/mien-core/src/kernel/installs.rs::only_one_version_is_active_per_platform`, `crates/mien-core/src/kernel/installs.rs::reactivating_an_older_version_moves_the_active_slot` | — |

## 体验与可访问性

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-055 | done | `e2e/bilingual.spec.ts::档案语言与时区不跟随界面语言` | — |
| PRD-FR-056 | done | `src/ui/pages/profiles/__tests__/profiles.test.tsx::surfaces a stable error code instead of pretending the runtime started` | — |
| PRD-FR-057 | done | `e2e/keyboard-motion.spec.ts::删除对话框可以完全用键盘完成` | — |
| PRD-FR-058 | done | `e2e/narrow-viewport.spec.ts::核心管理动作在 390px 下可完成且不横向滚动` | — |
| PRD-FR-059 | done | `scripts/release/release-notes.test.mjs::发布说明必须引用事实源以避免两处漂移`, `src/ui/pages/__tests__/third-party-sites.test.ts::are never claimed as a pass in the UI` | — |

## 统计

由 `scripts/contracts/prd-coverage.mjs` 计算，不手写。

## 非功能需求

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-NFR-001 | done | `crates/mien-core/tests/host_bundle.rs::the_bundle_declares_macos_13_as_the_minimum`, `crates/mien-core/tests/container_contract.rs::the_runtime_stage_switches_to_a_non_root_user` | — |
| PRD-NFR-002 | done | `crates/mien-server/tests/profiles_api.rs::management_operations_answer_within_the_local_network_budget`, `crates/mien-core/tests/runtime_integration.rs::real_kernel_lifecycle_crash_and_hundred_cycles`, `xtask/src/perf.rs::percentile_takes_the_upper_rank` | — |
| PRD-NFR-003 | done | `crates/mien-server/tests/profiles_api.rs::listing_one_hundred_profiles_returns_the_first_page_within_the_budget`, `crates/mien-core/src/runtime/admission.rs::admission_rejects_beyond_the_limit_and_frees_on_drop` | — |
| PRD-NFR-004 | done | `crates/mien-core/tests/reconcile.rs::reconcile_kills_only_attributable_leftovers`, `crates/mien-core/tests/runtime_integration.rs::real_kernel_lifecycle_crash_and_hundred_cycles` | — |
| PRD-NFR-005 | done | `crates/mien-server/tests/auth.rs::a_cookie_write_without_csrf_is_rejected`, `crates/mien-core/tests/container_contract.rs::the_runtime_stage_switches_to_a_non_root_user` | — |
| PRD-NFR-006 | done | `src-tauri/src/commands.rs::the_update_check_switch_can_be_turned_off`, `crates/mien-server/tests/export_import.rs::passphrase_never_reaches_logs_audits_or_events` | — |
| PRD-NFR-007 | done | `crates/mien-core/src/storage/sqlite.rs::migration_runner_is_idempotent_and_database_is_consistent`, `crates/mien-core/src/error.rs::enum_matches_the_documented_catalog_bidirectionally` | — |
| PRD-NFR-008 | done | `crates/mien-core/src/runtime/logs.rs::the_structured_prefix_survives_rotation`, `crates/mien-server/tests/http.rs::readyz_is_503_when_the_database_file_is_gone` | — |
| PRD-NFR-009 | done | `crates/mien-core/tests/backup_restore.rs::a_backup_restores_both_the_profiles_and_the_decryptable_credentials`, `crates/mien-core/src/storage/migrations.rs::a_created_database_is_owner_only` | — |
| PRD-NFR-010 | done | `e2e/keyboard-motion.spec.ts::每一条主要操作都能用 Tab 到达且焦点可见`, `e2e/accessibility.spec.ts::${surface.name} passes an axe scan` | — |

## 验收场景

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-ACC-001 | done | `docs/acceptance/macos.md`, `src-tauri/tests/command_acceptance.rs::create_start_status_stop_start_through_the_command_layer` | — |
| PRD-ACC-002 | done | `deploy/docker/verify-server.sh::prd_acc_002_docker_first_run_before_restart` | — |
| PRD-ACC-003 | done | `crates/mien-core/tests/fingerprint_consistency.rs::golden_consistency_fixture_matches_all_three_launches` | — |
| PRD-ACC-004 | done | `crates/mien-core/tests/proxy_e2e.rs::vless_traffic_traverses_shared_engine`, `crates/mien-core/tests/proxy_e2e.rs::vmess_traffic_traverses_shared_engine`, `crates/mien-core/tests/proxy_e2e.rs::shadowsocks_traffic_traverses_shared_engine`, `crates/mien-core/tests/proxy_e2e.rs::trojan_traffic_traverses_shared_engine`, `crates/mien-core/tests/network_canary.rs::network_canary_measures_dns_webrtc_ipv6_and_doh` | — |
| PRD-ACC-005 | done | `crates/mien-core/tests/mode_matrix.rs::three_modes_launch_with_explicit_guarantees` | — |
| PRD-ACC-006 | done | `crates/mien-core/tests/reconcile.rs::real_kernel_reconciles_after_control_plane_restart`, `crates/mien-core/tests/runtime_integration.rs::real_kernel_lifecycle_crash_and_hundred_cycles` | — |
| PRD-ACC-007 | done | `crates/mien-server/tests/export_import.rs::encrypted_round_trip_preserves_the_fingerprint`, `crates/mien-server/tests/export_import.rs::a_failure_in_a_later_item_rolls_back_every_row_and_directory` | — |
| PRD-ACC-008 | done | `crates/mien-server/tests/auth.rs::a_cross_origin_cookie_write_is_rejected`, `crates/mien-core/tests/proxy_e2e.rs::engine_api_is_not_reachable_from_a_lan_address` | — |
| PRD-ACC-009 | done | `crates/mien-server/tests/profiles_api.rs::management_operations_answer_within_the_local_network_budget`, `crates/mien-core/tests/admission.rs::the_default_gate_admits_ten_and_refuses_the_eleventh` | — |
| PRD-ACC-010 | done | `scripts/release/verify-gatekeeper.sh::quarantine_attribute_present`, `scripts/release/selftest.sh::清单覆盖每个可执行文件，未分类即阻断`, `.github/workflows/reproducibility.yml::production_image_digest_equal_across_two_independent_builders` | 发布第一次构建的原字节与 attestation 属于 `release.yml` 的 `publish`，仍按设计 fail closed |
