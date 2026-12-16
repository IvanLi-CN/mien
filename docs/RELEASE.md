# Mien 发布流程

本文固定发布物、AdHoc 签名、GitHub Actions 发布、许可、SBOM、已知限制和回滚要求。macOS 不使用 Developer ID 证书，不执行 Apple 公证。首次发布前，所有强制门禁必须完成；只有 [`TEST-PLAN.md`](TEST-PLAN.md) 允许逐项具名接受的 P1 才能按该规则接受，P0 与阻断类 P1 不得整类或按环境豁免。

## 1. 版本与产物

| 产物 | 内容 | 首个发布 |
| --- | --- | --- |
| macOS 应用 | Tauri 2 应用、fingerprint-chromium 148 ARM64、Xray-core v26.11.9 ARM64、AdHoc 签名、Chromium JIT entitlements、更新清单 | 必须 |
| macOS 校验 | `SHA256SUMS`、SBOM、`LICENSE`、`NOTICE`、`LICENSES/`（含项目 Apache-2.0 与第三方许可）、来源信息、`entitlements.plist`、artifact attestation | 必须 |
| Release identity | `release-identity.json`：policy、target、canonical version、source SHA、reservation ID、artifact digest | 必须 |
| Docker 镜像 | `linux/amd64`、非 root、Xvfb、openbox、noVNC、内核、Xray、健康检查；同一 source 两次构建 digest 相等 | 必须 |
| Docker seccomp | 宿主侧 `mien-seccomp-chromium-<version>.json`；部署者安装后供 Docker daemon 在容器创建前加载 | 必须 |
| 许可包 | 项目 Apache-2.0、BSD-3-Clause、MPL-2.0、容器组件许可、NOTICE、LICENSES/、源码/来源链接 | 必须 |
| SBOM | macOS 应用与 Docker 镜像 | 必须 |
| 测试报告 | 内核、代理、生命周期、安全、UI、性能、镜像 | 必须 |
| 已知限制 | 六类必须逐项列出：内核缺陷、伪有头、TUIC、节点 bootstrap 泄漏、跨系统限制、共享引擎故障域。事实源见 [`KNOWN-LIMITATIONS.md`](KNOWN-LIMITATIONS.md)，`release-notes.mjs check` 强制齐全。Gatekeeper 行为属独立校验项（PKG-002），不在此表 | 必须 |

版本轴独立：

- 应用版本；
- fingerprint-chromium 版本；
- Xray-core 版本；
- 数据库迁移版本；
- 指纹规格 schema 版本；
- 导出 schema 版本；
- 能力清单版本。

## 2. 发布触发与门禁

发布由维护者在 `release.yml` 中手动输入一个 `release_target` 触发，不由 PR 合并、main push 或 tag push 自动发布。target 可以是 `patch`、`minor`、`major` 或 explicit `X.Y.Z`；workflow 按 [`RELEASE-POLICY.md`](RELEASE-POLICY.md) 解析 canonical version。tag 只在 Release 阶段创建或验证；release workflow 不绑定 environment，公开前由两道只认字节的门禁把关（当前 DMG 的人工测试记录与更新清单签名）。

发布门禁：

