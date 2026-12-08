# 指纹规格与启动参数实现状态

> 当前有效规范以 `./SPEC.md` 为准；本文件记录实现覆盖、交付状态与 rollout 事实。

## Current Status

- Implementation: 已实现核心部分。规格校验与准入、`derive_traits`、确定性 argv、能力清单读取与 diff、探针读回、宿主绑定分类、导出导入、内核迁移与控制面 API 均已落地。
- Lifecycle: active
- Catalog note: 指纹是三平台清单驱动的契约；`window` 只存在于指纹规格，`screen.*` 与字体、插件是 host-bound，不随种子变化。

## Implementation Coverage

- Requirement coverage: `REQ-FP-001` 至 `REQ-FP-020` 由 `crates/mien-core/src/fingerprint/*`、`crates/mien-core/src/kernel/admission.rs`、控制面 `/api/v1/profiles/{id}/{export,import,migrate-kernel}` 与桌面 IPC 覆盖。
- Verification commands: `cargo test -p mien-core`、`cargo test -p mien-server`、`bun run test`；都需要真实内核的用例由 CI 的 `kernel tests` job 提供 `MIEN_KERNEL_BIN`。
- Rollout facts: 规格 `schema_version=2`；v2 要求 BCP-47 规范语言标签与 IANA 规范时区名，v1 文档由 `fingerprint::json::parse_spec_json` 迁移并记录原版本，更高版本与不可迁移文档返回稳定错误。未知字段一律拒绝加载而不是保留。宿主绑定字段在 UI 与 API 中都只声明为受宿主限制。

## Coverage / rollout summary

- 一处与规格声明的冲突已按实测裁决：pinned 148 没有 IPv6 阻断开关，直连有头下 IPv6 走真实出口。`Enforcement` 因此只有 `declared`/`unsupported` 两态：代理档案的 `ipv6_mode=block` 指向代理启动路径（回环入站 + `webrtc.ip_handling_policy=disable_non_proxied_udp`），直连档案不声称该控制并返回 `reduced_assurance=true`；清单声明 `unsupported` 时代理启动返回 `KERNEL_UNSUPPORTED`（见 `VER-FP-017`）。
- 三平台清单都登记 #98/#99/#102，`#108` 只在 windows-x64（`cargo test -p mien-core --test known_issues`）。
- 品牌准入是一个显式矩阵：每画像平台一行，品牌候选与按平台版本集合来自清单的 `fingerprint-brand`/`fingerprint-brand-version`（`per_platform_values` 压过 `values`），版本上限来自清单内核主版本。品牌不在该平台候选集内是 `KERNEL_UNSUPPORTED`，品牌主版本高于内核主版本是 `FINGERPRINT_INVALID`。
- 画像平台默认与宿主一致（`FingerprintSpec::host_aligned()` / `Platform::host()`）；跨系统画像带 `CROSS_SYSTEM_LIMITATION` 降低保证标记，并在启动输入未确认时以 `FINGERPRINT_INVALID` 拒绝；拒绝先于档案目录与内核进程创建，调用方已附加的代理资源按失败路径释放。

## Remaining Gaps

- **品牌版本上限的数据缺口**：矩阵的三行都由清单推导，但清单只有一个 `kernel_version`，所以三个画像平台共享同一个品牌主版本上限。要按平台区分上限，清单必须先携带按平台的内核版本；本仓库没有该字段，也没有为此新增字段。
- **跨系统确认的契约缺口**：确认是启动输入（`StartProfile::persona_confirmed`），HTTP 启动契约没有对应请求字段，控制面对跨系统画像因此一律拒绝（`FINGERPRINT_INVALID`）。桌面 IPC 的 `runtime_start` 已有 `confirmCrossSystem` 入参，但 UI 尚未提供确认交互；`docs/ERROR-CODES.md` 没有专门的「需要确认」错误码，这里复用 `FINGERPRINT_INVALID`。
- **`VER-FP-017`**：`unsupported` 清单在代理启动前被拒、直连返回 `direct=true`/`reduced_assurance=true`、探针缺失或读不到时拒绝启动，均有测试；DoH 与 IPv6 的实测结论记在 `docs/spikes/network`。仍缺代理档案对真实 IPv6-only 目标的端到端无直连测量；启动路径只应用并探针验证代理路径与偏好控制。

## Verification Status

Verification Status 使用 `pending|pass|fail|blocked`。本表的 `pass` 表示仓库内存在可运行命令、CI 实际跑过且通过，命令写在行内；其余保持 `pending` 并写明缺什么。发布门禁只接受 pass 或有效 waiver。

