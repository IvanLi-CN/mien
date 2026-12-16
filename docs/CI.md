# Mien CI 与发布流水线

本文固定 GitHub Actions 上的持续集成、手动发布触发、macOS AdHoc 打包、制品和门禁。CI 只使用 GitHub-hosted runner；macOS 发布不使用 Developer ID 证书，也不使用 Apple 公证账号。版本解析、reservation、identity 和 recovery 见 [`RELEASE-POLICY.md`](RELEASE-POLICY.md)。`.github/workflows/` 的实际 YAML 在实现阶段按本文件落地；在 workflow、分支保护与发布环境配置完成前，不宣称门禁已经生效。

## 1. 固定决策

- CI 与 release 全部由 GitHub Actions 执行，不使用自托管 runner。
- PR 只使用只读权限和测试 fixture，不接触 release secrets。
- macOS 使用 AdHoc 签名（`codesign --sign -`），不公证，不做 `stapler`。AdHoc 只提供包完整性信号，不证明发布者身份。
- macOS 分发的信任链是 GitHub Release、SHA-256SUMS、GitHub artifact attestation 和 Tauri 更新签名，不是 Apple Gatekeeper。artifact attestation 是必选发布门禁，不存在按仓库计划跳过 attestation 的分支；已记录的 environment 决策也不能削弱这一要求。
- 发布由维护者手动触发 `release.yml`，输入单个 `release_target`；tag 只在 Release 阶段创建或验证，不作为触发入口。
- release workflow 不绑定受保护的 `release` environment：没有任何 job 设置 `environment:`，所以 GitHub 不提供发布前的强制人工批准。替代它的是两道只认字节的门禁——当前 DMG 的人工测试记录必须绑定本次发布的 DMG SHA-256，更新清单必须通过 `deploy/updater.pubkey` 验证，两者都由 `release` job 在公开前检查。
- Docker 固定构建 `linux/amd64`；macOS 构建 Apple Silicon `aarch64-apple-darwin`。Docker 镜像必须在同一 source 上独立构建两次并比对 digest，digest 不一致即判定失败；该比对是 ACC-010 可复现构建的证据，不能用文档声明替代。
- 项目自身许可证为 Apache-2.0；仓库根目录提供 `LICENSE`，`README` 链接该文件，发布资产包含同一文本。
- macOS 应用、嵌套 Chromium 内核及 renderer/GPU/utility helper 的 hardened runtime 只授予 Chromium JIT 必需的 entitlements；其他 helper 逐个签名但不带 JIT，Xray/frameworks 不带 JIT。entitlements 文件是发布资产并写入 release identity。
- 第三方 Actions 固定到完整 commit SHA；依赖升级由 Dependabot 或人工 PR 完成。

## 2. Workflow 拓扑

| 文件 | 触发 | 并发 | 作用 |
| --- | --- | --- | --- |
| `.github/workflows/ci-reusable.yml` | `workflow_call` | 由调用方决定 | 共享 lint、Rust、Web、契约、集成和 e2e smoke |
| `.github/workflows/ci-pr.yml` | `pull_request` 的 `opened`、`synchronize`、`reopened`、`ready_for_review`；`merge_group` | `ci-pr-${{ github.event.pull_request.number || github.ref }}`，取消过期 candidate | PR candidate gate；`CI PR / required` 是唯一 required check |
| `.github/workflows/ci-main.yml` | `push` 到 `main` | `ci-main`，不取消在途 run | mainline 完整验证、完整 e2e 与镜像 SBOM/漏洞扫描 smoke，并产出绑定该提交的 GATE-001 测试报告 |
| `.github/workflows/security.yml` | 每周 `schedule` 与 `workflow_dispatch` | `security`，不取消在途 run | 依赖、镜像 SBOM 与已知漏洞复查 |
| `.github/workflows/release.yml` | `workflow_dispatch`，输入 `release_target` | `release`，不取消 | 十个 job 全部实现：target 解析、draft reservation、arm64 DMG 构建与 AdHoc 签名、镜像按 digest 推送与提升、artifact attestation、GATE-001 与公开。公开前仍需两处维护者登记，见 [`RELEASE.md`](RELEASE.md) §8.1 |
| `.github/workflows/reproducibility.yml` | `workflow_dispatch`；`pull_request`，paths 限定 `deploy/docker/**` 与相关脚本/自身；`ci-main.yml` 的 `repro` job 以 `uses:` 按提交调用 | `docker-repro-${{ github.event.pull_request.number || github.ref }}`，只在 `pull_request` 上取消过期 candidate | 两对独立双构建：探针 `Dockerfile.repro-probe` 与生产 `Dockerfile.server`（真实内核/Xray 资产），各自两个独立 runner/独立 builder 比对 OCI manifest digest；**不是** PR required check |

