# agent-vm 阻塞记录

时间：2026-11-29

## 现象

```
agent_vm.ts --session-id mien-prd-goal-20261129 acquire
→ startup_reconcile_required
   message: control service is not ready for admission
   status: { effective_lease: false, guest_available: false, native_status: "absent", state: "absent" }
   metrics_summary: { in_flight_operations: 0, pending_operations: { item_count: 1 }, historical_unknown_operations: { item_count: 10 }, reclaim_required: ... }
```

控制面本身正常：`doctor` 报 `protocol 4`、`v1.12.20`、`up: true`。

## 影响

`PRD-FR-033`（容器内跑通）、`PRD-FR-034`（容器内有头启动）、`PRD-FR-035`（noVNC）、`PRD-FR-063`（局域网不可达）以及代理 mock 矩阵需要 agent-vm，暂时无法取得执行环境。

## 未采取的动作

宿主机有 1 个 pending operation 与 10 个 historical unknown operations。`admin reconcile-session` 的真实 apply 属于宿主基础设施维护，需要独立授权；我没有执行 apply，也没有对宿主的 Incus 状态做任何改动。

## 可解除方式

由宿主维护者执行有界 reconcile（`admin reconcile-session --explain` 给出的 next_action），或在确认 pending operation 内容后 apply。解除后这台会话即可 acquire。
