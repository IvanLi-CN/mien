//! 桌面宿主的退出路径：停止全部受监督内核，再让进程退出。
//!
//! `REQ-RUNTIME-006` 要求应用退出时受监督进程被停止或明确转为孤儿清理。桌面宿主
//! 不另写一份关闭逻辑：它调用服务端同一份
//! [`mien_server::shutdown::stop_runtimes`]，每行走 `RuntimeSupervisor::stop`
//! （`stopping` → 完整停止序列 → `stopped`），预算由
//! `MIEN_SHUTDOWN_TIMEOUT_SECS` 给出（默认 10s，1..=60s），与 `mien-server`
//! 的关闭预算同源。
//!
//! Tauri 在窗口关闭与 `app.exit` 两条路径上分别发出 `ExitRequested` 与 `Exit`，
//! 因此这里用一次性闸门：先到的那个事件执行关闭，后到的直接返回。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mien_server::shutdown::{ShutdownReport, stop_runtimes};

use crate::state::AppState;

/// 退出关闭的一次性闸门。
#[derive(Debug, Default)]
pub struct ExitShutdown {
    ran: AtomicBool,
}

impl ExitShutdown {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 执行一次关闭遍历；已经执行过时返回 `None`。
    ///
    /// `budget` 由调用方给出（`main` 在启动时读取一次），`sweep` 是实际的停止
    /// 动作：生产路径是 [`ExitShutdown::sweep`]，测试用它观察钩子收到的预算。
    pub fn run<F>(&self, budget: Duration, sweep: F) -> Option<ShutdownReport>
    where
        F: FnOnce(Duration) -> ShutdownReport,
    {
        if self.ran.swap(true, Ordering::SeqCst) {
            tracing::debug!("exit shutdown already ran; ignoring a repeated exit event");
            return None;
        }
        let report = sweep(budget);
        tracing::info!(
            attempted = report.attempted,
            stopped = report.stopped.len(),
            unfinished = report.unfinished.len(),
            aborted = report.aborted,
            "exit shutdown finished"
        );
        Some(report)
    }

    /// 生产路径：落下闸门、停止全部受监督内核、写回 `stopped`、关闭数据库池。
    ///
    /// 顺序与 `mien-server` 的 `serve_with_shutdown` 一致；桌面宿主没有 `axum`
    /// 排空阶段，所以从闸门直接进入停止遍历。
    pub fn sweep(&self, state: &AppState, budget: Duration) -> Option<ShutdownReport> {
        self.run(budget, |budget| {
            // 与服务的关闭路径一样先拒绝新启动：在途 IPC 请求不得再拉起内核。
            state.supervisor().begin_shutdown();
            tauri::async_runtime::block_on(async {
                let report = stop_runtimes(state.supervisor(), Some(state.pool()), budget).await;
                // 进程退出前关掉池，让 WAL 收尾；与 `serve_with_shutdown` 的第三段
                // 相同。
                state.pool().close().await;
                report
            })
        })
    }
}