`ci-pr.yml` 不监听 `pull_request.edited`；只有代码或 review-ready 状态变化才重新评估 required gate。`ci-main.yml` 与 `release.yml` 使用独立并发 namespace，不能被 PR 的取消策略误伤。

`reproducibility.yml` 不进入 PR required 集合：PR 上它只是不阻断合并的探针。它验证的是"这套固定参数能否让两次干净构建得到同一个 OCI digest"。push 到 `main` 时 `ci-main.yml` 的 `repro` job 按同一个提交调用它，生产那一对写出的 `PASS` 行因此进入该提交的 `release-gate-<sha>`，成为 `PRD-ACC-010` 的 Docker 证据。它跑两对，回答两个不同的问题：

| 对 | 构建对象 | 固定什么 | 相等性覆盖什么 |
| --- | --- | --- | --- |
| 探针 | `Dockerfile.repro-probe` | 固定 Debian snapshot，不含内核/Xray 归档 | 参数集本身（frontend、BuildKit、exporter、SOURCE_DATE_EPOCH）能否让两次干净构建收敛 |
| 生产 | `Dockerfile.server`，带 141 MiB fingerprint-chromium 与 Xray 归档 | 资产 URL 与 headed kernel matrix 相同，摘要取自 [`scripts/release/dockerfile.mjs`](../scripts/release/dockerfile.mjs) | 要发布的镜像本体的层是否一致 |

生产 Dockerfile 的 apt 步骤没有固定 Debian snapshot，所以第二对的相等性只在同一次运行的两份构建之间成立，不能外推为跨日期的可复现性；它也不能替代 release 的 `docker-amd64`，后者在真实发布路径上用固定参数构建并决定是否提升。探针与生产两对的全部固定参数和结论记录在 [`spikes/docker/evidence/reproducibility.log`](spikes/docker/evidence/reproducibility.log)。job 名固定为 `Docker Reproducibility / result`。

## 3. PR 流水线

### macOS 专属门禁（`PERF-001`、`PKG-002`）

这两个判据只有在 macOS 上才有意义：桌面冷启动要读 WindowServer 的窗口列表，
Gatekeeper 行为要 `spctl`。实现在 `cargo run -p xtask -- desktop-cold-start`
与 `scripts/release/verify-gatekeeper.sh`。

它们由 `ci-reusable.yml` 的 `macos-desktop` job 承载，跑在 `macos-15-intel` 上，
并且在 `required` 的依赖里——和其它 job 一样守着 PR。

用 `-intel` 后缀的原因：`macos-14` 在本仓库解析成 `macos-14-arm64-us-default`，
这个账户拿不到该配置。`macos-15-intel` 是 x86_64 镜像，两个判据都不依赖架构。

第一次排队很久不代表拿不到 runner：`macos-13` 那个已退役标签才是真的永远排不上，
`macos-15-intel` 只是需要时间。判据是要看实际执行的，不是看排队的。

`desktop-cold-start` 跑 `--samples 20`。p95 取 nearest-rank 的 `ceil(0.95 * n)`，样本少于
20 时 rank 恒等于 `n`，也就是最大值——2026-12-15 那次 5 个样本里有四次 0.44s~0.53s、
只有一次 8.6s，整条流水线就红在这一次共享 runner 的卡顿上。20 个样本之后 p95 才对应
「最慢的 5% 已排掉」的尾巴，判据仍然在 3 秒上，不为抖动放宽。

### 3.1 镜像 SBOM

`ci-main.yml` 的 `package-smoke` 与 `security.yml` 的 `container` 都调用同一个复合 action `.github/actions/container-evidence/action.yml`，因此原先恒跳过的两处容器检查收敛成一个实现；PR 的 `lint` job 另外静态校验该实现（`test:container` 与 `dockerfile.mjs check`）：

