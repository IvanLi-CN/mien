# Docker 验收（在 agent-vm 内执行）

用户要求的验证方式：Docker 行为在 agent-vm 里手动实测。

## 环境

| 项 | 值 |
| --- | --- |
| 主机 | agent-vm 105，control `1.12.22`，protocol 4 |
| 会话 | `mien-prd-goal-20261129` |
| Docker | `29.10.0` |
| 资源 | 2 vCPU，4 GiB，155 GiB 可用 |
| 基础镜像 | `debian@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e`（Debian 12.15，glibc 2.36） |
| 资产 | chromium `70d23983…bda717f4`、xray `b651f7e1…ed95f82`，两者都与清单一致 |

## 实测结果

### 1. 完整镜像构建（PRD-FR-033）

```
deploy/docker/build.sh --assets-dir /workspace/assets --tag mien-server:probe
```

```
build: image=mien-server:probe image_id=sha256:d3a93e8282640ad438418c44766033b4f75b371024c8f04251dbb3a2ba6e871b
```

镜像内 `/opt/mien` 为 341 MiB（内核 + Xray + web UI + seccomp 审计副本）。

### 2. 容器运行（PRD-FR-033 / 034）

```
docker run -d --name mien-probe --shm-size=1g -p 18787:8787 mien-server:probe
```

30 秒后：

```
Up 30 seconds (healthy)
display=ready name=:99 geometry=1920x1080x24
mien-server listening bind=0.0.0.0:8787
GET /healthz status=200
GET /readyz status=200
```

| 检查 | 结果 |
| --- | --- |
| 非 root | `docker exec mien-probe id -u` → `10001` |
| 静态 UI | `GET /` → `200` |
| 健康检查 | `GET /healthz` → `200`（Docker 自身判定 `healthy`） |
| 就绪检查 | `GET /readyz` → `200` |
| 虚拟显示 | `DISPLAY=:99 xdpyinfo` → X.Org 1.21.1.7，`1920x1080x24` |

## 过程中修掉的两个真实缺陷

### GLIBC 不匹配

在 VM 宿主编译出的二进制要求 glibc 2.39，而镜像是 Debian 12 的 2.36，容器启动即退出：

```
/lib/x86_64-linux-gnu/libc.so.6: version `GLIBC_2.39' not found
```

正确做法是在 `rust:1-bookworm` 容器里编译，与应用镜像同一 glibc。

### `/tmp/.X11-unix` 未创建

以非 root 运行时 Xvfb 无法建 socket：

```
_XSERVTransmkdir: ERROR: euid != 0, directory /tmp/.X11-unix will not be created
```

`entrypoint.sh` 现在每次启动都确保该目录存在且可写，缺失时直接失败并说明原因，而不是让显示静默不可用。

## 未覆盖

容器内的**真实有头浏览器启动**（创建档案 → 启动内核 → 窗口在 Xvfb 上出现）尚未实测。镜像里有内核与 Xray，但这一步需要走控制面 API 完成认证、创建档案与启动，属于下一步。