- PRD-ACC-001 至 PRD-ACC-010 全部有当前证据且必须 pass，不接受 accepted；其他强制 ID 才可按 GATE-001 对允许接受的 P1 使用有效 waiver，缺失、失败、跳过均阻断。
- 产生目标 `main` SHA 的 merged PR 已通过 `CI PR / required`；目标 SHA 本身存在成功的 `CI Main / verify`。
- `release_target` 合法，trusted baseline 可读取；新 identity 的 canonical version 严格大于 baseline，完全匹配的同一 identity recovery 例外。
- trusted baseline 是全部 `vX.Y.Z` tag 与 GitHub Release 的核心版本最大值，包含 prerelease、build metadata 和被标记无效的版本；`vX.Y.Z-*`/`vX.Y.Z+*` 与 `vX.Y.Z` 占用同一核心序号。collision 检查排除当前 identity 的完整匹配对象：reservation 自身，以及 policy/target/version/source SHA 完全匹配的 tag/release；其他任一已有 tag/release 大于或等于 target 时 fail closed，不允许重发同版本。
- draft reservation 的 version/source 与本次 target 一致；同 version 不同 source 必须冲突。
- 内核准入 `KERNEL-001` 至 `KERNEL-010` 通过。
- Xray 准入、协议矩阵、共享出站引用计数、连接复用、引擎崩溃重建通过。
- 指纹、DNS、WebRTC、IPv6、DoH、失败关闭测试通过。
- Docker 非 root、只读根、无 Docker socket、沙箱状态可确认；镜像从同一 source 独立构建两次且 digest 完全相等，比对结果作为 `PKG-004` 的可复现构建证据。
- 管理 API、运行档案入站、CDP 和 noVNC 不暴露到非必要网络。
- 错误码、事件 schema、OpenAPI、数据库迁移与导出 schema 校验通过。
- GATE-001 机器可读报告通过：`TEST-PLAN.md` 的固定 required ID 集合（含 `FP-001..013`、全部 `RT/API/SEC`，排除 Tier B `PROXY-007` 与 `PROXY-030`）中所有项均为 `pass`，或仅对允许逐项接受的 P1 使用带完整 waiver 记录的 `accepted`；没有任何缺失、`fail`、`error`、`skipped` 或缺少 waiver 的 `accepted`。
- macOS 应用、嵌套 Chromium 内核及 renderer/GPU/utility helper 使用且只使用 Chromium JIT 的两项 entitlements；其他 helper 逐个 AdHoc 签名但不带 JIT；Xray-core/frameworks 不带 JIT。签名清单覆盖每个可执行文件，`codesign --verify --deep --strict`、`--options runtime`、`Signature=adhoc` 和角色级 entitlements 断言通过；真实页面加载通过，不要求公证或 Gatekeeper 成功。
- `SHA256SUMS`、SBOM、`LICENSE`、`NOTICE`、`LICENSES/`、更新清单、宿主侧 seccomp 与 `mien-chromium` AppArmor 发布物、artifact attestation 完整；attestation 覆盖 DMG、内核与 Xray-core 二进制、容器 digest、SBOM、seccomp 文件、AppArmor profile 与许可包，是必选门禁，没有“仓库计划不支持则跳过”的例外。
- `release` job 必须存在绑定当前 DMG SHA-256 的手动首次启动/升级通过记录；记录缺失、未通过或绑定旧 DMG 时拒绝公开。首版没有可升级的旧版本，升级一项记为 `not_applicable`；该豁免由 `release` 按已公开 Release 数量判定，记录本身不能声称为首版。
- Docker 镜像扫描无未接受的高危/严重漏洞；镜像 digest 固定并签名。
- MPL-2.0、BSD-3-Clause 与容器内 GPL 组件许可复核通过。
- 项目自身许可证为 Apache-2.0；仓库根 `LICENSE` 与 `README` 链接就位（M4 门禁）。
- 发布说明列出所有已知限制与 Gatekeeper 手动放行步骤。

## 3. macOS 发布

1. 在 reservation 的 `source_sha` 上交叉编译 `aarch64-apple-darwin`：本账户的 arm64 托管 runner 容量受限（见 §8.1），发布构建跑在 `macos-15-intel`，产物架构由 `file` 断言为 arm64。完整 CI 另行运行。
2. 下载并校验 fingerprint-chromium 148 DMG；解压内核；计算最终二进制 SHA-256。
3. 下载并校验 Xray-core v26.11.9 macOS ARM64；计算最终二进制 SHA-256。
4. 先对 Chromium 内核及其 renderer/GPU/utility helper、Xray 和 frameworks 做 AdHoc 签名，再签应用。Chromium 内核与每个 helper 使用 `codesign --force --sign - --timestamp=none --options runtime --entitlements mien-desktop/entitlements.plist`；Xray 与 frameworks 使用同一命令但不传 entitlements；不使用 `--deep` 代替逐个签名。
5. 仅为应用、Chromium 内核与 renderer/GPU/utility helper 传入 `mien-desktop/entitlements.plist`，只授予 Chromium V8 JIT 必需的两项；其他 helper、Xray 与 frameworks 不传 JIT entitlements。hardened runtime 下缺这两项会导致页面加载或 renderer 失败；不添加调试、网络、文件访问或其他放宽项。
6. 运行 `codesign --verify --deep --strict --verbose=2`；用 `codesign -dv --verbose=4` 断言 `Signature=adhoc` 和 `--options runtime`；按清单逐个断言应用、内核与 renderer/GPU/utility helper 只含上述两项，其他 helper/Xray/frameworks 不含 JIT，未分类文件失败；在干净机器上加载真实页面。`spctl --assess` 预期拒绝，不作为失败条件。
7. 生成 DMG、`SHA256SUMS`、SBOM、`LICENSE`/`NOTICE`/`LICENSES/`、来源信息、`entitlements.plist` 和 Tauri 更新清单；更新清单使用独立 minisign 密钥签名。
   更新清单的 `url` 指向被签名的那份 `.app.tar.gz`（发布时是 GitHub Release 的资产 URL），不是 DMG：签名覆盖归档，更新器下载 `url`，两者错位等于更新必然验签失败。`updater-signature.mjs` 在构建、公开前与发布后三处都校验这层配对。