1. `deploy/docker/install-scanners.sh` 下载固定版本的 syft 1.57.2，校验 SHA-256 后才解包；
2. `deploy/docker/build.sh --target runtime-base` 真正构建 `Dockerfile.server` 的 OS 层（固定 digest 的 Debian 基础镜像 + 全部 apt 包），把上下文组装、apt 清单、COPY 源与资产摘要的校验放进 `scripts/release/dockerfile.mjs`；
3. `docker save` 导出该镜像，`deploy/docker/scan-image.sh` 用 syft 生成 SPDX 2.3 与 CycloneDX 1.7 JSON 到 `artifacts/sbom/`；
4. `scripts/release/scan-report.mjs` 校验 SBOM 非空、`spdxVersion`/`bomFormat` 存在、包数 > 0，并要求 `dpkg` 与 Dockerfile 里每个 apt 包都在 SBOM 中；不合规即失败；
5. 结论写入 `artifacts/scan/<name>.summary.json`，其 `release_gate_evidence` 是 `{path, sha256}` 数组，形状与 `docs/contracts/release-gate.schema.json` 的 evidence 一致，可直接被 `release-gate.json` 引用。

`container-evidence` 只构建 `runtime-base` 阶段，**不构建完整镜像**：最终阶段需要 141 MiB 的 fingerprint Chromium 归档与 Xray 归档，而该 action 自身不下载它们，也不用假资产绕过 Dockerfile 的摘要校验。该事实写入随 artifact 上传的 `artifacts/image/chromium-not-built.txt`，SBOM 只覆盖 OS 层；Rust/Bun 依赖层由 dependabot、`cargo audit` 与 `bun audit` 覆盖。带真实资产的完整镜像由另外两处在 CI 内构建：`e2e smoke` 的 headed kernel matrix（main 上的 `full-e2e`）与 `reproducibility.yml` 的生产双构建。要单独扫描完整镜像的 SBOM，在有资产的宿主执行 `deploy/docker/build.sh --assets-dir <dir>`，再 `deploy/docker/scan-image.sh --image mien-server:local`。

基础镜像的已知漏洞不进入门禁：那是上游 Debian 的发布节奏，不是本项目的义务。`PKG-007` 已从必需 ID 集合中删除。

### 3.2 Rust 工具链

所有 workflow 的 Rust 安装都走同一个复合 action `.github/actions/rust-toolchain/action.yml`：以 `rust-toolchain.toml` 的 blob hash 作 key 缓存 `~/.rustup`，命中即跳过下载。改动前每个 job 都从 Rust CDN 重装，健康时 14–24 分钟；2026-12-15 有一次停滞吃满 60 分钟上限，desktop 构建从未开始，job 以 `cancelled` 结束，挂住的 step 没有名字。命中缓存后 `macos desktop` 的工具链 step 从 24 分钟降到 11 分钟，整 job 28 分钟。

复合 action 的 step 不接受 `timeout-minutes`（GitHub 在加载期报 `Unexpected value`，调用它的 job 一个 step 都不跑），所以超时上限只能放在调用处的 job 上：`macos-desktop` 是 75 分钟，专门让冷缓存那一次跑完并写入缓存——冷的那次跑不完，缓存永远补不上。`scripts/release/release-workflow.test.mjs` 校验 `.github/actions/*/action.yml` 的 step key 都落在复合 action 允许的集合内。

## 4. 发布流水线

发布由维护者手动触发，输入单个 `release_target`。工作流自己解析 canonical version、建立 draft reservation、验证 source 和 `CI Main / verify`，再构建和发布；不接受 tag push、PR label 或 main push 作为自动 trigger。完整 policy 见 [`RELEASE-POLICY.md`](RELEASE-POLICY.md)。

本节记录 `release.yml` 的实际 job，共十个：`resolve-target`、`reserve`、`macos-arm64`、`docker-amd64`、`stage-release`、`attest`、`gate-release`、`promote-docker`、`release`、`verify-release`。没有单独的 `test` job：GATE-001 的证据由 `CI Main` 在同一提交上产出，`gate-release` 只读地取回它。三处与早期目标链路的差异写在对应表格行里，并回链到 [`RELEASE.md`](RELEASE.md) §8.1。job 尚未绑定 `release` environment —— 绑定属 §10 的仓库设置项，门禁本身不依赖它，缺登记时照样 fail closed。

```mermaid
flowchart TD
  Dispatch[workflow_dispatch: release_target] --> V[resolve-target]
  V --> R[reserve draft]
  R --> T[ci-reusable: release]
  T --> M[macos-arm64 构建]
  T --> Docker[docker-amd64 双构建]
  M --> S[stage-release]
  Docker --> S
  S --> A[attest]
  A --> G[gate-release: GATE-001]
  G --> PD[promote-docker: 阶段 7]
  PD --> P[release: 阶段 8, tag + 公开 GitHub Release]
  P --> X[verify-release]
```

