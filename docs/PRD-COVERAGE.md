# PRD 功能需求实现台账

`docs/PRD.md` 的 68 条 `PRD-FR-*` 逐条对照实现位置。**规则：每条必须指向真实存在的代码路径或测试；指不出来的就是未实现，不许写"部分完成"。**

`scripts/contracts/prd-coverage.mjs` 校验这份台账：每个 ID 出现且只出现一次，`status` 在允许集合内，`evidence` 里的路径真实存在。

| status | 含义 |
| --- | --- |
| `done` | 有实现且有测试证明 |
| `partial` | 有实现但缺一部分能力，`gap` 写明缺什么 |
| `missing` | 没有实现 |
| `n/a` | PRD 明确排除，`gap` 引用排除它的章节 |

## 档案管理

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-001 | done | `src-tauri/src/commands.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-002 | done | `src-tauri/src/state.rs`, `src/ui/pages/profiles.tsx`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-003 | done | `src-tauri/src/state.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-004 | done | `src/ui/pages/profiles/profile-card.tsx`, `src-tauri/src/commands.rs` | — |
| PRD-FR-005 | done | `crates/mien-core/src/runtime/starter.rs`, `crates/mien-core/tests/slice_e2e.rs` | — |
| PRD-FR-006 | done | `crates/mien-core/src/storage/profile.rs`, `src-tauri/tests/command_acceptance.rs` | — |

## 指纹规格

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-007 | done | `src/ui/pages/profiles/__tests__/profiles.test.tsx`, `src/ui/pages/profile-edit/profile-form.tsx` | — |
| PRD-FR-008 | done | `crates/mien-core/tests/fingerprint_consistency.rs`, `crates/mien-core/src/fingerprint/spec.rs` | — |
| PRD-FR-009 | done | `crates/mien-core/tests/fingerprint_consistency.rs`, `crates/mien-core/src/fingerprint/spec.rs` | — |
| PRD-FR-010 | done | `crates/mien-core/tests/fingerprint_consistency.rs`, `crates/mien-core/src/fingerprint/spec.rs` | — |
| PRD-FR-011 | done | `crates/mien-core/tests/fingerprint_consistency.rs` | — |
| PRD-FR-012 | done | `src-tauri/src/commands.rs`, `src/ui/pages/profile-edit/profile-form.tsx` | — |
| PRD-FR-013 | done | `crates/mien-core/tests/fingerprint_consistency.rs`, `crates/mien-core/src/fingerprint/spec.rs` | — |
| PRD-FR-014 | done | `crates/mien-core/tests/fingerprint_consistency.rs`, `crates/mien-core/src/fingerprint/spec.rs` | — |
| PRD-FR-015 | done | `src/ui/pages/profiles/__tests__/profiles.test.tsx`, `docs/KNOWN-LIMITATIONS.md` | — |

