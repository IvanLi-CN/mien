//! Mien 桌面宿主：窗口、IPC、钥匙串、自动更新的装配点（`docs/ARCHITECTURE.md` §4）。
//!
//! 启动时按 `MIEN_DATA_ROOT`（或 `~/Library/Application Support/Mien`）打开数据库、
//! 跑迁移并装配运行时监督器；任何一个失败都阻止窗口出现，避免半装配状态。
//! 命令适配（`<domain>_<action>`）在 `commands.rs`，权限在 `capabilities/default.json`。

// 发布构建后不弹出 Windows 控制台窗口。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// 优化构建必须带 `bundle`，否则 Tauri 仍去请求 `devUrl`，产物在无 dev server 的
// 机器上是白屏。开发构建不带该 feature，从 Vite 加载并保留热更新。
#[cfg(all(not(debug_assertions), not(feature = "bundle")))]
compile_error!(
    "release builds require --features bundle (embeds frontendDist); without it the window is blank"
);

mod commands;
mod lifecycle;
mod state;

use tauri::Manager;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mien_desktop=info,tauri=warn".into()),
        )
        .init();

    let app = tauri::Builder::default()
        .setup(|app| {
            let state = state::AppState::open()?;
            // Reconciliation must run before the first start request: only rows
            // whose command line is attributable are terminated, everything else
            // keeps its port lease (REQ-RUNTIME-012).
            let holder = app.handle().clone();
            let data_root = state.data_root().display().to_string();
            let schema_version = state.schema_version();
            tauri::async_runtime::spawn(async move {
                let state = holder.state::<state::AppState>();
                match state.reconcile().await {
                    Ok(rows) => tracing::info!(
                        data_root,
                        schema_version,
                        reconciled = rows.len(),
                        "runtime reconciliation finished"
                    ),
                    Err(error) => {
                        tracing::warn!(data_root, %error, "runtime reconciliation failed")
                    }
                }
            });
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::events_list,
            commands::kernels_expectation,
            commands::kernels_list,
            commands::kernel_install,
            commands::kernel_capabilities,
            commands::kernel_record_executable,
            commands::kernel_activate,
            commands::deployment_settings,
            commands::profiles_list,
            commands::profiles_get,
            commands::profiles_create,
            commands::profiles_update,
            commands::proxies_list,
            commands::proxies_create,
            commands::proxies_get,
            commands::proxies_update,
            commands::proxies_delete,
            commands::profiles_duplicate,
            commands::profiles_archive,
            commands::profiles_restore,
            commands::profiles_delete,
            commands::profiles_export,
            commands::profiles_import,
            commands::proxies_import_link,
            commands::proxies_check,
            commands::runtime_start,
            commands::runtime_stop,
            commands::runtime_status,
            commands::profile_logs,
            commands::audit_events,
        ])
        .build(tauri::generate_context!())
        .expect("mien-desktop 启动失败");

    // 退出时必须停掉受监督内核（REQ-RUNTIME-006）：`ExitRequested` 与 `Exit`
    // 都可能到达，一次性闸门保证只跑一遍关闭。预算在启动时读一次，退出路径
    // 不再解析环境变量。
    let budget = mien_server::shutdown::shutdown_budget();
    let shutdown = lifecycle::ExitShutdown::new();
    app.run(move |handle, event| {
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) {
            let state = handle.state::<state::AppState>();
            shutdown.sweep(state.inner(), budget);
        }
    });
}
