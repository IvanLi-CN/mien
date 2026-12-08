//! 停止顺序：优先正常退出；超时后整个进程组被 `SIGKILL`。
//!
//! 假内核是 `/bin/sh` 脚本，但进程组、信号与等待都是真的——这里验证的是
//! `stop_process` 的进程组语义，不需要 Chromium。`manifest_sandbox_kind =
//! "none"` 声明脚本无法沙箱，Linux 的命名空间闸门因此放行。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mien_core::domain::profile::ProfileId;
use mien_core::runtime::probe::{process_alive, process_group_alive};
use mien_core::runtime::{RestartPolicy, RuntimeOptions, RuntimeState, RuntimeSupervisor};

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

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path
}

fn options(binary: &Path, root: &Path, runtime_id: &str, timeout: Duration) -> RuntimeOptions {
    let digest = mien_core::kernel::registry::binary_sha256(binary).expect("digest");
    let mut options = RuntimeOptions::new(
        runtime_id,
        ProfileId::new(),
        binary,
        digest,
        root.join(runtime_id),
    );
    options.manifest_sandbox_kind = "none".into();
    options.sandbox = unsandboxed_server_gate();
    options.direct = true;
    options.restart = RestartPolicy::none();
    options.stop_timeout = timeout;
    options
}

async fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "stub never signalled readiness: {path:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("mien-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("root");
    root
}

/// VER-RUNTIME-011：协作的内核在宽限内退出，不触发 `SIGKILL`。
#[test]
fn a_cooperative_kernel_stops_gracefully_before_the_deadline() {
    let rt = runtime();
    let root = root("stop-graceful");
    let marker = root.join("cooperative.ready");
    let binary = script(
        &root,
        "cooperative.sh",
        &format!(
            "#!/bin/sh\ntrap 'exit 0' TERM\n: >'{marker}'\nwhile :; do sleep 1; done\n",
            marker = marker.display()
        ),
    );
    let supervisor = RuntimeSupervisor::new(&root);

    let snapshot = rt
        .block_on(supervisor.start(options(&binary, &root, "graceful", Duration::from_secs(5))))
        .expect("fake kernel starts");
    let pid = snapshot.pid.expect("pid");
    rt.block_on(wait_for(&marker));

    let (stopped, outcome) = rt
        .block_on(supervisor.stop_with_outcome("graceful"))
        .expect("stop");
    assert!(!outcome.forced, "a cooperative exit must not be forced");
    assert_eq!(stopped.state, RuntimeState::Stopped);
    assert!(!process_alive(pid), "the kernel must be gone");
    assert!(!process_group_alive(pid as i32), "the group must be gone");

    let _ = std::fs::remove_dir_all(&root);
}

/// VER-RUNTIME-011：忽略 `SIGTERM` 的内核耗尽宽限后，整个进程组（包括它自己
/// 启动的子进程）都被 `SIGKILL`；只杀直接子进程会让后台子进程变成孤儿。
#[test]
fn a_kernel_that_ignores_sigterm_is_force_killed_with_its_whole_group() {
    let rt = runtime();
    let root = root("stop-forced");
    let ready = root.join("stubborn.ready");
    let child_pid_file = root.join("stubborn.child");
    let binary = script(
        &root,
        "stubborn.sh",
        &format!(
            "#!/bin/sh\n\
             trap '' TERM INT\n\
             sh -c 'trap \"\" TERM INT; while :; do sleep 1; done' &\n\
             echo $! >'{child}'\n\
             : >'{ready}'\n\
             while :; do sleep 1; done\n",
            child = child_pid_file.display(),
            ready = ready.display()
        ),
    );
    let supervisor = RuntimeSupervisor::new(&root);

    let snapshot = rt
        .block_on(supervisor.start(options(
            &binary,
            &root,
            "stubborn",
            Duration::from_millis(300),
        )))
        .expect("fake kernel starts");
    let pid = snapshot.pid.expect("pid");
    rt.block_on(wait_for(&ready));
    let child_pid: u32 = std::fs::read_to_string(&child_pid_file)
        .expect("child pid")
        .trim()
        .parse()
        .expect("numeric pid");
    assert!(
        process_alive(child_pid),
        "the background child must be running"
    );

    let (stopped, outcome) = rt
        .block_on(supervisor.stop_with_outcome("stubborn"))
        .expect("stop");
    assert!(
        outcome.forced,
        "a kernel that ignores SIGTERM is force-killed"
    );
    assert_eq!(stopped.state, RuntimeState::Stopped);
    assert!(!process_alive(pid), "the kernel must be gone");
    assert!(
        !process_alive(child_pid),
        "the whole process group must be terminated, including background children"
    );
    assert!(!process_group_alive(pid as i32), "the group must be gone");

    let _ = std::fs::remove_dir_all(&root);
}
