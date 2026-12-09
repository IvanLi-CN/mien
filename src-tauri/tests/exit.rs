//! 退出路径：`RunEvent::ExitRequested`/`Exit` 的钩子必须用有界预算停掉受监督内核。
//!
//! 两个用例分别覆盖判据的两半：
//! - 钩子把调用方给出的预算原样交给关闭遍历，且只执行一次；
//! - 同一函数停止一个真实受监督进程：进程消失、运行时记录落到 `stopped`，
//!   应用退出后不留下内核。
//!
//! 假内核与 `mien-server` 的 `shutdown_stop` 用例相同：脚本声明无法沙箱，必须
//! 显式走服务端无沙箱例外才能被监督器拉起。这里测的是退出路径是否停干净进程，
//! 不是桌面端的沙箱准入（`sandbox_kind=none` 在桌面端仍被拒绝，见
//! `REQ-RUNTIME-014` 的用例）。

#[path = "../src/lifecycle.rs"]
#[allow(dead_code)]
mod lifecycle;
#[path = "../src/state.rs"]
#[allow(dead_code)]
mod state;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lifecycle::ExitShutdown;
use mien_core::domain::profile::ProfileId;
use mien_core::runtime::probe::process_alive;
use mien_core::runtime::{RuntimeOptions, RuntimeState, SandboxGate};
use mien_server::shutdown::ShutdownReport;
use state::AppState;
use tempfile::tempdir;

/// 服务端门禁：显式无沙箱开关 + 包含性探针。脚本内核在真实部署里只能这样启动。
fn unsandboxed_server_gate() -> SandboxGate {
    fn pass(_: &str) -> Result<(), mien_core::CoreError> {
        Ok(())
    }
    SandboxGate::server(true, Some(Arc::new(pass)))
}

/// 假内核：循环睡住，收到 SIGTERM 正常退出。
fn fake_kernel(dir: &Path) -> PathBuf {
    let path = dir.join("hold.sh");
    std::fs::write(&path, "#!/bin/sh\nwhile :; do sleep 1; done\n").expect("kernel script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path
}

#[test]
fn the_exit_hook_passes_the_budget_and_sweeps_only_once() {
    let hook = ExitShutdown::new();
    let seen = Arc::new(std::sync::Mutex::new(None));
    let recorder = Arc::clone(&seen);
    let report = hook.run(Duration::from_secs(3), move |budget| {
        *recorder.lock().expect("recorder") = Some(budget);
        ShutdownReport::default()
    });
    assert_eq!(report, Some(ShutdownReport::default()));
    assert_eq!(
        *seen.lock().expect("recorder"),
        Some(Duration::from_secs(3)),
        "the hook must hand the caller's budget to the shutdown sweep"
    );
    // `ExitRequested` 与 `Exit` 都会到达；第二次不得再跑一遍关闭。
    assert!(
        hook.run(Duration::from_secs(9), |_| {
            panic!("a repeated exit event must not sweep again")
        })
        .is_none()
    );
}

#[test]
fn the_exit_hook_stops_the_supervised_kernel_without_residue() {
    let directory = tempdir().expect("temporary directory");
    let root = directory.path().join("data");
    let state = AppState::open_at_with_kernel(&root, None).expect("host state");
    let kernel = fake_kernel(&root);
    let profile_id = ProfileId::new();
    let runtime_id = format!("rt-{}", profile_id.0);
    let data_dir = root.join(format!("profiles/{}", profile_id.0));
    std::fs::create_dir_all(&data_dir).expect("profile data dir");

    let mut options = RuntimeOptions::new(
        runtime_id.as_str(),
        profile_id.clone(),
        &kernel,
        mien_core::kernel::registry::binary_sha256(&kernel).expect("kernel digest"),
        &data_dir,
    );
    options.manifest_sandbox_kind = "none".into();
    options.sandbox = unsandboxed_server_gate();
    options.launch_args = vec!["--no-first-run".into()];

    tauri::async_runtime::block_on(state.supervisor().start(options)).expect("stub kernel starts");
    let pid = state
        .supervisor()
        .state(&runtime_id)
        .expect("runtime record")
        .pid
        .expect("kernel pid");
    assert!(process_alive(pid), "the stub kernel must be running");

    let hook = ExitShutdown::new();
    let report = hook
        .sweep(&state, Duration::from_secs(5))
        .expect("the exit hook sweeps once");
    assert_eq!(report.attempted, 1, "{report:?}");
    assert!(
        report.is_complete(),
        "the kernel must stop within the budget: {report:?}"
    );
    assert_eq!(report.stopped, vec![profile_id.0.clone()]);

    // 监督器的回收任务活在同一运行时里；等它把子进程从进程表里摘掉。
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !process_alive(pid),
        "the application exit path must not leave a supervised kernel behind"
    );

    let snapshot = state
        .supervisor()
        .state(&runtime_id)
        .expect("runtime record");
    assert_eq!(snapshot.state, RuntimeState::Stopped);
    assert!(snapshot.pid.is_none(), "a stopped record keeps no pid");
    assert!(
        !data_dir.join("runtime.json").exists(),
        "the exit path must remove the runtime lease"
    );
    assert!(
        hook.sweep(&state, Duration::from_secs(5)).is_none(),
        "a repeated exit event must not sweep again"
    );
}