8. 在 `release` job 前，在干净 macOS 13+ 机器下载同一 run 的 DMG 与 `SHA256SUMS`，先校验 SHA-256，再按发布说明手动放行；测试首次启动和升级，结果连同被测 DMG 的 SHA-256 写入 draft 正文，未通过不得公开。任何 macOS 重新构建都使已有手动测试结果作废。写正文时同时带上 `tag_name`：draft 的 tag 一旦被重置为 `untagged-*`，reservation 就找不回来，下次 dispatch 会被 `reservation-tag-invalid` 拒绝，而不是静默产生第二个 identity。
9. 不执行 `notarytool`、`stapler` 或开发者证书签名；不保存 Apple 证书、Apple ID、Team ID 或 App-Specific Password。
10. 保留上一版本用于回滚。

发布说明必须写明：

- 应用没有 Apple Developer ID 签名，也没有公证。
- 首次启动会被 Gatekeeper 阻止。
- 用户应先核对 `SHA256SUMS` 或 artifact attestation，再通过“系统设置 → 隐私与安全性 → 仍要打开”或用 `xattr -dr com.apple.quarantine /Applications/Mien.app` 手动放行。
- AdHoc 签名不能证明发布者身份；GitHub Release 账户和制品证明才是分发信任边界。
- 不要关闭系统级 Gatekeeper，也不要在未校验资产的情况下放行。

## 4. Docker 发布

1. `buildx` 构建 `linux/amd64`。
2. 固定基础镜像 digest；非 root；只读根；`/data` 唯一可写卷。
3. 镜像内安装 Xvfb、openbox、x11vnc、noVNC、字体、fingerprint-chromium 与 Xray。
4. 启动时校验内核与 Xray SHA-256；失败拒绝启动。seccomp 与 AppArmor 发布物由部署者安装到宿主路径，容器以该宿主路径和 `apparmor=mien-chromium` 启动。
5. 健康检查 `/healthz`；就绪检查 `/readyz`。
6. 从同一 source_sha 使用两个独立干净 builder/缓存构建 linux/amd64；SOURCE_DATE_EPOCH 固定为 source commit 的提交时间（Unix 秒）并以 `--build-arg SOURCE_DATE_EPOCH=<epoch>` 传入。固定基础镜像、BuildKit 与 Dockerfile frontend digest、依赖锁和所有下载输入；image/oci exporter 设置 `rewrite-timestamp=true`（如 `--output type=oci,dest=<path>,rewrite-timestamp=true`），并设置 `--provenance=false`，不能把 rewrite-timestamp 当成 buildx 独立 CLI flag。**Dockerfile frontend 必须按 digest 固定**，当前为 `docker/dockerfile:1.29.0@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183`（`1`、`1.29`、`1.29.0` 三个 tag 解析到同一 index digest）；`docker/dockerfile:1` 是移动 tag，会在两次构建之间引入语法实现漂移。导出格式、压缩参数和平台保持一致，比对导出产物中将发布的 OCI manifest/index digest；相等才无重构地发布第一次产物，校验 registry digest 不变，第二次仅留证据。签名、SBOM 与 attestation 在相等后单独生成；不相等视为不可复现缺陷，不接受或推 staging tag。
7. 生成 SBOM、漏洞扫描、容器许可扫描、cosign keyless 签名或固定 digest。
8. 在 x86_64 主机验证 Xvfb 有头、无头、伪有头、代理矩阵、容量、seccomp 宿主加载和数据卷。

## 5. GitHub Actions 发布流程

发布 workflow 为 `.github/workflows/release.yml`，完整设计见 [`CI.md`](CI.md)，版本与 identity 见 [`RELEASE-POLICY.md`](RELEASE-POLICY.md)：