阶段顺序是固定的：`stage-release` 之后先 `attest`，再是阶段 7 `promote-docker`，阶段 8 `release`（tag 与公开 Release），最后 `verify-release`。`stage-release`、`promote-docker` 和 `release` 都绑定 `release` environment；镜像先于公开 Release 完成提升，公开 Release 只引用已经可拉取的 `vX.Y.Z` digest。

| Job | 内容 | 失败处理 |
| --- | --- | --- |
| `resolve-target` | 读取 `release_target` 和 trusted baseline（所有 `vX.Y.Z` tag 与 GitHub Release 的 SemVer 最大值，包含 prerelease 与已失效版本），解析 canonical version；先读取已有 reservation/identity，再执行 collision 检查；校验 `main` source、`CI Main / verify` | 不构建，不创建公开 release；完全匹配的同一 identity 允许 recovery；其他任何已有 tag/release 大于或等于 target 时 fail closed |
| `reserve` | 创建或复用 draft GitHub Release，使用非 `v*` 的 reservation 标识作为 `tag_name`，写入 policy、target、version、source SHA 和 run ID；后续 job 从 reservation 读取 `source_sha` 并 checkout 该 SHA，不使用 main HEAD | 不构建，不创建 `vX.Y.Z`；同 version 不同 source 直接冲突 |
| （无 `test` job） | GATE-001 的证据不在这里重跑：同一提交的 `CI Main` 已经跑完并产出 `release-gate-<sha>`，`gate-release` 只读地取回并校验它 | 该提交没有成功的 `CI Main` 时 `resolve-target` 就已经失败，不会走到这里 |
| `macos-arm64` | 在 `macos-15-intel` 上于 `source_sha` 交叉编译 `aarch64-apple-darwin` Tauri 应用（`macos-15` 的 arm64 托管 runner 容量受限，三次尝试里有两次拿不到机器），产物架构由 `file` 断言；用 `build-bundle.sh --nested none` 组装并 AdHoc 签名应用本体（宿主运行期从数据目录解析内核，包内无嵌套 Chromium，见 [`RELEASE.md`](RELEASE.md) §8.1）；下载并校验钉住的 darwin/arm64 内核与 Xray 归档并记录摘要；生成 `Mien_<version>_aarch64.dmg`、SBOM、`LICENSE`/`NOTICE`/`LICENSES.tar.gz`、entitlements 与更新清单，记录 DMG SHA-256 | 重新构建会改变 DMG digest，先前的手动测试记录随即作废（`manual-test-stale`） |
| `docker-amd64` | 构建 `linux/amd64` 生产镜像一次（`--provenance=false`、`--sbom=false`、`SOURCE_DATE_EPOCH` 取该提交时间），按 digest 推入 GHCR 为 `sha-<commit>`，digest 取自 builder metadata 的 `containerimage.digest`；可复现性判据不在这里重算，它由 `CI Main` 的双构建比对产出并被 `gate-release` 消费 | 推送失败或 digest 形状不对即不进入 `stage-release`；两次构建 digest 不等的结论来自 `CI Main`，出现在同一条 GATE-001 报告里 |
| `stage-release` | 汇总产物到 draft，包含宿主侧 seccomp 与 AppArmor 发布物与 `LICENSE`/`NOTICE`/`LICENSES.tar.gz`，从字节重算 SHA-256/digest，写入 `release-identity.json` | 本次构建 digest 与 identity 已记录 digest 不一致时拒绝；draft 保持未公开，不创建 `v*` tag |
| `attest` | 对 DMG、内核与 Xray-core 二进制、容器 digest、SBOM、许可包、seccomp 文件和 AppArmor profile 生成 GitHub artifact attestation；无跳过分支 | attestation 失败或缺失则不进入 promote-docker，不公开 release |
| `gate-release` | 按 dispatch 的 source SHA 读取同一提交 `CI Main` 的 `release-gate-<sha>` artifact，断言 SHA 绑定后只读执行 GATE-001 校验；不依赖 `stage-policy` | 报告缺失、属于别的 SHA 或校验不通过即失败，阻断 `release`；打包与 attestation 证据由 `stage-release`/`attest` 独立判定，人工 DMG 测试由 `release` 判定 |
| `promote-docker`（阶段 7） | 重验 gate-release 的完整通过报告和 identity；读取 GHCR vX.Y.Z tag：缺失则创建，已是同一 digest 则幂等成功，不同 digest 且被已发布 Release 引用则停止，不同 digest 但无人引用（失败尝试遗留）则替换并把旧 digest 记入 promotion.json | 门禁缺失/漂移、registry 无法读取、或 tag 冲突且该版本已发布时停止，不公开 release |
| `release`（阶段 8） | 重验 GATE-001 报告、draft identity、DMG 手动测试与 promotion digest，并校验更新清单签名后创建或验证 tag 并公开 | 缺证据、过期 waiver、source/digest 漂移或门禁失败均拒绝；单独重跑也重验 |
| `verify-release` | 下载公开资产，校验 checksums、SBOM、`LICENSE`/`NOTICE`/`LICENSES/`、seccomp/AppArmor 发布物、AdHoc 签名、entitlements、更新清单和 identity | 标记 release 无效；不得静默忽略 |

