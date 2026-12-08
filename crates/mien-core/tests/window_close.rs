//! 关闭窗口（内核正常退出）不得被当成崩溃重启。
//!
//! 用脚本代替内核：`exit 0` 模拟用户关窗，`exit 3` 模拟崩溃。两者都不需要
//! 真实 Chromium，因此在任何机器上都能跑。

use mien_core::domain::profile::ProfileId;
use mien_core::runtime::{RestartPolicy, RuntimeOptions, RuntimeState, RuntimeSupervisor};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// 写一个立即以 `code` 退出的脚本，并返回它的路径。
/// 测试用服务端门禁：显式 `ALLOW_UNSANDBOXED=1` 且包含性探针通过。
///
/// 脚本内核无法沙箱（清单写 `sandbox_kind: none`），真实部署里只有显式无沙箱
/// 开关加包含性探针才会启动；这些用例测的是运行时行为，不是沙箱本身。
fn unsandboxed_server_gate() -> mien_core::runtime::SandboxGate {
    fn pass(_: &str) -> Result<(), mien_core::CoreError> {
        Ok(())
    }
    mien_core::runtime::SandboxGate::server(true, Some(std::sync::Arc::new(pass)))
}

fn script(dir: &Path, name: &str, code: i32) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\nexit {code}\n")).expect("write script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

fn options(binary: &Path, root: &Path, runtime_id: &str) -> RuntimeOptions {
    let digest = mien_core::kernel::registry::binary_sha256(binary).expect("digest");
    let mut options = RuntimeOptions::new(
        runtime_id,
        ProfileId::new(),
        binary,
        digest,
        root.join(runtime_id),
    );
    // 脚本没有 seatbelt 后代；清单为 `none` 时监督器不作沙箱断言。
    options.manifest_sandbox_kind = "none".into();
    options.sandbox = unsandboxed_server_gate();
    options.direct = true;
    options.restart = RestartPolicy::bounded();
    options
}

async fn wait_until<F>(mut check: F)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 用户关窗 -> `stopped`，且有界重启不得介入。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clean_exit_is_treated_as_closing_the_window() {
    let root = std::env::temp_dir().join(format!("mien-clean-exit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("root");
    let binary = script(&root, "closes-itself.sh", 0);
    let supervisor = RuntimeSupervisor::new(&root);

    let _ = supervisor.start(options(&binary, &root, "clean")).await;

    wait_until(|| {
        supervisor
            .state("clean")
            .is_some_and(|snapshot| snapshot.state == RuntimeState::Stopped)
    })
    .await;

    let state = supervisor.state("clean").expect("clean snapshot");
    assert_eq!(
        state.state,
        RuntimeState::Stopped,
        "a clean exit must settle on stopped, not crashed or restarted"
    );
    assert_eq!(state.exit_code, Some(0));

    // 重启阶梯会延迟 1s 后重开；确保它没有发生。
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let after = supervisor.state("clean").expect("after snapshot");
    assert_eq!(after.state, RuntimeState::Stopped, "must not restart");
    assert!(after.pid.is_none(), "no process may be spawned again");

    let restarts = supervisor
        .events()
        .into_iter()
        .filter(|event| event.payload.runtime_id == "clean" && event.kind == "runtime.starting")
        .count();
    assert_eq!(restarts, 1, "the kernel must be spawned exactly once");

    let _ = std::fs::remove_dir_all(&root);
}

/// 自行崩溃 -> `crashed`，且（有界策略下）会被重开一次。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nonzero_exit_still_counts_as_a_crash() {
    let root = std::env::temp_dir().join(format!("mien-nonzero-exit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("root");
    let binary = script(&root, "crashes.sh", 3);
    let supervisor = RuntimeSupervisor::new(&root);

    let _ = supervisor.start(options(&binary, &root, "crash")).await;

    // 有界重启会反复拉起这个脚本；等它耗尽后落到 failed，或至少出现过 crashed。
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut saw_crashed = false;
    while Instant::now() < deadline {
        if let Some(snapshot) = supervisor.state("crash") {
            if snapshot.state == RuntimeState::Crashed {
                saw_crashed = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(saw_crashed, "a non-zero exit must be reported as crashed");

    let _ = std::fs::remove_dir_all(&root);
}
