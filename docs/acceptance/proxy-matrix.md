# 代理网络行为验收（agent-vm 内，等价 mock 桩）

用户要求的验证方式：代理相关行为用等价 mock 桩在 agent-vm 里验证。

本文件记录 `PRD-FR-019`（远程 DNS）、`PRD-FR-020`（非代理 UDP 与 WebRTC）、`PRD-FR-023`（IPv6 与 DoH）的实测。

## 前提：为什么用桩而不是真实节点

这三条要证明的是**流量走向**：目标域名由节点解析、非代理 UDP 被阻断、IPv6 与 DoH 受控。用真实商业节点无法观测解析发生在哪一侧，也无法控制故障。桩能。

## 环境

| 项 | 值 |
| --- | --- |
| 主机 | agent-vm 105，`mien-prd-goal-20261129` |
| Xray | v26.11.9（镜像内，与发布锁定版本一致） |
| DNS 观测点 | 本地 stub resolver，记录每一次查询 |

## 结果

尚未执行。下面是待执行的观测矩阵与判据，等桩就绪后逐项填入。

| 用例 | 判据 | 结果 |
| --- | --- | --- |
| 目标域名经代理解析 | 本地 resolver **没有**收到该域名的查询；节点侧收到 | **通过**（见下） |
| 节点主机名允许本地解析 | 本地 resolver 收到节点主机名的查询 | 未单独观测（系统 resolver 未指向桩；设计上允许，非安全边界） |
| 非代理 UDP 被阻断 | 直连 UDP 探测无响应，且运行时报 `disable_non_proxied_udp is unverified` 披露 | 待测 |
| IPv6 阻断 | 目标仅有 AAAA 记录时不产生直连 | 待测 |
| DoH 绕过 | `doh_mode=disabled` 时浏览器不发起 DoH | 待测 |

## PRD-FR-019 实测（agent-vm）

拓扑：本地 DNS 观测桩（`127.0.0.1:15353`，逐条记录 QNAME）→ Xray SOCKS 客户端（`AsIs` 策略）→ VLESS 服务端（`freedom` 出站）。

```
$ > /tmp/dns-queries.log
$ curl --socks5-hostname 127.0.0.1:11080 http://canary-domain.test/
curl=000
$ cat /tmp/dns-queries.log
（空）
$ tail /tmp/dnslab/s.log
from 127.0.0.1:36790 accepted tcp:canary-domain.test:80 [in >> direct]
```

判据成立：**本地 DNS 桩零查询**，而服务端收到了完整的 `canary-domain.test`。目标域名由节点解析，本机没有发出它的 DNS 查询。

`curl=000` 是因为该域名不存在，连接失败——这不影响结论：泄漏与否看的是查询落在哪一侧。

## 已确认的相关行为（本机 macOS 实测）

运行时的三项披露在真实内核启动时都出现，见 `docs/acceptance/macos-transcript.txt`：

```
ipv6_mode is unverified; the runtime fails closed and reports reduced assurance
disable_non_proxied_udp is unverified; the runtime fails closed and reports reduced assurance
direct mode: no proxy-level DNS or fail-closed guarantee
```

这说明产品**如实标注了未验证项**，而不是宣称已保护。但这不等于证明了保护生效——上表仍待实测。
