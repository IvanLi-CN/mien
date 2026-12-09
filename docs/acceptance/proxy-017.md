# 服务端无沙箱包含性与沙箱页面回环探测（VER-PROXY-017）

- 日期：2026-12-09
- 环境：agent-vm 105，session `mien-proxy017-20261209`，8 vCPU / 12 GiB / 40 GiB，Docker 29.10.0
- 目标：补上 `VER-PROXY-017` 的两处缺口——服务端无沙箱「内核身份不可达管理 API」探测，以及服务端沙箱布局的页面回环探测。

## 1. 服务端无沙箱包含性

命令：

```sh
cargo test -p mien-server --test containment_api -- --nocapture --test-threads=1
```

（`MIEN_XRAY_BIN` 指向 fixture 校验过的 v26.11.9 Xray。）

## 2. 服务端沙箱页面探针

命令：

```sh
bash fixtures/network/ipv6/run.sh
```

fixture 在同一 harness 容器里先跑 IPv6-only egress 用例，再跑：

```sh
network_canary a_page_in_the_server_sandbox_cannot_reach_the_engine_management_api --nocapture --test-threads=1
```

内核由产品的 `StartProfile` 以 `SandboxGate::server(false, None)` 启动（headless、服务端门禁、容器内 Chromium 命名空间沙箱）；测试要求 `isolation=enforced`，并复用桌面用例的页面断言：控制面 gRPC 可达、页面能读回环 HTTP 控制端点、页面到管理 API 无 2xx 且无响应体。

## 实测输出

### 服务端包含性

```text
[ver-proxy-017] server=unsandboxed management_api=127.0.0.1:37061 kernel_identity=reachable verdict=SANDBOX_UNAVAILABLE
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.68s
```

同 UID 子进程先连上了真实管理 API，随后默认 `ServerContainment` 以 `SANDBOX_UNAVAILABLE` 拒绝启动。单元层：

```text
profiles::containment::tests::a_reachable_management_api_is_never_contained ... ok
profiles::containment::tests::an_unreachable_management_api_falls_through_to_the_file_probe ... ok
profiles::containment::tests::a_non_loopback_management_api_cannot_be_confirmed ... ok
runtime::sandbox::tests::the_server_gate_hands_the_management_api_to_the_probe ... ok
```

### 服务端沙箱页面探针

```text
running 1 test
test a_page_in_the_server_sandbox_cannot_reach_the_engine_management_api ... server probe: api_port=37489 inbounds=1 control=http://127.0.0.1:38571/mien-loopback-control management=http://127.0.0.1:37489/mien-page-probe
page: control={"body":"{\"peer\":\"127.0.0.1\",\"family\":\"IPv4\",\"host\":\"127.0.0.1:38571\"}","outcome":"response","status":200} management={"error":"TypeError: Failed to fetch","outcome":"error"} responses=[] failures=[("http://127.0.0.1:37489/mien-page-probe", "net::ERR_INVALID_HTTP_RESPONSE blocked=")]
[ver-proxy-017] page=no-usable-response management_api=127.0.0.1:37489 control=ok
ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 6 filtered out; finished in 48.10s

PASS server_page_probe
RESULT PASS evidence=.../ipv6-egress-test.log ... server_page=.../server-page-probe.log
```

测试内部先断言 `started.snapshot.isolation == Isolation::Enforced`，所以这条输出同时证明容器内的 Chromium 命名空间沙箱被产品启动路径确认。

同一次 `run.sh` 的 IPv6-only egress 用例也通过（`ipv6-egress: page=MIEN-IPV6-OK ... peers={"fd00:dead:beef::11"}`，`PASS no_direct_ipv6_packets_harness_to_target`）。

## 证明了什么

1. **服务端无沙箱包含性**：默认 `ServerContainment` 不再只读机密文件。`profiles::start` 把共享引擎的管理 API 地址交给 `SandboxGate`，探针先以内核身份（默认部署与内核同 UID）连接；同 UID 子进程确实连上了真实 Xray 管理 API，探针随即返回 `SANDBOX_UNAVAILABLE`，启动被拒绝。管理 API 不可达时探针继续检查 `/data/secrets/master.key` 与数据库，不会把「端口关闭」当成全部边界；非回环管理 API 也失败关闭。
2. **服务端沙箱页面探针**：同一套页面断言在服务端布局运行。内核由 `StartProfile` 以 `SandboxGate::server(false, None)` 启动，`isolation=enforced`，页面能读到回环 HTTP 控制端点（正向控制），但对真实 gRPC 管理 API 只得到 `net::ERR_INVALID_HTTP_RESPONSE`：没有 `Network.responseReceived`、没有 2xx、没有响应体。
3. **桌面页面探针的覆盖不变**：桌面与服务端用例共用 `assert_page_cannot_reach_management_api`，桌面用例只保留启动方式差异；本次没有在 harness 内重跑桌面用例，因为它是 headful 且 harness 没有 X 服务器，桌面用例仍由 CI 的 `kernel tests` job 在 Xvfb 下执行。

## 不证明什么

- 不证明产品 HTTP 控制面、数据库或服务端清单准入：页面探针直接调用 `StartProfile`，并使用容器实际携带的 Linux 清单。
- 不证明独立 UID/网络边界部署的通过路径：默认 `ServerContainment` 与内核同 UID，管理 API 可达即拒绝；独立边界部署必须注入自己的探针（`AppState::with_containment`），本 fixture 没有模拟该部署。
- 不证明页面不能用运行档案入站做本地 HTTP 代理：这是 T-15/T-27 已接受的残余风险；本探针只证明页面拿不到管理 API 的可用响应。

## CI 与台账

- `proxy e2e` job 新增 `Server containment management-API probe` 步骤（`cargo test -p mien-server --test containment_api`）。
- 同一 job 的 `IPv6-only egress fixture` 步骤现在也运行服务端沙箱页面探针。
- 本记录只来自 agent VM；CI 尚未实际运行，因此 `VER-PROXY-017` 保持 `pending`。