resolve-target 读取 draft 并解析 source_sha，reserve 复核绑定后通过 workflow job outputs 将不可变 SHA 传给只读 test；其余需要 recovery 资产/identity 的 job 具备 draft 读取权限。所有源码 job checkout 该 SHA，不使用移动的 main HEAD。

1. `resolve-target` 读取 `release_target` 和 trusted baseline（全部 `vX.Y.Z` tag 和 release 的 SemVer 最大值，包含 prerelease 与已失效版本），先读取已有 reservation/identity，再执行 collision 检查；校验 `main` source 和 `CI Main / verify`；完全匹配的同一 identity 允许 recovery，其他任何 tag/release 大于或等于 target 时 fail closed。
2. `reserve` 创建或复用 draft GitHub Release，使用非 `v*` 的 reservation 标识作为 `tag_name`，写入 policy、target、version、source SHA 和 run ID；不创建 `vX.Y.Z`。
3. test 使用固定 source_sha 调用共享 CI，输出逐 ID 的机器可读分报告；不接触 release secrets 或 draft。
4. `macos-arm64` 与 `docker-amd64` 并行构建，分别上传 DMG、SBOM、校验和、宿主侧 seccomp 发布物与镜像 digest；`docker-amd64` 必须双构建且 digest 相等，第二次构建只做可复现性验证，不发布。
5. `stage-release` 把产物、seccomp/AppArmor 发布物与 `LICENSE`/`NOTICE`/`LICENSES/` 写入 draft，校验 SHA-256/digest，写入 `release-identity.json`；本次构建 digest 与 identity 已记录 digest 不一致时拒绝。
6. `attest` 为 DMG、内核与 Xray-core 二进制、容器 digest、SBOM、许可包、seccomp 文件和 AppArmor profile 生成 GitHub artifact attestation；没有降级或跳过分支。
7. attest 后由 gate-release 汇总测试、打包、attestation 与当前 DMG 手动测试，执行 GATE-001 并生成绑定 source/reservation/digests 的 release-gate.json；阶段 7 promote-docker 重验报告后才提升 digest。已存在 vX.Y.Z 时按它是否被已发布 Release 引用区分：被引用的只允许相同 identity/digest 的幂等复用，不得覆盖；无人引用的（失败尝试遗留、从未发布过）允许替换为新 digest，旧 digest 写入 promotion.json 的 `replaced`。
8. 阶段 8 release 再次验证完整 GATE-001、identity、promotion、更新清单签名与当前 DMG 的手动测试后才创建/验证 tag 并公开；单独重跑不跳过验证。
9. `verify-release` 下载公开资产，用 `SHA256SUMS` 对每个已发布文件重算摘要、用 `deploy/updater.pubkey` 校验 `latest.json` 对已发布 `.app.tar.gz` 的签名、并核对 `release-identity.json` 与这些字节；失败时把 release 标为 `prerelease`、正文追加 `RELEASE_INVALID` 并开维护者 issue。AdHoc 签名与角色级 entitlements 在 `macos-arm64` 由真实 `codesign` 校验，Linux runner 不重跑。

失败后用相同 `release_target` 和相同 `source_sha` 重跑，checkout reservation 的 `source_sha`，复用已绑定 canonical version、draft reservation 和已记录 digest；identity 已记录 digest 的产物不再构建，不重新分配版本，不创建 successor，不改写已有 tag。重新构建 macOS 产物会使手动测试证据作废，必须重做。需要修正构建时选择新的 `release_target`，产生新 version；release 资产不可变，回滚使用上一版本 release，不覆盖已发布文件。

## 6. 回滚与安全响应

- 内核和 Xray 升级保留上一版本；运行中档案不被静默替换。
- 引擎升级会重置共享连接池；发布说明明确告知用户。
- 发现高危内核或 Xray 缺陷时，先限制受影响版本/协议，再发布修复或回退包。
- 回滚包必须保持 AdHoc 签名/校验和、数据库迁移兼容和导出 schema 兼容。
- 已公开 release 的 `verify-release` 失败时，立即标记 release 无效并通知维护者。
- 被标记无效的版本仍占用其版本号；修复不能重发同版本，必须选择新的 `release_target` 产生新版本。
- 安全公告包含影响范围、缓解措施和已知限制，不包含利用细节。

## 7. 发布说明必须列出的已知限制