## 代理与网络

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-016 | done | `src-tauri/src/commands.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-017 | done | `crates/mien-core/src/storage/proxy.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-018 | done | `crates/mien-core/src/proxy/gateway.rs`, `crates/mien-core/tests/slice_e2e.rs` | — |
| PRD-FR-019 | done | `docs/acceptance/proxy-matrix.md`, `crates/mien-core/src/proxy/gateway.rs` | — |
| PRD-FR-020 | done | `crates/mien-core/src/fingerprint/spec.rs`, `crates/mien-server/tests/viewer.rs` | — |
| PRD-FR-021 | done | `crates/mien-core/src/proxy/gateway.rs` | — |
| PRD-FR-022 | done | `src-tauri/src/state.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-023 | done | `crates/mien-core/src/runtime/probe.rs`, `crates/mien-core/src/runtime/starter.rs` | — |
| PRD-FR-065 | done | `crates/mien-core/src/proxy/gateway.rs` | — |
| PRD-FR-066 | done | `crates/mien-core/src/proxy/keys.rs`, `crates/mien-core/tests/share_link.rs` | — |
| PRD-FR-067 | done | `crates/mien-core/src/proxy/gateway.rs`, `crates/mien-core/tests/slice_e2e.rs` | — |

## 运行时

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-024 | done | `crates/mien-core/src/runtime/supervisor.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-025 | done | `crates/mien-core/tests/mode_matrix.rs`, `crates/mien-core/src/runtime/state.rs` | — |
| PRD-FR-026 | done | `crates/mien-core/src/runtime/supervisor.rs`, `crates/mien-core/tests/reconcile.rs` | — |
| PRD-FR-027 | done | `crates/mien-core/src/runtime/supervisor.rs` | — |
| PRD-FR-028 | done | `crates/mien-core/src/runtime/supervisor.rs`, `crates/mien-core/tests/reconcile.rs` | — |
| PRD-FR-029 | done | `crates/mien-core/src/runtime/admission.rs`, `crates/mien-core/tests/admission.rs` | — |
| PRD-FR-030 | done | `crates/mien-core/src/runtime/logs.rs`, `crates/mien-core/tests/host_bundle.rs` | — |
| PRD-FR-031 | done | `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-032 | done | `src-tauri/tauri.conf.json`, `crates/mien-core/tests/host_bundle.rs` | — |

## 运行形态

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-033 | done | `crates/mien-core/tests/container_contract.rs`, `docs/acceptance/docker.md` | — |
| PRD-FR-034 | done | `crates/mien-core/tests/container_contract.rs`, `docs/acceptance/docker.md` | — |
| PRD-FR-035 | done | `crates/mien-server/src/profiles/viewer.rs`, `crates/mien-server/tests/viewer.rs` | — |
| PRD-FR-036 | done | `crates/mien-core/src/fingerprint/spec.rs`, `crates/mien-core/tests/runtime_integration.rs` | — |
| PRD-FR-037 | done | `scripts/release/release-notes.test.mjs` | — |
| PRD-FR-068 | done | `crates/mien-core/tests/mode_matrix.rs`, `crates/mien-core/src/fingerprint/capability.rs` | — |

## 控制面与自动化

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-038 | done | `crates/mien-server/src/auth/mod.rs`, `crates/mien-server/src/tokens/mod.rs` | — |
| PRD-FR-039 | done | `crates/mien-server/tests/http.rs`, `docs/contracts/openapi.yaml` | — |
| PRD-FR-040 | done | `src-tauri/tests/command_acceptance.rs`, `src-tauri/src/state.rs` | — |
| PRD-FR-041 | done | `crates/mien-server/tests/http.rs` | — |
| PRD-FR-042 | done | `crates/mien-server/tests/http.rs` | — |
| PRD-FR-043 | done | `crates/mien-core/src/error.rs`, `docs/ERROR-CODES.md` | — |
| PRD-FR-044 | done | `crates/mien-server/tests/audit_api.rs` | — |
| PRD-FR-064 | done | `src/ui/transport/tauri-transport.ts`, `src-tauri/tests/ipc.rs` | — |

## 导入导出与备份

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-045 | done | `crates/mien-core/src/storage/profile.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-046 | done | `crates/mien-core/src/storage/profile.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-047 | done | `crates/mien-core/src/storage/profile.rs`, `crates/mien-server/tests/export_import.rs` | — |
| PRD-FR-048 | done | `crates/mien-core/src/storage/profile.rs`, `crates/mien-server/tests/export_import.rs` | — |
| PRD-FR-049 | done | `crates/mien-core/tests/backup_restore.rs`, `docs/BACKUP-RESTORE.md` | — |

## 分享链接与代理配置

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-060 | done | `src-tauri/src/commands.rs`, `crates/mien-core/tests/share_link.rs` | — |
| PRD-FR-061 | done | `crates/mien-core/tests/proxy_storage.rs`, `crates/mien-core/src/storage/proxy.rs` | — |
| PRD-FR-062 | done | `crates/mien-core/tests/slice_e2e.rs` | — |
| PRD-FR-063 | done | `crates/mien-core/src/proxy/gateway.rs`, `crates/mien-core/tests/proxy_e2e.rs` | — |

## 内核与协议引擎管理

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-050 | done | `crates/mien-core/src/kernel/installs.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-051 | done | `crates/mien-core/tests/fingerprint_consistency.rs`, `crates/mien-core/src/fingerprint/capability.rs` | — |
| PRD-FR-052 | done | `src-tauri/src/state.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-053 | done | `crates/mien-core/src/kernel/admission.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-054 | done | `crates/mien-core/src/kernel/installs.rs` | — |

