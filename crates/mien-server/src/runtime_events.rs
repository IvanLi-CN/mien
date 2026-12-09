//! 运行时状态转移的落库与事件流（`REQ-RUNTIME-002`）。
//!
//! 监督器只维护进程内状态与事件；它不知道数据库，也没有请求在等监视循环的
//! 结果。这里订阅每一条被接受的转移：
//!
//! - 追加 `runtime.<state>` 到 `event_log`，外部观察者据此重建状态。事件类型
//!   已在契约枚举里（`docs/contracts/events.schema.json`），不需要改表。
//! - 监视循环产生的终态（`stopped`/`crashed`/`failed`）用现有的
//!   [`profiles::persist_stopped`] 写回 `runtimes`，同一事务里释放代理引用。
//!   控制面路径（启动/停止请求）自己在请求里写终态行，重复写会与请求的事务
//!   竞争，因此只处理 [`TransitionSource::Monitor`]。
//!
//! 订阅器是通道发送端：`publish` 只做一次入队，SQLite 写入由一条专用线程顺序
//! 消费，因此事件顺序与转移顺序一致，也不会阻塞监督器的轮询。

use std::sync::Arc;

use mien_core::runtime::{
    RuntimeSnapshot, RuntimeSupervisor, RuntimeTransition, RuntimeTransitionSink, TransitionSource,
};
use sqlx::SqlitePool;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::events::store::{self, EventLimits};
use crate::profiles;

/// 监督器到消费者的通道；`send` 不阻塞。
struct ChannelSink {
    sender: UnboundedSender<RuntimeTransition>,
}

impl RuntimeTransitionSink for ChannelSink {
    fn publish(&self, transition: &RuntimeTransition) {
        // 队列无界：生命周期事件只有每次转移一条，消费端落后也不会丢事件。
        let _ = self.sender.send(transition.clone());
    }
}

/// 订阅监督器的转移，返回带订阅者的监督器。
pub fn install(supervisor: RuntimeSupervisor, pool: SqlitePool) -> RuntimeSupervisor {
    let (sender, receiver) = unbounded_channel();
    let limits = EventLimits::default();
    match std::thread::Builder::new()
        .name("mien-runtime-events".into())
        .spawn(move || consume(pool, limits, receiver))
    {
        Ok(_) => supervisor.with_sink(Arc::new(ChannelSink { sender })),
        Err(error) => {
            tracing::warn!(
                %error,
                "cannot start the runtime event consumer; monitor transitions will not reach the database"
            );
            supervisor
        }
    }
}

/// 顺序消费转移；线程在监督器（发送端）全部释放后退出。
///
/// 消费循环必须一直留在 `block_on` 里：池只有 1 个连接，连接归还由 sqlx 的
/// 后台任务完成，单线程运行时只有在被驱动时才会执行它。线程空闲时若退出
/// `block_on`，最后一次归还永远不执行，池会耗尽。
fn consume(
    pool: SqlitePool,
    limits: EventLimits,
    mut receiver: UnboundedReceiver<RuntimeTransition>,
) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        tracing::warn!("cannot build the runtime event consumer runtime");
        return;
    };
    runtime.block_on(async move {
        while let Some(transition) = receiver.recv().await {
            record(&pool, &limits, &transition).await;
        }
    });
}

/// 追加一条事件；监视循环的终态再写回 `runtimes`。
async fn record(pool: &SqlitePool, limits: &EventLimits, transition: &RuntimeTransition) {
    let snapshot = &transition.snapshot;
    if let Err(error) = store::append(
        pool,
        limits,
        snapshot.state.event_name(),
        &event_payload(snapshot, transition.detail.as_deref()),
    )
    .await
    {
        tracing::warn!(
            runtime_id = %snapshot.runtime_id,
            error = ?error,
            "cannot append the runtime transition event"
        );
    }
    if transition.source != TransitionSource::Monitor || !snapshot.state.is_terminal() {
        return;
    }
    if let Err(error) = profiles::persist_stopped(pool, &snapshot.profile_id, snapshot).await {
        tracing::warn!(
            runtime_id = %snapshot.runtime_id,
            profile_id = %snapshot.profile_id,
            code = error.code.as_str(),
            "cannot persist the monitor-settled runtime"
        );
    }
}

/// `docs/contracts/events.schema.json#/$defs/runtimeEvent` 的闭包载荷。
fn event_payload(snapshot: &RuntimeSnapshot, detail: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "runtime_id": snapshot.runtime_id,
        "profile_id": snapshot.profile_id,
        "state": snapshot.state,
        "mode": snapshot.mode,
        "isolation": snapshot.isolation,
        "direct": snapshot.direct,
        "reduced_assurance": snapshot.reduced_assurance,
        "ua_scope": snapshot.ua_scope,
        "proxy_port": snapshot.proxy_port,
        "exit_code": snapshot.exit_code,
        "error_code": snapshot.error_code,
        "detail": detail,
    })
}