tag 在 `release` job 才创建或验证，workflow 不接受 tag push 作为入口。失败后使用相同 `release_target` 和相同 `source_sha` 重跑：先读取已有 reservation 和 identity，checkout reservation 的 `source_sha`；identity 已记录某产物 digest 时对应构建 job 跳过，`stage-release` 遇到 digest 不一致即拒绝，不重新分配版本，不创建 successor。release 资产保持不可变，回滚使用上一版本 release，不覆盖已发布文件。

Deploy 不在本仓库自动执行；后续部署必须消费 `release-identity.json` 中的 digest，不按分支或 `latest` 重新构建。

## 5. macOS AdHoc 打包

macOS job 的顺序固定为：

1. 下载 fingerprint-chromium 148 DMG 和 Xray-core v26.11.9 ARM64；校验 SHA-256，记录最终二进制的 SHA-256。
2. 构建 `aarch64-apple-darwin` 应用，把内核和 Xray 放入应用资源目录。
3. 先签嵌套二进制，再签应用；使用 `codesign --force --sign - --timestamp=none --options runtime`，不使用 `--deep` 代替逐个签名。应用、Chromium 内核与 renderer/GPU/utility helper 使用 JIT entitlements；其他 helper 逐个签名但不带 JIT；Xray 与 frameworks 使用 AdHoc 签名但不带 JIT 权限。
4. 只为应用、Chromium 内核与 renderer/GPU/utility helper 传入仓库内 `mien-desktop/entitlements.plist`，只包含 Chromium V8 JIT 必需的两项：`com.apple.security.cs.allow-jit` 和 `com.apple.security.cs.allow-unsigned-executable-memory`；其他 helper、Xray 与 frameworks 逐个签名但不带该文件。不授予调试、网络、文件访问或其他放宽权限；hardened runtime 下缺这两项会导致页面加载或 renderer 失败。
5. 运行 `codesign --verify --deep --strict --verbose=2`，并用 `codesign -dv --verbose=4` 断言 `Signature=adhoc`；按签名清单逐个断言应用、Chromium 内核与 renderer/GPU/utility helper 只包含上述两项，其他 helper、Xray 与 frameworks 不含 JIT 权限；未分类可执行文件阻断；在干净机器上加载真实页面。
6. 生成 DMG、`SHA256SUMS`、SBOM、`LICENSE`/`NOTICE`/`LICENSES/`、`entitlements.plist` 和 Tauri 更新清单；更新清单使用独立 minisign 密钥签名。
7. 在 `release` job 之前，由维护者在干净的 macOS 13+ 机器下载同一 run 的 DMG 和 `SHA256SUMS`（Actions artifact），先校验 SHA-256，再按发布说明手动放行，测试首次启动和升级；结果写入 draft 正文，未通过不得公开。
8. 手动测试证据绑定具体的 DMG SHA-256。任何一次重新构建 macOS 产物（包括同 identity 重跑中 `macos-arm64` 重新执行）都使已有手动测试证据作废，必须对新 DMG 重做并重写 draft 正文；`release` job 必须拒绝缺失、未通过或绑定旧 DMG 的记录，不得沿用旧结果。

`spctl --assess` 在 AdHoc 应用上预期失败，不作为 release gate 的成功条件；CI 记录这个预期结果。禁止在应用、安装器或发布脚本中自动移除 `com.apple.quarantine`，也禁止建议用户关闭系统级 Gatekeeper。

发布说明必须明确：

- 应用没有 Apple Developer ID 签名，也没有公证。
- 首次启动会被 Gatekeeper 阻止。
- 用户应先核对发布的 SHA-256 或 artifact attestation，再通过“系统设置 → 隐私与安全性 → 仍要打开”或用 `xattr -dr com.apple.quarantine /Applications/Mien.app` 手动放行。
- AdHoc 签名不能证明发布者身份；GitHub Release 账户和制品证明才是分发信任边界。

