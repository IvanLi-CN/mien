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
| PRD-FR-002 | partial | `crates/mien-server/src/profiles/mod.rs` | HTTP 侧可按状态与关键字筛选；桌面端 `profiles_list` 只接受游标与 limit |
| PRD-FR-003 | done | `src-tauri/src/state.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-004 | partial | `src-tauri/src/commands.rs`, `crates/mien-core/src/storage/sqlite.rs` | 服务端与桌面端都有软删除与 purge；UI 没有删除按钮与二次确认 |
| PRD-FR-005 | done | `crates/mien-core/src/runtime/starter.rs`, `crates/mien-core/tests/slice_e2e.rs` | — |
| PRD-FR-006 | partial | `crates/mien-core/src/storage/profile.rs` | 档案与关系同事务；`profiles_update` 的代理绑定是独立语句，未与档案更新同事务 |

## 指纹规格

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-007 | partial | `src/ui/pages/profile-edit/profile-form.tsx` | 表单覆盖平台、品牌、核心数、语言、时区、窗口、WebRTC、网络；缺字体与设备像素比 |
| PRD-FR-008 | done | `crates/mien-core/src/fingerprint/spec.rs` | — |
| PRD-FR-009 | done | `crates/mien-core/src/fingerprint/spec.rs` | — |
| PRD-FR-010 | done | `crates/mien-core/src/fingerprint/spec.rs` | — |
| PRD-FR-011 | done | `crates/mien-core/src/fingerprint/spec.rs`, `crates/mien-core/tests/fingerprint_consistency.rs` | — |
| PRD-FR-012 | partial | `crates/mien-core/src/fingerprint/capability.rs` | 能力清单驱动 argv 已实现；UI 未按清单隐藏不可用开关 |
| PRD-FR-013 | done | `crates/mien-core/src/fingerprint/spec.rs` | — |
| PRD-FR-014 | done | `crates/mien-core/src/fingerprint/spec.rs` | — |
| PRD-FR-015 | partial | `src/ui/pages/profiles/profile-card.tsx` | 运行时 disclosures 已展示；指纹编辑器内没有屏幕/字体/跨系统的就地说明 |

## 代理与网络

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-016 | partial | `crates/mien-server/src/proxies/routes.rs`, `src-tauri/src/commands.rs` | 代理 CRUD 只有 HTTP；桌面端无法建代理，只能绑定已存在的 `proxy_id` |
| PRD-FR-017 | partial | `crates/mien-core/src/storage/proxy.rs` | 凭据加密存储在服务端；桌面端主密钥与钥匙串路径未接通 |
| PRD-FR-018 | done | `crates/mien-core/src/proxy/gateway.rs`, `crates/mien-core/tests/slice_e2e.rs` | — |
| PRD-FR-019 | partial | `crates/mien-core/src/proxy/gateway.rs` | 远程 DNS 经由 Xray 出站；没有测试证明目标域名未本地泄漏 |
| PRD-FR-020 | partial | `crates/mien-core/src/fingerprint/spec.rs` | `disable_non_proxied_udp` 标 unverified 并披露；没有 WebRTC 候选的实际检测 |
| PRD-FR-021 | done | `crates/mien-core/src/proxy/gateway.rs` | — |
| PRD-FR-022 | partial | `crates/mien-server/src/proxies/routes.rs` | 服务端有 `check`；桌面端无代理连通性检查 |
| PRD-FR-023 | partial | `crates/mien-core/src/fingerprint/spec.rs` | `doh_mode`/`ipv6_mode` 写入 argv 并标 unverified；无 DNS canary |
| PRD-FR-065 | done | `crates/mien-core/src/proxy/gateway.rs` | — |
| PRD-FR-066 | done | `crates/mien-core/src/proxy/keys.rs`, `crates/mien-core/tests/share_link.rs` | — |
| PRD-FR-067 | done | `crates/mien-core/src/proxy/gateway.rs`, `crates/mien-core/tests/slice_e2e.rs` | — |

## 运行时

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-024 | done | `crates/mien-core/src/runtime/supervisor.rs`, `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-025 | done | `crates/mien-core/src/runtime/state.rs` | — |
| PRD-FR-026 | done | `crates/mien-core/src/runtime/supervisor.rs`, `crates/mien-core/tests/reconcile.rs` | — |
| PRD-FR-027 | done | `crates/mien-core/src/runtime/supervisor.rs` | — |
| PRD-FR-028 | done | `crates/mien-core/src/runtime/supervisor.rs`, `crates/mien-core/tests/reconcile.rs` | — |
| PRD-FR-029 | done | `crates/mien-core/src/runtime/admission.rs`, `crates/mien-core/tests/admission.rs` | — |
| PRD-FR-030 | partial | `crates/mien-core/src/runtime/supervisor.rs` | 日志结构化并带运行时前缀；没有轮转与长度上限 |
| PRD-FR-031 | done | `src-tauri/tests/command_acceptance.rs` | — |
| PRD-FR-032 | partial | `src-tauri/tauri.conf.json` | Apple Silicon 构建存在；没有最低系统版本声明与 macOS 13 验证 |