PKG-008 要求发布说明逐类列出下列限制。每类的事实来源、现象与用户可见影响见 [`KNOWN-LIMITATIONS.md`](KNOWN-LIMITATIONS.md)；这里只列发布说明必须出现的标题，`scripts/release/release-notes.mjs check` 会拒绝漏项或写空的类别。

### 1. 内核缺陷

fingerprint-chromium 不是上游 Chrome：版本不再同步，部分 Chromium 上游缺陷在本构建中存在且不会通过升级 Chrome 修复，也不提供 Chrome 官方渠道的安全更新。依赖精确版本或上游补丁状态的站点可能把该环境判为非 Chrome。

### 2. 伪有头

伪有头是无头进程加“有窗口”声明，属于显式降级选项。没有真实窗口，`window.open` 行为、窗口尺寸约束与依赖真实合成器或 GPU 输出的信号（部分 WebGL 细节、`requestAnimationFrame` 节奏）都与有头不同，显示类指纹只能声明而不能由真实窗口兑现。

### 3. TUIC

TUIC 不进入 v1。导入 TUIC 分享链接必须被明确拒绝，不得静默降级到其他协议或直连；引用 TUIC 的配置启动时必须失败并给出稳定错误码。这是产品边界，不是缺陷。

### 4. 节点 bootstrap 泄漏

只有代理节点主机名允许本地解析；目标域名必须由节点远程解析。本地解析节点主机名会向本机网络与上游 DNS 解析器暴露该主机名及“有人正在连接它”。被访问的目标域名不因此泄漏。

### 5. 跨系统限制

宿主绑定的显示属性、字体枚举、时区与语言都来自宿主，不能虚构为另一种系统。跨系统画像不是 v1 能力：`platform` 类指纹与宿主不一致时必须显式标注不支持，不得静默改成宿主值，否则会产生互相矛盾的信号。

### 6. 共享引擎故障域

Xray-core 以共享出站方式运行，多档案复用同一引擎进程与出站池。引擎崩溃或重启会影响全部引用它的档案，连接瞬断后需要重建；引用计数归零才回收，单个档案停止不会让引擎退出。

## 8. 当前缺口

本节只列**还没有证据**的项。已经落地的能力不在此列，它们由 CI 与标注的脚本持续校验。

### 8.1 阻断发布

