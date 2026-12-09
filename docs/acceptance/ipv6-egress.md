# IPv6-only 代理出口实测（VER-FP-017 / VER-PROXY-011）

- 日期：2026-12-09
- 环境：agent-vm 105，session `mien-ipv6-ver-20261209`，镜像 `Ubuntu 24.04 Rust privileged · v1.5.4`，8 vCPU / 16 GiB / 60 GiB，Docker 29.10.0
- 命令：`bash fixtures/network/ipv6/run.sh`
- 结果：`RESULT PASS`，`script_status=0`
- VM 证据目录：`/workspace/worktrees/mien-ipv6-ver/src/target/ipv6-assets/`
  - `ipv6-egress-test.log`：测试与断言输出
  - `ipv6-egress-hits.jsonl`：IPv6-only 目标记录的每个页面请求及来源
  - `ipv6-egress.pcap`：proxied 阶段 harness→target 的抓包（0 包）
  - `node.log`：受控 Xray 节点的 `accepted tcp:[fd00:dead:beef::12]:8080` 路由日志
  - `runtime-base.id`：复用的生产 runtime-base 镜像 id

## 拓扑

```text
harness fd00:dead:beef::10
  real fingerprint Chromium (headless)
  -> 127.0.0.1:<proxy_port> Mien runtime HTTP inbound
  -> shared Xray engine -> VLESS -> node fd00:dead:beef::11:4433
  -> freedom -> target fd00:dead:beef::12:8080
```

目标只绑定 `[::]` 并设置 `IPV6_V6ONLY`，所以 IPv4 无法到达它；harness 与目标在同一 IPv6 网络，直接路径实际可达。测试先由 harness 用 `curl -6` 直连目标，证明直接路径与目标日志都工作，然后清空日志并开始抓包，再启动代理档案。

## 实测输出（节选）

```text
== direct control ==
PASS direct_control_reached_the_ipv6_target
PASS direct_control_was_recorded_from_the_harness_source
== proxied page ==
running 1 test
test a_proxied_profile_reaches_an_ipv6_only_page_without_a_direct_connection ... preflight_argv=["--user-data-dir=/tmp/mien-ipv6-7/profiles/01M9D66CP00000000000000007", "--fingerprint=3275529998", "--fingerprint-platform=linux", "--fingerprint-platform-version=6.8.0", "--fingerprint-brand=Edge", "--fingerprint-brand-version=148.0.0.0", "--fingerprint-hardware-concurrency=12", "--lang=en-US", "--accept-lang=en-US,en", "--timezone=America/Los_Angeles", "--window-size=1280,720", "--headless=new"]
ipv6-egress: page=MIEN-IPV6-OK proxy_port=33549 cdp_port=34797 hits=4 peers={"fd00:dead:beef::11"}
ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 50.76s

PASS no_direct_ipv6_packets_harness_to_target
PASS node_log_shows_the_ipv6_target_hop
target_hits=4
PASS page_and_subresources_reached_the_target
PASS no_direct_connection_from_the_harness
PASS all_page_requests_arrived_from_the_node peers=fd00:dead:beef::11
PASS ipv6_egress_test
RESULT PASS evidence=/workspace/worktrees/mien-ipv6-ver/src/target/ipv6-assets/ipv6-egress-test.log hits=/workspace/worktrees/mien-ipv6-ver/src/target/ipv6-assets/ipv6-egress-hits.jsonl pcap=/workspace/worktrees/mien-ipv6-ver/src/target/ipv6-assets/ipv6-egress.pcap node_log=/workspace/worktrees/mien-ipv6-ver/src/target/ipv6-assets/node.log
script_status=0
```

`ipv6-egress-hits.jsonl` 中的四条记录（页面、样式表、脚本、favicon）`peer` 全部是 `fd00:dead:beef::11`；没有一条来自 harness 的 `fd00:dead:beef::10`。`ipv6-egress.pcap` 在 proxied 阶段没有捕获到任何 `src fd00:dead:beef::10 and dst fd00:dead:beef::12` 的 IPv6 包。

## 这证明了什么

1. 代理档案走产品自己的 `StartProfile` 路径：Linux 清单的 `doh_mode=disabled`/`ipv6_mode=block` 为 `Declared`，真实 fingerprint Chromium 以 `--proxy-server=http://127.0.0.1:<port>` 启动，页面通过回环 HTTP 入站与共享 Xray 引擎加载。
2. IPv6-only 目标确实收到了页面及其子资源，且来源是受控节点；页面标题、CSS 计算值与脚本写入的 DOM 标记都经 CDP 读回，所以不是只看 HTTP 状态。
3. proxied 阶段没有 harness→target 的 IPv6 包，也没有 harness 来源的目标请求；直接控制请求证明该路径本来可达，抓包与目标日志不是「看不见」。
4. 节点自己的日志出现 `accepted tcp:[fd00:dead:beef::12]:8080` 的入站到 freedom 跳转。

## 这不证明什么

- 不经过产品控制面、数据库或服务端清单准入：测试直接调用 `StartProfile` 并显式加载容器实际使用的 Linux 清单；服务端 `pinned()` 清单选择问题不在本 fixture 的范围。
- 不覆盖 UDP/WebRTC 对其他主机的直连；抓包只覆盖 harness→target 这一对地址。WebRTC 的 `disable_non_proxied_udp` 由启动路径与 `network_canary` 覆盖。
- 不覆盖节点自身不能代理 IPv6 的分支；该分支是 `unsupported` 清单在代理启动前返回 `KERNEL_UNSUPPORTED`，由 `VER-FP-017` 的单元测试覆盖。
- 测试档案是 `headless`，所以运行时的 `reduced_assurance=true` 来自 headless 的 UA 限制，不是代理控制缺失；网络控制本身在 `LaunchPlan` 中是 `Declared`。

## CI

`.github/workflows/ci-reusable.yml` 的 `proxy e2e` job 在原有代理测试之后新增 `IPv6-only egress fixture` 步骤，安装 `tcpdump` 并执行同一个 `run.sh`。脚本在 Docker daemon 未启用 IPv6 时会写入 `daemon.json` 并重启 Docker，因此只适用于一次性 runner 或 agent VM。该步骤尚未在 CI 实际运行；按 `IMPLEMENTATION.md` 的台账规则，`VER-FP-017` 与 `VER-PROXY-011` 保持 `pending`，直到 CI 真实跑过。