| VER | 状态 | 命令与 fixture |
| --- | --- | --- |
| `VER-FP-001` | `pass` | `cargo test -p mien-core --lib fingerprint`：`validates_verified_spec_and_keeps_derived_traits_separate`、`rejects_unverified_manifest_values`、`rejects_unknown_credentials_and_missing_window`、`golden_argv_matches_exactly_and_builds_repeatably`（单个 `window-size`）；顶层 `window` 不在档案载荷、导出与数据库里，由 `cargo test -p mien-server --test export_import` 的 `plain_export_matches_the_schema_and_redacts_proxies` 断言。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-002` | `pass` | `cargo test -p mien-core --test fingerprint_consistency`：`generated_seed_is_cryptographically_sourced_and_nonzero`、`fresh_specs_never_repeat_a_seed_within_one_process`、`repository_copy_regenerates_the_seed_for_both_copy_modes`、`seed_derivation_is_deterministic_and_changes_with_seed`；导入保留种子可复现见 `cargo test -p mien-server --test export_import` 的 `encrypted_round_trip_preserves_the_fingerprint`。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-003` | `pass` | `cargo test -p mien-core --test fingerprint_consistency` 的 `one_hundred_builds_are_byte_identical_and_ignore_the_host_environment`：同一规格构造 100 次逐字节相同，并在改掉 `TZ`/`LANG`/`LC_ALL` 后仍逐字节相同。fixture 根 `fixtures/fingerprint/golden-argv/` |
| `VER-FP-004` | `pass` | `cargo test -p mien-core --test kernel_probe`（需 `MIEN_KERNEL_BIN`，CI 的 `kernel tests` job 提供）：`every_fingerprint_field_is_collectable`、`canvas_and_webgl_readback_survive_and_report_their_difference`；不一致组合被拒由 `--lib fingerprint` 的 `rejects_unverified_manifest_values` 覆盖。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-005` | `pass` | `cargo test -p mien-core --lib fingerprint::matrix_tests`：`every_platform_row_is_built_from_the_manifest`（Windows/macOS/Linux 三行都来自清单：品牌候选、按平台版本集合与内核主版本上限）、`every_released_manifest_admits_edge_and_opera_on_every_persona_platform`（三份 148 清单 × 三画像平台 × Edge/Opera 的版本组合全部通过）、`a_brand_the_manifest_does_not_declare_is_rejected_on_every_platform`（Chrome/Vivaldi 在三平台都返回 `KERNEL_UNSUPPORTED` 并列出候选）、`a_platform_scoped_brand_list_rejects_the_brand_on_the_other_platform`（`per_platform_values` 只给 Windows 留 Edge 时，Windows 上的 Opera 被拒）、`a_brand_major_above_the_kernel_major_is_rejected`（`149.*` 返回 `FINGERPRINT_INVALID`；把清单内核主版本抬到 150 后同一版本合法，证明上限来自清单）、`declared_brand_versions_are_authoritative_per_platform`（按平台声明的版本集合优先，清单外版本返回 `KERNEL_UNSUPPORTED`）。数据源是 `docs/contracts/manifests/`，没有新增 fixture 或清单字段。 |
| `VER-FP-006` | `pass` | `cargo test -p mien-core --lib fingerprint::locale_tests`：`an_empty_language_list_is_rejected`、`duplicate_languages_are_rejected_before_and_after_normalization`、`malformed_languages_are_rejected`、`unknown_timezones_are_rejected`、`a_language_outside_the_manifest_candidates_is_rejected`、`legal_but_non_canonical_values_are_normalized`（`EN-us`→`en-US`、`fr_fr`→`fr-FR`、`US/Pacific`→`America/Los_Angeles`、`Asia/Calcutta`→`Asia/Kolkata`）、`a_proxy_region_conflict_warns_and_leaves_the_values_untouched`、`spec_validation_returns_the_normalized_locale_and_keeps_user_values`；写入路径见 `cargo test -p mien-server --lib profiles::tests` 的 `a_created_profile_persists_the_normalized_locale`。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-007` | `pass` | `cargo test -p mien-core --lib fingerprint::window_tests`：`an_out_of_candidates_value_reports_the_allowed_range`（越界值回报候选集合，而不是只说「不允许」）、`a_manifest_without_window_candidates_is_rejected`（两者皆缺的清单被拒）、`per_platform_values_must_cover_every_platform`、`per_platform_values_supersede_the_shared_list`（权威且不与 `values` 合并）；集合内外的取值准入见 `--lib fingerprint` 的 `rejects_unverified_manifest_values` 与 `rejects_window_dimensions_outside_manifest_candidates`。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-008` | `pass` | `cargo test -p mien-core --lib fingerprint::persona_tests`：`a_fresh_spec_defaults_to_the_host_platform`（`FingerprintSpec::host_aligned()` 等于 `Platform::host()`）、`a_cross_system_spec_carries_the_reduced_assurance_marker`（三种跨系统组合 `reduced_assurance=true` 且带 `CROSS_SYSTEM_LIMITATION`）、`an_unconfirmed_cross_system_launch_is_refused_with_a_stable_code`（`FINGERPRINT_INVALID`，确认后放行）、`an_undetermined_host_cannot_claim_alignment`。启动路径：`cargo test -p mien-core --lib runtime::starter` 的 `an_unconfirmed_cross_system_persona_is_refused_before_any_resource`（拒绝先于档案目录与运行时记录）与 `a_confirmed_cross_system_launch_discloses_the_reduced_assurance_marker`（`disclosures` 带标记）；控制面：`cargo test -p mien-server --test profiles_api` 的 `an_unconfirmed_cross_system_persona_is_refused_over_http`（422 `FINGERPRINT_INVALID`，只留终态失败行）；桌面默认：`cargo test --manifest-path src-tauri/Cargo.toml` 的 `a_desktop_profile_defaults_to_the_macos_persona`。fixture 根 `fixtures/fingerprint/`（合成规格，无外部资产） |
| `VER-FP-009` | `pass` | `cargo test -p mien-core --lib fingerprint`：`rejects_unverified_manifest_values`（清单外字段被拒、错误指出具体能力）、`manifest_without_runtime_network_controls_is_rejected`；缺 `window-size` 或候选集合的清单被判无效见 `fingerprint::window_tests::rejects_window_dimensions_outside_manifest_candidates` 与 `fingerprint::capability` 的候选校验；`unsupported` 清单仍合法由 `golden_tests::rejects_each_negative_capability_case_with_stable_error_code` 覆盖；能力开关在 UI 的呈现见 `bun run test` 的 `src/ui/pages/__tests__/kernels.test.tsx`。fixture 根 `fixtures/fingerprint/negative/` |
| `VER-FP-010` | `pass` | `bun run test` 的 `src/ui/pages/__tests__/host-bound-fields.test.ts`：同时断言产品代码里不存在「插件/字体/屏幕随种子或画像变化」的说法，且中英两处 host-bound 声明仍然存在；宿主值来源与只读性由 `host.rs` 的 `a_desktop_profile_defaults_to_the_macos_persona` 与控制面的规格校验覆盖。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-011` | `pass` | `cargo test -p mien-core --lib fingerprint` 的 `disable_spoofing_lists_exactly_the_categories_switched_off`（只有显式 `false` 生成对应 `--disable-spoofing`，省略即全部启用，不支持或无效果类别被拒）；golden `linux-spoof-toggles` 断言逐类输出。fixture 根 `fixtures/fingerprint/golden-argv/` |
| `VER-FP-012` | `pass` | `cargo test -p mien-core --lib fingerprint` 的 `argv_is_deterministic_and_network_controls_are_explicit_but_not_flags` 与 `golden_argv_matches_exactly_and_builds_repeatably`：参数以数组传递不经过 shell、无重复开关、`window-size` 只出现一次且只来自指纹规格；未知凭据字段被拒。fixture 根 `fixtures/fingerprint/golden-argv/` |
| `VER-FP-013` | `pass` | `cargo test -p mien-core --lib fingerprint`：`schema_tests::a_migratable_spec_keeps_the_seed_and_every_explicit_field`（v1→v2 保留种子与全部显式字段并记录原版本）、`an_unsupported_schema_version_is_rejected_with_a_stable_code`、`a_spec_that_cannot_be_migrated_is_rejected`、`unknown_fields_are_rejected_instead_of_silently_dropped`（顶层与嵌套未知字段都返回 `FINGERPRINT_INVALID`；策略是拒绝加载，不是保留）、`tests::rejects_schema_version_with_stable_code`；导入入口迁移见 `cargo test -p mien-server --lib profiles::tests` 的 `an_imported_v1_spec_is_migrated_before_it_is_stored`。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-014` | `pass` | 差异列出与不兼容阻断见 `cargo test -p mien-core --lib kernel::admission`：`the_same_version_is_admitted_with_no_diff`、`added_capabilities_are_listed_and_admitted`、`a_removed_flag_value_is_refused`、`a_removed_flag_or_stricter_value_set_is_refused`、`a_platform_swap_is_refused`、`a_tier_downgrade_is_refused_and_an_upgrade_is_admitted`；迁移侧预检见 `cargo test -p mien-server --test migrate_kernel`。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-015` | `pass` | 三要素一致由 `cargo test -p mien-core --test fingerprint_consistency` 的 `golden_consistency_fixture_matches_all_three_launches` 断言；重新导入可复现与默认导出不含代理凭据见 `cargo test -p mien-server --test export_import` 的 `encrypted_round_trip_preserves_the_fingerprint` 与 `plain_export_matches_the_schema_and_redacts_proxies`。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-016` | `pass` | `cargo test -p mien-core --lib fingerprint`：`derive_traits_is_a_pure_function_of_the_seed`、`same_seed_different_explicit_fields_share_derived_traits`、`spoofed_categories_are_derived_even_without_a_manifest_entry`；宿主绑定归因见 `fingerprint::classify` 的 `a_manifest_cannot_reclassify_a_host_bound_trait`、`the_spike_evidence_records_the_four_host_bound_fields` 与 `plugins_never_count_toward_the_seed_difference_rate`。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-017` | `pending` | `cargo test -p mien-core --lib runtime::starter`：`proxied_profiles_launch_when_the_manifest_declares_the_controls`（代理档案在清单声明生效时启动）、`proxied_profiles_refuse_an_unsupported_manifest_before_attaching`（`KERNEL_UNSUPPORTED`，无代理资源、无运行时记录）、`direct_profiles_launch_with_reduced_assurance_when_the_manifest_is_unsupported`（`direct=true`/`reduced_assurance=true`，不声称代理级 DoH/IPv6）；`cargo test -p mien-core --lib runtime::supervisor` 的 `a_missing_or_unreadable_network_probe_refuses_the_launch` 与 `--lib runtime::probe` 的 `network_preferences_are_written_and_verified`、`a_missing_flag_is_reported`、`an_unreadable_process_is_a_probe_failure` 覆盖控制不可执行与探针失败拒绝；DoH/IPv6 实测见 `docs/spikes/network` 与 `cargo test -p mien-core --test network_canary`。仍缺代理档案对真实 IPv6-only 目标的端到端无直连测量，因此保持 `pending`。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-018` | `pass` | `cargo test -p mien-server --test viewer` 的 `disabling_non_proxied_udp_needs_acknowledgement_and_is_audited`：未确认时被拒、确认后写审计并显示风险、默认值为 `true`。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-019` | `pass` | `sandbox_kind` 分类与门禁见 `cargo test -p mien-core --lib runtime::sandbox`（`sandbox_kind=none` 在桌面端拒绝、服务端需 `ALLOW_UNSANDBOXED=1` 且包含性探针通过、探针失败拒绝、通过时 `unsandboxed` 并带警告；`seatbelt`/未知机制的分类）；Linux `namespace` 的启动前 `seccomp`、用户命名空间与 `unshare` 证据见 `cargo test -p mien-core --lib runtime::probe` 的 `the_linux_namespace_verdict_requires_seccomp_userns_and_a_working_probe` 与 `runtime::sandbox` 的 `a_linux_host_is_confirmed_or_refused_before_any_resource`（需 Linux 宿主）；「先于创建出站/入站/规则」的顺序断言见 `cargo test -p mien-core --lib runtime::starter` 的 `a_sandbox_refusal_creates_no_proxy_resource_and_no_child`（门禁作为参数：桌面端、未开 `ALLOW_UNSANDBOXED` 的服务端，以及 Linux 上跨平台的 `seatbelt` 声明）与服务端无沙箱启动 `proxied_profiles_launch_when_the_manifest_declares_the_controls`（`isolation=unsandboxed`）。fixture 根 `fixtures/fingerprint/` |
| `VER-FP-020` | `pass` | `cargo test -p mien-core --lib kernel::installs`：`an_unregistered_kernel_is_refused`、`an_install_without_a_binary_digest_is_refused`、`a_swapped_binary_is_refused`（摘要不符即 `KERNEL_CHECKSUM_MISMATCH`）；`KERNEL_NOT_FOUND` 见 `runtime::probe` 的 `missing_kernel_has_stable_code_in_message` 与 `src-tauri` 的 `runtime_start_with_a_missing_kernel_bin_fails_closed`。fixture 根 `fixtures/fingerprint/` |

## Related Changes

- None

## References

- [`./SPEC.md`](./SPEC.md)
- [`./HISTORY.md`](./HISTORY.md)
- [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)
- [`../../contracts/manifests`](../../contracts/manifests)