- **发布链已落地，公开仍卡在两处只有维护者能完成的登记**：`release.yml` 现在会创建 draft reservation、在 `macos-15-intel` 上交叉编译 aarch64 并 AdHoc 签名 DMG、生成 SBOM、按 digest 推送并提升 GHCR 镜像、为 DMG/许可包/seccomp/AppArmor/SBOM/容器 digest 生成 artifact attestation，并在同一 draft 上写入 `release-identity.json`。`release` 仍拒绝公开，除非两件事同时成立：`deploy/updater.pubkey` 已在仓库且 `latest.json` 通过它的签名校验；draft 正文里有绑定**当前** DMG SHA-256 的手动首次启动/升级记录。缺一即 `updater-public-key-missing` 或 `manual-test-missing` 失败，不存在半公开状态。
- **DMG 不含嵌套内核，这是与 §3.4 的一处刻意差异**：宿主在运行期从数据目录 `kernels/<version>/<platform>/` 解析内核（`src-tauri/src/state.rs`），所以发布包只有应用本体（`build-bundle.sh --nested none`），没有可逐个签名的嵌套 Chromium。发布会同时下载并校验钉住的 fingerprint-chromium 148 与 Xray v26.11.9 darwin/arm64 资产（`scripts/release/macos-assets.mjs`），把归档作为发布资产随包提供并纳入 attestation；§3.4 按嵌套内核写的签名步骤因此暂时不适用。
- **arm64 托管 runner 容量受限，发布不再依赖它（2026-12-15 由 0.1.0 的三次尝试确定）**：`runs-on: macos-15` 三次尝试里两次在排队约 15 分钟后以 `cancelled` 结束，注释为 `The job was not acquired by Runner of type hosted even after multiple attempts`，另一次拿到了机器并成功产出原生 aarch64 DMG——所以这不是"不可用"，而是拿得到与拿不到全看容量。发布不能押在这个队列上，因此改为在 `macos-15-intel` 上 `rustup target add aarch64-apple-darwin` 后交叉编译，并由 `file` 断言产物是 arm64——判据落在字节上，不落在宿主上；DMG 名称仍是 `Mien_<version>_aarch64.dmg`，因为包里确实是 aarch64。`macos desktop` 同样跑 `macos-15-intel`，PERF-001 与 PKG-002 的判据都与架构无关。
- **生产镜像双构建已有证据、门禁也消费它；未实现的是发布动作本身**：`reproducibility.yml` 有两对 job，第二对构建 `Dockerfile.server` 本体（真实 fingerprint-chromium 与 Xray 归档、`cargo zigbuild` 交叉编译、`--target server`）并比对 digest；六次独立干净构建得到同一 digest，过程与参数见 [`spikes/docker/evidence/reproducibility.log`](spikes/docker/evidence/reproducibility.log)。`ci-main.yml` 的 `repro` job 按提交调用该 workflow，`compare-production` 只在 digest 相等时才写出 `PASS production_image_digest_equal_across_two_independent_builders`；这行与 `selftest.sh` 的 `PASS` 行同格式，经 `gate-evidence` 进入 `release-gate-<sha>`，所以 `PRD-ACC-010` 现在包含 Docker 这一半。digest 不相等或该 job 未跑时，这条 ID 是 `missing`，不会被默认成通过。`PRD-ACC-010` 的后半句由 `release.yml` 承担：`docker-amd64` 把这一次构建的字节按 digest 推入 GHCR，`promote-docker` 只把该 digest 提升到版本 tag 并回读确认，`stage-release` 与 `attest` 再把它和 DMG、SBOM、许可包与两份 seccomp/AppArmor 宿主文件一起写进 identity 与 attestation。
- **更新通道未配置**：`scripts/release/updater-signature.mjs` 只验证清单签名、拒绝未签名与降级包（`PKG-003` 的来源），`release` 已把它当作公开前的硬门禁，因此 `deploy/updater.pubkey` 不存在时发布会停在 `updater-public-key-missing`。产品侧仍缺 `tauri-plugin-updater` 依赖与 `tauri.conf.json` 的 updater 配置，也就是说即使签了清单，客户端也不会自动升级。
- **正式法律评审与第三方许可闭合**：项目许可为 Apache-2.0，仓库根 `LICENSE`、`NOTICE`、`LICENSES/` 已生成，且由 `xtask licenses --check`（`xtask check` 的一部分，在 `contracts` job 运行）强制校验。仍未完成的是正式法律评审，以及 [`THIRD-PARTY.md`](THIRD-PARTY.md) §6.5 记录的容器镜像 digest、包级许可证证据、精确上游许可证文本与现有安全例外。
- **merge queue 与 tag ruleset 未配置**：`main` 的 branch protection 已要求 `required` 检查通过；没有 merge queue，也没有只允许 release App 绕过 creations 的 tag ruleset。

### 8.2 已落地（曾记为缺口）

- `.github/workflows/` 的 `ci-main`、`ci-pr`、`ci-reusable`、`release`、`security`、`reproducibility` 已入库；branch protection 要求 `required`；draft reservation 由 `release.yml` 的 `resolve-target`/`reserve` 承担。
- M0 的 Xray、内核、Docker、代理矩阵、网络与运行时 spike 均已执行，证据在 `docs/spikes/` 下各自目录的 `evidence/`。
- `NOTICE` 与 `LICENSES/` 已实际构建，并由 `xtask licenses --check` 与 `scripts/license-check.mjs` 守住。
- `scripts/release/macos-adhoc.sh` 已对着真实工具跑，不再只靠 stub 自检：`build-bundle.sh` 用真实 release 二进制组装 `Mien.app` 并逐目标签名，`codesign --verify --deep --strict`、`Signature=adhoc`、`flags=...runtime` 与角色级 entitlement 断言都由真实 `codesign` 回答，PASS 行进入 `gate-evidence/` 供 `PKG-001` 使用。
- 生产镜像的双构建已落地并相等：`Dockerfile.server` 会写随机与时间相关字节的地方（apt/dpkg 日志、`ldconfig` 的 `aux-cache`、dbus 的 `machine-id`、fontconfig 缓存）在层内清掉并加断言；两个独立 builder 连续三次重跑得到同一 manifest digest。探针那对保留，回答的是固定 Debian snapshot 下的参数集问题。

## 9. 参考

