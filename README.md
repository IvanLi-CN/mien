# Mien

Mien 是一个基于 [fingerprint-chromium](https://github.com/adryfish/fingerprint-chromium) 的多环境指纹浏览器产品，提供 macOS 桌面应用与 Docker 服务端两种运行形态，面向需要稳定隔离、可复现指纹和自动化控制的多账号运营、测试与隐私研究场景。

## 运行形态

| 形态 | 目标环境 | 用户界面 | 浏览器运行模式 | 首个发布 |
| --- | --- | --- | --- | --- |
| macOS 桌面 | Apple Silicon，macOS 13+ | Tauri 2 原生窗口承载同一套 Web UI | 有头（宿主桌面）；无头/伪有头为显式降级选项 | 支持 |
| Docker 服务 | `linux/amd64` 容器，无桌面环境 | 浏览器访问容器内服务提供的 Web UI | 有头（Xvfb + openbox，可选 noVNC 查看）；无头/伪有头为显式降级选项 | 支持 |
| Windows 桌面 | Windows 10/11 x64 | 同一套 Web UI | 有头；无头/伪有头可选 | 后续 |
| Linux 桌面 | Linux x64 | 同一套 Web UI | 有头；无头/伪有头可选 | 后续 |

Apple Silicon 上的 Docker Desktop 或 OrbStack 以 `linux/amd64` 模拟运行服务镜像；原生 `linux/arm64` 需要自行从源码构建指纹内核，不在首个发布范围内。

macOS 应用使用 AdHoc 签名、不公证；首次启动会被 Gatekeeper 阻止。用户应先校验 SHA-256 或 artifact attestation，再按 [`docs/RELEASE.md`](docs/RELEASE.md) 手动放行。

## 浏览器内核基线

首个发布固定使用 fingerprint-chromium `148.0.7778.215`：上游提供 macOS ARM64 DMG、Linux x86_64 TAR.XZ 与 Windows x64 ZIP 三种构建，但首个发布只分发 macOS ARM64 桌面应用与 `linux/amd64` 镜像，Windows 构建不在首个发布范围。选择该版本而不是更新的 `150.0.7871.186`，原因包括上游尚无可用的 macOS 构建，以及 150 在启用 canvas 伪装时存在已复现的渲染进程崩溃与站点加载失败；148 同时具备已公开源码，便于安全审计。

首个发布不修改、不分叉内核。产品通过命令行开关、能力清单、校验和与版本绑定来使用上游二进制，升级必须经过独立内核准入测试；补丁分支只作为后续安全兜底，不属于首个发布。

## 协议引擎基线

正向代理由每宿主一个共享的 [Xray-core](https://github.com/XTLS/Xray-core) 协议引擎承载：HTTP、HTTPS、SOCKS5 为基础协议，Tier A 的 VLESS、VMess、Shadowsocks、Trojan 参与首发受控节点门禁，Tier B 的 Hysteria2、WireGuard 按能力清单提供并明确标注失败原因；TUIC 不进入 v1。每个运行档案有独立回环 HTTP 入站和路由，相同节点/凭据共享出站与连接池；Chromium 不接触代理凭据。Xray-core 以 MPL-2.0 分发，发布物必须保留许可证与来源信息。

## 当前状态

实现已落地：`crates/` 是 Rust workspace（内核管理与服务端），`src-tauri` 是桌面宿主，`src/ui` 是两者共用的 Web UI，`deploy/docker/` 产出服务镜像。`CI Main` 为每个 `main` 提交产出 `release-gate-<sha>` 报告；[`docs/release/id-map.json`](docs/release/id-map.json) 的 166 条门禁 ID 全部有映射，并在该报告里为 `pass`，证据来自每次运行真实执行的测试与脚本断言。

发布入口尚未实现：`release.yml` 只解析 target、建立 draft reservation 并校验门禁报告，`publish` 按设计失败关闭，不构建、不签名、不提升镜像、不打 tag。DMG 打包、artifact attestation、更新清单签名与镜像提升仍待落地，阻断项见 [`docs/RELEASE.md`](docs/RELEASE.md) §8.1。

## 文档地图

| 文档 | 内容 |
| --- | --- |
| [`LICENSE`](LICENSE) | Apache-2.0 全文与说明 |
| [`PRODUCT.md`](PRODUCT.md) | 产品事实：用户、目的、定位、约束、证据与产品原则 |
| [`DESIGN.md`](DESIGN.md) | 已锁定的 Deep Current 视觉系统：深色空间、身份色、布局、动效与可访问性规则 |
| [`docs/design/profiles-dark.png`](docs/design/profiles-dark.png) | 已批准的 Profiles 首屏视觉 comp，1440×900 |
| [`.impeccable/surfaces/ui-src-pages-profiles.md`](.impeccable/surfaces/ui-src-pages-profiles.md) | Profiles 管理面的 surface brief 与方向契约 |
| [`docs/PRD.md`](docs/PRD.md) | 产品定位、用户、功能与非功能需求、范围、验收与风险 |
| [`docs/PRD-COVERAGE.md`](docs/PRD-COVERAGE.md) | `PRD.md` 的 88 条需求逐条对照实现位置与测试名 |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | 系统边界、组件、部署拓扑、数据模型、关键流程与失败处理 |
| [`docs/DESIGN.md`](docs/DESIGN.md) | 工程详细设计：模块接口、启动/停止事务、并发、错误、配置、存储与部署契约 |
| [`docs/TECH-STACK.md`](docs/TECH-STACK.md) | 技术选型、替代方案、版本策略、许可与构建发布 |
| [`docs/ROADMAP.md`](docs/ROADMAP.md) | 里程碑、交付物与退出标准 |
| [`docs/TEST-PLAN.md`](docs/TEST-PLAN.md) | 指纹、代理、生命周期、安全、UI 与发布验证矩阵 |
| [`docs/GATE-COVERAGE.md`](docs/GATE-COVERAGE.md) | 生成物：门禁 ID 到测试的映射进度，由 `gate-coverage.mjs --check` 守卫 |
| [`docs/SECURITY.md`](docs/SECURITY.md) | 资产、威胁模型、控制措施与残余风险 |
| [`docs/GLOSSARY.md`](docs/GLOSSARY.md) | 领域术语与缩写 |
| [`docs/adr/`](docs/adr/) | 架构与边界决策记录 |
| [`docs/specs/`](docs/specs/) | 长期能力契约，按主题维护 |
| [`docs/contracts/`](docs/contracts/) | 长期契约的 JSON Schema、OpenAPI、事件 schema 与内核/引擎清单 |
| [`docs/contracts/openapi.yaml`](docs/contracts/openapi.yaml) | 控制面 OpenAPI、DTO、鉴权、分页与错误响应 |
| [`docs/contracts/events.schema.json`](docs/contracts/events.schema.json) | WebSocket/Tauri 事件 envelope 与 payload |
| [`docs/DATABASE-SCHEMA.md`](docs/DATABASE-SCHEMA.md) | SQLite 表、约束、索引、加密边界与迁移规则 |
| [`docs/BACKUP-RESTORE.md`](docs/BACKUP-RESTORE.md) | 数据根的备份单元、恢复步骤与恢复后的完整性判据 |
| [`docs/ERROR-CODES.md`](docs/ERROR-CODES.md) | 稳定错误码与 HTTP/重试映射 |
| [`docs/XRAY-MAPPING.md`](docs/XRAY-MAPPING.md) | 共享 Xray 引导、入站/出站、路由、`outbound_key` 与故障恢复 |
| [`docs/UI-SURFACES.md`](docs/UI-SURFACES.md) | Profiles、创建/详情、代理、内核、活动和三档运行模式 |
| [`docs/TEST-FIXTURES.md`](docs/TEST-FIXTURES.md) | 内核、代理、网络、Xray、模式、API 与数据库 fixture |
| [`docs/DELIVERY-PLAN.md`](docs/DELIVERY-PLAN.md) | M0 spike、第一个纵向切片和开工检查表 |
| [`docs/THIRD-PARTY.md`](docs/THIRD-PARTY.md) | 第三方组件、许可义务与当前合规缺口 |
| [`docs/KNOWN-LIMITATIONS.md`](docs/KNOWN-LIMITATIONS.md) | 发布说明必须逐类列出的已知限制，PKG-008 的唯一事实源 |
| [`docs/RELEASE.md`](docs/RELEASE.md) | macOS/Docker 发布、AdHoc 签名、SBOM、门禁与回滚 |
| [`docs/RELEASE-POLICY.md`](docs/RELEASE-POLICY.md) | 手动 `release_target`、trusted baseline、reservation 与 recovery |
| [`docs/CI.md`](docs/CI.md) | GitHub Actions PR/main/release 拓扑、AdHoc 打包、门禁与发布环境 |
| [`docs/contracts/manifests/`](docs/contracts/manifests/) | 148 内核与 Xray v26.11.9 候选能力清单 |
| [`docs/acceptance/`](docs/acceptance/) | 实机验收记录：macOS、Docker、IPv6 出口与代理矩阵 |

## 主题规格

- [`docs/specs/profile-management/SPEC.md`](docs/specs/profile-management/SPEC.md)：环境档案、分组、导入导出与生命周期元数据。
- [`docs/specs/fingerprint-engine/SPEC.md`](docs/specs/fingerprint-engine/SPEC.md)：指纹规格、种子、一致性校验与启动参数生成。
- [`docs/specs/browser-runtime/SPEC.md`](docs/specs/browser-runtime/SPEC.md)：内核进程、有头/无头/伪有头模式、监督、崩溃恢复与显示环境。
- [`docs/specs/proxy-gateway/SPEC.md`](docs/specs/proxy-gateway/SPEC.md)：VLESS/VMess/Shadowsocks/Trojan/Hysteria2、协议引擎、分享链接、远程 DNS 与泄漏防护。
- [`docs/specs/control-api/SPEC.md`](docs/specs/control-api/SPEC.md)：控制面 HTTP/WS 契约、鉴权、事件与自动化入口。

## 关键产品约束

- 指纹内核不能凭空创造宿主不存在的显示属性。`screen.width`、`screen.height`、`devicePixelRatio` 与字体枚举仍受宿主显示器和已安装字体影响；跨操作系统画像只能做到尽力对齐，不能承诺与真实设备完全一致。
- 无头模式不是有头模式的等价替代。fingerprint-chromium 只处理了部分 Headless 特征，其余特征仍可能暴露；无头档案会被标记为“降低保证”。伪有头只把 `HeadlessChrome` UA 改为 `Chrome`，其他 Headless 特征仍保留。
- Chromium 的 `--proxy-server` 不能携带代理认证凭据，也不支持 VLESS/VMess/Shadowsocks 等协议。产品运行单实例共享 Xray 引擎，为每个运行档案创建回环 HTTP 入站和路由；相同节点/凭据复用出站与连接池，凭据不进入浏览器进程。
- Xray-core 以 MPL-2.0 分发。产品将其作为独立进程使用，发布物保留许可证与来源信息；共享引擎是网络单点，必须失败关闭并在崩溃后按原端口重建。
- 指纹浏览器提供环境隔离与指纹一致性，不提供匿名性保证，也不承诺绕过任何平台的风控或服务条款。
- 上游项目明确不提供技术支持，源码按延迟策略发布。内核缺陷只能通过版本准入、沙箱、功能降级或自建补丁分支应对。

## 许可证

Mien 以 [Apache-2.0](LICENSE) 发布。第三方组件各自保留其许可：fingerprint-chromium 为 BSD-3-Clause、Xray-core 为 MPL-2.0，容器内 GPL/LGPL 组件以独立进程分发；逐组件义务、来源与合规状态见 [`docs/THIRD-PARTY.md`](docs/THIRD-PARTY.md)。发布资产包含 `LICENSE`、`NOTICE`、`LICENSES/` 与 SBOM，许可扫描有未处置项即阻断发布。

## 开发入口

实现开始前应先确认 [`docs/PRD.md`](docs/PRD.md) 的范围与验收，再阅读 [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)、[`docs/DESIGN.md`](docs/DESIGN.md) 与 [`docs/TECH-STACK.md`](docs/TECH-STACK.md) 建立工作区，并以 [`docs/specs/`](docs/specs/) 中的 `REQ-*` 与 `VER-*` 作为实现和验证的契约。