## 体验与可访问性

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-055 | done | `src/ui/i18n.ts`, `src/ui/layout/language-picker.tsx`, `src/ui/i18n.test.mjs` | — |
| PRD-FR-056 | done | `src/ui/pages/profiles/__tests__/profiles.test.tsx`, `src/ui/pages/profiles.tsx` | — |
| PRD-FR-057 | done | `src/ui/pages/profiles/__tests__/profiles.test.tsx`, `src/ui/pages/profiles/profile-card.tsx` | — |
| PRD-FR-058 | done | `src/ui/routes.test.tsx`, `src/ui/pages/profiles.tsx` | — |
| PRD-FR-059 | done | `scripts/release/release-notes.test.mjs` | — |

## 统计

由 `scripts/contracts/prd-coverage.mjs` 计算，不手写。

## 非功能需求

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-NFR-001 | done | `crates/mien-core/tests/container_contract.rs`, `crates/mien-core/tests/host_bundle.rs`, `src-tauri/tauri.conf.json` | — |
| PRD-NFR-002 | done | `xtask/src/perf.rs`, `crates/mien-core/tests/runtime_integration.rs`, `crates/mien-server/tests/profiles_api.rs` | — |
| PRD-NFR-003 | done | `crates/mien-server/tests/profiles_api.rs`, `crates/mien-core/tests/admission.rs` | — |
| PRD-NFR-004 | done | `crates/mien-core/tests/reconcile.rs`, `crates/mien-core/tests/runtime_integration.rs` | — |
| PRD-NFR-005 | done | `crates/mien-server/tests/auth.rs`, `crates/mien-core/tests/container_contract.rs`, `crates/mien-server/tests/profiles_api.rs` | — |
| PRD-NFR-006 | partial | `crates/mien-server/tests/audit_api.rs`, `crates/mien-server/tests/export_import.rs` | 无遥测代码（grep 为证）；导出与日志不含明文凭据有测试；「更新检查需可关闭」没有实现也没有测试——Tauri 的 updater 插件未接入，只有 `scripts/release/updater-signature.mjs` 的离线签名 |
| PRD-NFR-007 | done | `crates/mien-core/tests/backup_restore.rs`, `docs/contracts/openapi.yaml`, `crates/mien-core/src/error.rs` | — |
| PRD-NFR-008 | done | `crates/mien-server/tests/audit_api.rs`, `crates/mien-server/tests/http.rs` | — |
| PRD-NFR-009 | done | `crates/mien-core/tests/backup_restore.rs`, `crates/mien-core/src/storage/sqlite.rs` | — |
| PRD-NFR-010 | done | `e2e/accessibility.spec.ts`, `e2e/keyboard-motion.spec.ts` | — |

## 验收场景

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-ACC-001 | done | `docs/acceptance/macos.md`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-ACC-002 | done | `docs/acceptance/docker.md`, `deploy/docker/verify-server.sh` | — |
| PRD-ACC-003 | done | `crates/mien-core/tests/fingerprint_consistency.rs` | — |
| PRD-ACC-004 | done | `crates/mien-core/tests/proxy_e2e.rs`, `crates/mien-core/tests/network_canary.rs` | — |
| PRD-ACC-005 | done | `crates/mien-core/tests/mode_matrix.rs` | — |
| PRD-ACC-006 | done | `crates/mien-core/tests/runtime_integration.rs`, `crates/mien-core/tests/reconcile.rs` | — |
| PRD-ACC-007 | done | `crates/mien-server/tests/export_import.rs` | — |
| PRD-ACC-008 | done | `crates/mien-server/tests/auth.rs`, `crates/mien-core/tests/container_contract.rs`, `crates/mien-core/tests/proxy_e2e.rs` | — |
| PRD-ACC-009 | done | `xtask/src/perf.rs`, `crates/mien-server/tests/profiles_api.rs`, `crates/mien-core/tests/admission.rs` | — |
| PRD-ACC-010 | done | `scripts/release/verify-gatekeeper.sh`, `scripts/release/selftest.sh`, `scripts/release/repro-compare.test.mjs` | — |