Tauri 自动更新使用独立的更新签名密钥，和 Apple 签名无关；客户端必须拒绝未签名或降级的更新包。更新密钥只能作为仓库级 secrets 存在，不进入 PR 或普通 main job。在此之前 `macos-arm64` 产出的 `latest.json` 没有签名，`release` 会在 `updater-signature.mjs` 上失败关闭。

## 6. 缓存、制品与保留

| 对象 | 策略 |
| --- | --- |
| Rust 编译缓存 | `Swatinem/rust-cache`，按 `Cargo.lock` 和 runner 建立 key；不上传完整 `target/` |
| Bun 依赖缓存 | 按 `bun.lock` 建立 key；安装仍使用 `--frozen-lockfile` |
| 内核缓存 | 按发行资产 SHA-256 建立 key；恢复后必须重新校验，不信任缓存内容 |
| Playwright 浏览器 | 按锁文件和 Playwright 版本建立 key |
| PR 诊断 | GATE-001 证据 artifact（`gate-evidence-*`）、失败 e2e 的 trace/screenshot/video，保留 7 至 14 天 |
| Release 资产 | DMG、Docker digest、SBOM、`LICENSE`、`NOTICE`、`LICENSES/`、`mien-seccomp-chromium-<version>.json`、`SHA256SUMS`、`release-identity.json`、`entitlements.plist`、更新清单、attestation；随 GitHub Release 长期保留，Actions artifact 保留 90 天 |
| 可复现构建证据 | 两份 digest、比对日志、source_sha、锁文件、基础镜像/BuildKit/Dockerfile frontend digest、SOURCE_DATE_EPOCH 与完整 exporter/provenance 参数；随 identity 保留 |

成功 run 不长期上传整个 workspace、`node_modules`、浏览器安装目录或没有消费者的文件。release job 只上传可验证、可追溯的发布资产。

## 7. 权限与 Secrets

PR workflow 默认 `permissions: contents: read`；release workflow 按 job 最小授权：

| Job | 权限 |
| --- | --- |
| `resolve-target` | `contents: write`、`checks: read`、`pull-requests: read`、`actions: read`、`packages: read`；读取 draft、baseline/source CI 与 GHCR tag 的 source/digest；registry 查询失败不得视为 tag 不存在 |
| `test` | `contents: read` |
| `reserve` | `contents: write` |
| `macos-arm64` | `contents: write`（同 identity 重跑时需读取 session 之外由 `resolve-target` 记录的 draft identity 与已上传资产，并复用 digest）；使用 `release` environment 读取更新签名密钥 |
| `docker-amd64` | `contents: write`（读取 draft identity 与 recovery digest）、`packages: write`、`id-token: write` |
| `stage-release` | `contents: write`、`packages: read`（读取 GHCR digest）；绑定 `release` environment |
| `attest` | `contents: read`、`packages: write`、`attestations: write`、`id-token: write` |
| `gate-release` | `contents: read`、`actions: read`（按 source SHA 读取同一提交的 `CI Main` 报告）；不读取 draft、不写门禁报告到远端、不读取签名 secrets |
| `release` | `contents: write` |
| `promote-docker` | `contents: read`、`packages: write`；读取 staged 记录里已验证的 digest，把该 digest 提到版本 tag，并回读确认 |
| `verify-release` | `contents: write`、`issues: write`；校验公开资产的 checksum 与 identity，失败时把 release 标为 `prerelease`、在正文追加 `RELEASE_INVALID` 并开维护者 issue |

没有 environment 绑定，也就没有 GitHub 侧的审批：单独 re-run 任一发布阶段不会再请求批准。阻止误发布的不是审批，而是 `release` 自己的两道字节门禁（人工 DMG 测试记录与更新清单签名）以及 `gate-release` 的 GATE-001。

`attest` 没有计划探测分支，也没有“仓库不支持时跳过”的路径：attestation 生成或验证失败时 workflow 停在 `attest`，不进入 `promote-docker`，也不公开 release。已记录的 environment 决策不能把它降级为可选。

`verify-release` 失败时把 release 标记为 `prerelease` 并在正文追加 `RELEASE_INVALID`，同时创建维护者 issue；不得删除资产或静默成功。

仓库级 secrets 只允许这两个名字：