## 运行形态

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-033 | partial | `crates/mien-server/src/lib.rs`, `dist` | HTTP/WS 控制面与静态 UI 已提供；没有容器内跑通的验证 |
| PRD-FR-034 | partial | `deploy/docker/Dockerfile.server` | 镜像安装 Xvfb/openbox；没有容器内有头启动的证据 |
| PRD-FR-035 | missing | — | noVNC 入口与一次性令牌未实现 |
| PRD-FR-036 | done | `crates/mien-core/src/fingerprint/spec.rs`, `crates/mien-core/tests/runtime_integration.rs` | — |
| PRD-FR-037 | done | `docs/KNOWN-LIMITATIONS.md` | — |
| PRD-FR-068 | done | `crates/mien-core/src/fingerprint/capability.rs` | — |

## 控制面与自动化

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-038 | done | `crates/mien-server/src/auth/mod.rs`, `crates/mien-server/src/tokens/mod.rs` | — |
| PRD-FR-039 | done | `crates/mien-server/src/routes.rs`, `docs/contracts/openapi.yaml` | — |
| PRD-FR-040 | done | `src-tauri/src/state.rs` | — |
| PRD-FR-041 | done | `crates/mien-server/src/lib.rs` | — |
| PRD-FR-042 | done | `crates/mien-server/src/lib.rs` | — |
| PRD-FR-043 | done | `crates/mien-core/src/error.rs`, `docs/ERROR-CODES.md` | — |
| PRD-FR-044 | done | `crates/mien-server/src/audit.rs` | — |
| PRD-FR-064 | done | `src/ui/transport/tauri-transport.ts`, `src-tauri/tests/ipc.rs` | — |

## 导入导出与备份

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-045 | partial | `crates/mien-server/src/profiles/export_import.rs`, `crates/mien-server/tests/export_import.rs` | 导出/导入核心已实现；桌面端无入口 |
| PRD-FR-046 | partial | `crates/mien-server/src/profiles/export_import.rs` | 加密导出的口令派生未实现 |
| PRD-FR-047 | done | `crates/mien-core/src/storage/profile.rs`, `crates/mien-server/tests/export_import.rs` | — |
| PRD-FR-048 | done | `crates/mien-core/src/storage/profile.rs`, `crates/mien-server/tests/export_import.rs` | — |
| PRD-FR-049 | partial | `docs/RELEASE.md` | 说明存在；没有自动备份与恢复命令 |

## 分享链接与代理配置

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-060 | partial | `crates/mien-server/src/proxies/routes.rs`, `crates/mien-core/tests/share_link.rs` | 五种协议的分享链接解析与导入在服务端已实现；桌面端无入口 |
| PRD-FR-061 | done | `crates/mien-core/src/storage/proxy.rs`, `docs/contracts/proxy-engine-manifest.schema.json` | — |
| PRD-FR-062 | done | `crates/mien-core/src/proxy/gateway.rs`, `docs/contracts/manifests` | — |
| PRD-FR-063 | done | `crates/mien-core/src/proxy/gateway.rs`, `crates/mien-core/tests/proxy_e2e.rs` | — |

## 内核与协议引擎管理

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-050 | done | `crates/mien-core/src/kernel/installs.rs`, `src-tauri/src/state.rs` | — |
| PRD-FR-051 | done | `crates/mien-core/src/fingerprint/capability.rs`, `docs/contracts/manifests` | — |
| PRD-FR-052 | partial | `docs/RELEASE.md` | 三条升级路径在设计上分离；没有独立的应用更新通道 |
| PRD-FR-053 | partial | `crates/mien-core/src/kernel/installs.rs` | 安装记录与回滚数据在；准入测试与差异展示未实现 |
| PRD-FR-054 | done | `crates/mien-core/src/kernel/installs.rs` | — |

## 体验与可访问性

| ID | status | evidence | gap |
| --- | --- | --- | --- |
| PRD-FR-055 | done | `src/ui/i18n.ts`, `src/ui/layout/language-picker.tsx`, `src/ui/i18n.test.mjs` | — |
| PRD-FR-056 | partial | `src/ui/pages/profiles/profile-card.tsx` | 运行时有加载与错误态；列表与表单缺空态与成功反馈 |
| PRD-FR-057 | partial | `src/ui/pages/profile-edit/profile-form.tsx` | 有未保存离开确认；危险操作确认缺失（无删除入口） |
| PRD-FR-058 | partial | `src/ui/layout` | 有响应式断点；窄屏没有实测证据 |
| PRD-FR-059 | done | `docs/KNOWN-LIMITATIONS.md` | — |

## 统计

由 `scripts/contracts/prd-coverage.mjs` 计算，不手写。
