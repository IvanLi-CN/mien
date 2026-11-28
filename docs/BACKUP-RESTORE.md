# 数据目录备份与恢复

数据根（`MIEN_DATA_ROOT`，默认 `/data` 或应用支持目录）下的全部内容构成一个可恢复单元。

## 必须一起备份的内容

| 路径 | 内容 | 缺失后果 |
| --- | --- | --- |
| `mien.db` | 档案、分组、标签、代理、运行时记录、事件日志 | 全部配置丢失 |
| `secrets/master.key` | 主密钥，0600 | **代理凭据无法解密**，等价于凭据全丢 |
| `profiles/<id>/` | 每档案的浏览器数据目录 | 会话、Cookie、本地存储在档丢失 |
| `kernels/<version>/<platform>/` | 解包后的内核 | 启动失败（安装记录指向它） |
| `xray/` | 协议引擎可执行文件 | 代理启动失败 |

`mien.db` 与 `secrets/master.key` 必须**成对**备份：只有库没有密钥时，代理行还在但凭据读不出来，系统会以 `PROXY_ENGINE_NOT_READY` 拒绝启动。

## 备份

停机备份（一致）：

```sh
# 先停服务，确保 WAL 已检查点并落盘
systemctl stop mien-server   # 或 docker stop mien

tar -C "$MIEN_DATA_ROOT" -czf mien-backup-$(date +%Y%m%d).tar.gz \
    mien.db mien.db-wal mien.db-shm secrets profiles kernels xray
```

运行中备份：SQLite 必须用在线备份接口，不能直接复制文件（复制可能拿到撕裂的页）。

```sh
sqlite3 "$MIEN_DATA_ROOT/mien.db" ".backup '/tmp/mien.db.snapshot'"
```

其余目录可在运行中复制；`profiles/` 在停止对应档案后再复制才不会丢失未落盘的浏览器状态。

## 恢复

1. 停服务。
2. 把旧数据根整体改名留证：`mv /data /data.before-restore`。
3. 解开备份到新的 `/data`。
4. 修权限：`chown -R 10001:10001 /data && chmod 0700 /data/secrets && chmod 0600 /data/secrets/master.key`。
5. 启动服务。

## 恢复后的完整性判据

启动日志必须同时满足：

- 迁移版本与备份时一致（`schema version=N`）；
- `runtime reconciliation finished` 出现，且 `count` 与备份时的运行中档案数一致或为 0（进程已随停机消失）；
- `GET /readyz` 返回 200；
- 任一绑定了代理的档案能成功启动——这验证主密钥真的能解密凭据。

最后一条是关键：它同时证明库、密钥与引擎三者配套。任何一项缺失都会在启动时报稳定错误码而不是静默降级。