- `TAURI_SIGNING_PRIVATE_KEY`
- `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`

`.github/release-environment-secrets.json` 声明这两个名字，`check-secrets` 拒绝任何未声明的名字。不存 `APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_ID`、`APPLE_TEAM_ID` 或 `APPLE_APP_SPECIFIC_PASSWORD`，因为本项目不执行 Developer ID 签名和公证。Docker 的 cosign keyless 使用 GitHub OIDC，不需要长期签名私钥。

fork PR 不获得任何 release secret；不使用 `pull_request_target` 执行不可信 PR 内容。PR 标题、分支名和 issue 文本不得直接插入 shell 命令，必须经环境变量或参数数组传递。

## 8. 质量门禁合同

`main` 分支应设置为 PR-only，并至少要求：

- required check：`CI PR / required`。
- 至少一名 reviewer 批准；新提交使旧批准失效。
- 分支必须与 `main` 同步。
- 管理员同样受保护规则约束，不直接 push。
- 启用 merge queue 时，`merge_group` 运行同一套 required gate。

`ci-pr.yml` 的 workflow name 固定为 `CI PR`，聚合 job 名固定为 `required`；因此 check 名为 `CI PR / required`。`ci-main.yml` 的 workflow name 固定为 `CI Main`，主验证 job 名为 `verify`。`CI PR / required` 是一个聚合 job，只有所有适用上游 job 成功才成功。workflow 或 job 名称在 YAML 落地后必须与 GitHub 分支保护中的 check 名逐字核对；在未核对前，文档只记录设计，不宣称已经 enforce。

`CI Main / verify` 用于 mainline 健康检查，不替代 PR required check。release workflow 不是 PR 门禁，但它的 `resolve-target` 与 `gate-release`（只读地取回该提交的 `CI Main` 报告）必须在公开前成功。

tag 保护使用两套目标为 v* 的 ruleset：创建规则只启用 Restrict creations，bypass 只放一个专用发布 App（不依赖 environment）；不可变规则只启用 Restrict updates 与 Restrict deletions，bypass 列表为空（包括 App、管理员与 GITHUB_TOKEN）。bypass 是 ruleset 级别，不能在同一套规则里声称只绕过 creations；release job 只能新建 tag 或验证已有 peeled commit，不能改写/删除。

GATE-001 的测试证据由 `CI Main` 产出，而不是由发布时现造：`lint`、`rust`、`web`、`contracts`、`integration`、`e2e-smoke`、`kernel-tests`、`proxy-e2e`、`macos-desktop` 与 `soak` 各自把 runner 的真实输出上传成 `gate-evidence-<job>`（libtest 文本、`node --test` TAP、vitest 与 Playwright JSON、`PASS <name>` 行），`ci-main.yml` 的 `gate-evidence` job 取回并合并这些来源，用 `--map docs/release/id-map.json` 调用 `scripts/release/evidence-from-tests.mjs`，把报告上传为 `release-gate-<sha>`。某个来源没跑或没有对应断言时，条目如实记录为 `missing`/`fail`，PRD-ACC 也不例外；两种状态都阻断发布。非空文本证据若没有可识别的结果行，或 JSON 报告无法解析，`gate-evidence` 会直接失败。

`release.yml` 的 `gate-release` 不再依赖 `stage-policy`：它从 `artifacts/main.json` 取出该 SHA 的 `CI Main` run id，按该 run 下载 `release-gate-<sha>`，先断言 `ci_main.head_sha` 与报告 `source_sha` 都等于 dispatch 的 source SHA，再只读地执行 `cargo run -q -p xtask -- release-gate --check`。报告缺失、artifact 属于别的提交或校验不通过都会让 job 失败；`publish` 保持 fail-closed。打包产物、attestation 与人工 DMG 测试证据仍未实现，这一步也不会假装它们存在。

metadata-only reserve 不等于准入通过，不受“不得创建资产草稿”的误用约束；计划中的 `promote-docker` 与 `release`（均未实现）每次（含单独 recovery）必须重验通过的报告：PRD-ACC-001..010 必须 pass，其他允许接受的 P1 才可按 TEST-PLAN 携有效 waiver，P0/阻断 P1 不能 accepted；缺报告、ID、许可、双构建、attestation、有效 waiver 或 source/digest 不匹配均阻断发布。