- [`CI.md`](CI.md)
- [`RELEASE-POLICY.md`](RELEASE-POLICY.md)
- [`TEST-PLAN.md`](TEST-PLAN.md)
- [`THIRD-PARTY.md`](THIRD-PARTY.md)
- [`SECURITY.md`](SECURITY.md)
- [`ROADMAP.md`](ROADMAP.md)
- [`adr/0010-adhoc-macos-distribution.md`](adr/0010-adhoc-macos-distribution.md)
- [`adr/0011-manual-release-identity.md`](adr/0011-manual-release-identity.md)
- [`contracts/manifests/`](contracts/manifests/)

## 10. 本仓库待配置项

以下项目是发布入口可用前的人工配置或 CI 约束；在全部完成前，不得把 release workflow 当作公开发布入口。

- **CI — 不绑定受保护 environment**：`release.yml` 的每个 job 都没有 `environment:`，所以凭据只能放在仓库级 secrets。`.github/release-environment-secrets.json` 声明本仓库允许出现的名字，`check-secrets` 拒绝任何 Apple 凭据与未声明的名字；Apple 代码签名不需要 secret，本仓库只使用 AdHoc 签名。
- **人工（wizard）— 更新签名密钥**：用 [`scripts/release/updater-keygen.sh`](../scripts/release/updater-keygen.sh) 在仓库外生成密钥，把公钥提交为 `deploy/updater.pubkey`，私钥与口令作为仓库 secrets `TAURI_SIGNING_PRIVATE_KEY` 与 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 写入。绝不提交或打印私钥。
- **CI — 更新清单签名（PKG-003）**：`macos-arm64` 在 `build-bundle.sh` 之后用固定版本 `@tauri-apps/cli@2.11.0`（与 `@tauri-apps/api` 同版）对 `.app.tar.gz` 签名，把结果写回 `latest.json` 的 `darwin-aarch64.signature`，再用 `updater-signature.mjs` 验证；签名器由 `TAURI_SIGNING_PRIVATE_KEY` 与 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 两个环境变量取密钥，密钥不上命令行。`deploy/updater.pubkey` 不在仓库时该步骤如实跳过并留下警告，`release` 在 `updater-public-key-missing` 上 fail closed；公钥已提交但私钥 secret 缺失时该 job 直接失败，不会产出未签名清单。
- **CI — `promote-docker` 只提升**：它从 staged 记录读 digests，用 `imagetools create` 把已验证 digest 提到版本 tag，并回读确认 tag 解析到同一 digest；它不重新构建、不覆盖别的 digest，也不接触 tag 之外的任何发布状态。
- **人工（wizard）— tag 保护**：配置两套针对 `v*` 的 ruleset：创建规则启用 Restrict creations，仅受保护 release App 可绕过；不可变规则启用 Restrict updates 与 Restrict deletions，bypass 为空。管理员、App 与 `GITHUB_TOKEN` 都不得改写或删除已存在 tag。
- **CI — tag 与 release 边界**：workflow_dispatch 是唯一入口；`resolve-target`/`reserve` 固化 source SHA 与 reservation，只有最后的 `release` job 创建或验证 `vX.Y.Z` tag；`reserve` 只创建非 `v*` 的 draft，`promote-docker` 只动 GHCR tag。除了这一处，任何 job 都不得创建 tag 或公开 Release（`release-workflow.test.mjs` 断言发布步骤只出现在一个 job 里）。
- **人工（wizard）— DMG 放行**：在干净 macOS 13+ 机器下载同一 run 的 DMG 与 `SHA256SUMS`，先校验 SHA-256，再按发布说明手动首次启动和升级；将结果和被测 DMG SHA-256 写入 draft 正文，PATCH 时连同 `tag_name` 一起发送，否则 GitHub 会把 draft 的 tag 重置为 `untagged-*`，使这个 reservation 无法再被找回（`reservation-tag-invalid`）。通过“系统设置 → 隐私与安全性 → 仍要打开”或 `xattr -dr com.apple.quarantine /Applications/Mien.app` 放行；不得关闭系统级 Gatekeeper。任何重建 DMG 都要求重新测试。
- **CI — 发布前门禁**：只有当前 DMG 的人工测试、GATE-001、artifact attestation、更新清单签名、checksums、identity 与 Docker promotion 全部绑定同一 source/digest 后，才允许公开 Release。这条顺序由 `release.yml` 执行：`release` 的 `needs` 覆盖 `gate-release`、`attest`、`promote-docker`、`stage-release`，且公开前还要过 `check-manual-test` 与 `updater-signature.mjs`。