GATE-001 的实现是 `scripts/release/gate.mjs`，报告结构见 [`contracts/release-gate.schema.json`](contracts/release-gate.schema.json)，调用入口为 `xtask release-gate --check <path>`（`--init` 只生成全 `missing` 骨架，`--report` 输出机器可读结论），校验器测试为 `bun run test:release-gate`。校验器不访问网络、不读 GitHub API；报告文件不存在即失败，没有 skip 分支。PR 门禁不引用它，PR 上的证据只作为 `gate-evidence-*` artifact 留存。

## 9. 失败、重跑与回滚

- PR gate 失败时修复代码或测试；不使用 `continue-on-error`、降低断言、删除 required check 或扩大 waiver 来变绿。
- 只有已确认的瞬态网络故障可以重试；flaky 测试、锁竞争和超时按缺陷处理。
- release 在 `release` job 前失败时，draft reservation 保留，不创建公开 release；用同一 target、同一 source SHA 重跑，checkout reservation 的 `source_sha`，复用已绑定 canonical version，不重新计算 successor。
- 重跑时，identity 已记录 digest 的产物不再构建：`macos-arm64`、`docker-amd64` 直接复用已上传资产和 digest；`stage-release` 发现本次构建 digest 与已记录 digest 不一致时拒绝写入，不为迁就新构建而覆盖 identity。
- 重新构建 macOS 产物使手动测试证据作废；必须对新 DMG 重做开箱/升级测试并重写 draft 正文后才能公开。
- Docker digest 两次构建不相等时，不推送 staging tag、不进入 `stage-release`；按构建不可复现缺陷处理，不得以“只差一层元数据”为由接受。
- `stage-release` 只写 draft；全部资产、identity 和 attestation 验证通过后，阶段 7 `promote-docker` 先提升镜像，阶段 8 `release` 再由 release App 创建或验证 `vX.Y.Z` tag 并公开。公开后 `verify-release` 失败时，立即标记 release 无效并通知维护者。
- 回滚只使用上一版本 release；需要修正构建时必须选择新的 `release_target`，产生新的 version 和 identity。不覆盖已发布资产，不删除用户数据，不降低数据库迁移兼容性。

## 10. CI 落地顺序

以下阶段只描述 CI 与门禁自身的落地顺序，不是 [`ROADMAP.md`](ROADMAP.md) 的功能里程碑编号；功能交付顺序以 ROADMAP 的 M0–M4 为准。

1. 阶段 1：建立 `ci-reusable.yml`、`ci-pr.yml` 和 `ci-main.yml` 的最小骨架，先跑 fmt、lint、单元测试和契约校验；第一个纵向切片合并前把 `CI PR / required` 设为真实 required check，不允许先跳过契约门禁（对应 ROADMAP M0）。
2. 阶段 2：加入 SQLite、API、生命周期与 Xray fixture 集成；保持 `CI PR / required` 为真实 required check，不因新增 job 而缺席。
3. 阶段 3：加入 Docker e2e smoke、内核下载校验和代理矩阵 fixture。
4. 阶段 4：加入 macOS 打包 smoke、AdHoc 签名与 entitlements 验证、SBOM 与 Trivy。
5. 阶段 5：启用 `release` environment、draft reservation、手动 `release_target` workflow、tag 保护（`Restrict updates` + `Restrict deletions` + `Restrict creations`，仅 release App 绕过 creations）、强制 attestation、更新清单和发布后验证；加入 Docker 双构建 digest 比对与 Apache-2.0 `LICENSE`/`NOTICE`/`LICENSES/` 门禁（对应 ROADMAP M4）。

许可 contracts job 补丁建议（本任务不直接改 T1 workflow）：在依赖安装与 checkout 后加入 `cargo run -q -p xtask -- licenses --check`，失败直接阻断 `CI PR / required`；生成阶段由 release 的 `macos-arm64`、`docker-amd64` 分别生成 Rust/Bun 与容器 SBOM，并由 `stage-release` 汇总 `NOTICE`、`LICENSES/`、`third-party-report.json` 和 SBOM。该结构化检查不下载依赖。

## 11. 参考

- [`RELEASE.md`](RELEASE.md)
- [`RELEASE-POLICY.md`](RELEASE-POLICY.md)
- [`TEST-PLAN.md`](TEST-PLAN.md)
- [`SECURITY.md`](SECURITY.md)
- [`TECH-STACK.md`](TECH-STACK.md)
- [`adr/0010-adhoc-macos-distribution.md`](adr/0010-adhoc-macos-distribution.md)
- [`adr/0011-manual-release-identity.md`](adr/0011-manual-release-identity.md)
- [`contracts/`](contracts/)
