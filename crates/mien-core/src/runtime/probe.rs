//! 启动前探针：内核完整性、macOS 沙箱、CDP 与进程归属。

use std::{path::Path, time::Duration};

use crate::{
    error::{CoreError, ErrorCode},
    runtime::state::Isolation,
};

fn kernel_missing() -> CoreError {
    CoreError::validation(ErrorCode::KernelNotFound, "kernel executable is missing")
}

fn cdp_timeout() -> CoreError {
    CoreError::validation(
        ErrorCode::RuntimeCdpTimeout,
        "CDP endpoint did not become ready",
    )
}

fn sandbox_unavailable(message: &str) -> CoreError {
    CoreError::validation(ErrorCode::SandboxUnavailable, message)
}

/// 校验解包后的内核可执行文件，而不是发布资产摘要。
pub fn verify_kernel(path: &Path, expected_sha256: &str) -> Result<(), CoreError> {
    if !path.is_file() {
        return Err(kernel_missing());
    }
    let bytes = std::fs::read(path).map_err(|_| kernel_missing())?;
    let actual = crate::proxy::keys::sha256(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if actual != expected_sha256.to_ascii_lowercase() {
        return Err(CoreError::validation(
            ErrorCode::KernelChecksumMismatch,
            "kernel executable digest does not match the install record",
        ));
    }
    Ok(())
}

/// macOS 的有头运行时必须能确认 seatbelt；无法确认即拒绝启动。
pub fn probe_macos_sandbox(manifest_sandbox_kind: &str) -> Result<Isolation, CoreError> {
    if std::env::consts::OS != "macos" || manifest_sandbox_kind != "seatbelt" {
        return Err(sandbox_unavailable(
            "Chromium sandbox could not be confirmed on this host",
        ));
    }
    if !Path::new("/usr/bin/sandbox-exec").is_file() {
        return Err(sandbox_unavailable(
            "Chromium sandbox could not be confirmed on this host",
        ));
    }
    Ok(Isolation::Enforced)
}

/// Linux: confirm Chromium's namespace sandbox on the running tree.
///
/// The browser process stays in the namespaces it was started in; sandboxed
/// zygotes and renderers live in a private user and pid namespace with a seccomp
/// filter. One such descendant is the evidence. Any failure to read `/proc` is
/// `Unknown`, which callers must treat as fail-closed.
///
/// The baseline is the browser process itself, not PID 1. What the criterion
/// asks is whether a descendant left *the browser's* namespaces; PID 1 was only
/// ever a stand-in for that, and it is unreadable to an unprivileged process on
/// a containerized runner (`/proc/1/ns/*` belongs to init), which made every
/// such host report `Unknown` and refuse to start. Reading `/proc/<root_pid>/ns`
/// needs no privileges beyond owning the process, so it answers the same
/// question on every host.
#[cfg(target_os = "linux")]
pub fn probe_linux_isolation(root_pid: u32) -> Isolation {
    let (Some(init_user), Some(init_pid)) = (ns_link(root_pid, "user"), ns_link(root_pid, "pid"))
    else {
        return Isolation::Unknown;
    };
    for pid in descendants(root_pid) {
        let (Some(user), Some(pid_ns)) = (ns_link(pid, "user"), ns_link(pid, "pid")) else {
            continue;
        };
        if (user != init_user || pid_ns != init_pid) && seccomp_mode(pid) == Some(2) {
            return Isolation::Enforced;
        }
    }
    Isolation::Unsandboxed
}

#[cfg(target_os = "linux")]
fn ns_link(pid: u32, name: &str) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/ns/{name}"))
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
}

#[cfg(target_os = "linux")]
fn seccomp_mode(pid: u32) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("Seccomp:"))
        .and_then(|value| value.trim().parse().ok())
}

/// Field 4 of `/proc/<pid>/stat`; the command name may contain spaces and
/// parentheses, so parse after the last `)`.
#[cfg(target_os = "linux")]
fn parse_ppid(stat: &str) -> Option<u32> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next();
    fields.next()?.parse().ok()
}

#[cfg(target_os = "linux")]
fn descendants(root_pid: u32) -> Vec<u32> {
    let mut parents = std::collections::HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        if let Some(ppid) = parse_ppid(&stat) {
            parents.insert(pid, ppid);
        }
    }
    let mut result = Vec::new();
    let mut frontier = vec![root_pid];
    while let Some(current) = frontier.pop() {
        for (pid, ppid) in &parents {
            if *ppid == current && *pid != current {
                result.push(*pid);
                frontier.push(*pid);
            }
        }
    }
    result
}

/// Linux fail-closed gate: poll briefly for sandboxed descendants, then refuse.
#[cfg(target_os = "linux")]
pub async fn require_linux_isolation(root_pid: u32) -> Result<Isolation, CoreError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        match probe_linux_isolation(root_pid) {
            Isolation::Enforced => return Ok(Isolation::Enforced),
            Isolation::Unknown => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(sandbox_unavailable(
                        "Chromium sandbox state could not be read from /proc",
                    ));
                }
            }
            Isolation::Unsandboxed => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(sandbox_unavailable(
                        "Chromium namespace sandbox is not active",
                    ));
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// `namespace` 机制的三条启动前证据所在路径。
const MAX_USER_NAMESPACES: &str = "/proc/sys/user/max_user_namespaces";
const UNPRIVILEGED_USERNS_CLONE: &str = "/proc/sys/kernel/unprivileged_userns_clone";
const APPARMOR_RESTRICT_USERNS: &str = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";

/// Linux：在 spawn 之前确认命名空间沙箱可用。
///
/// 启动前没有运行树可读，但清单声明的 `namespace` 机制有三个可观测前提：
///
/// 1. 本进程树已经处在强制 seccomp 过滤下（`Seccomp: 2`）。Docker 的
///    `--security-opt seccomp=` 对容器内所有进程生效，内核继承它；没有过滤器的
///    宿主不满足清单与 `SECURITY.md` 5.5 的「seccomp 为必选项」。
/// 2. 非特权用户命名空间被允许：`max_user_namespaces` 大于 0，Ubuntu 的
///    `unprivileged_userns_clone` 与 AppArmor 的 `apparmor_restrict_unprivileged_userns`
///    没有把机制关掉（sysctl 文件不存在时视为内核没有该限制）。
/// 3. 机制真的能工作：一个只调用 `unshare(CLONE_NEWUSER|CLONE_NEWPID)` 的子进程必须
///    成功。Chromium zygote 用的正是这对命名空间，所以它同时覆盖 sysctl、LSM 与容器
///    配置，是唯一不依赖运行树的证据。
///
/// 任何一条不成立都返回 `SANDBOX_UNAVAILABLE`；调用方必须在创建代理资源与子进程之前
/// 调用它。
#[cfg(target_os = "linux")]
pub fn probe_linux_sandbox_host() -> Result<(), CoreError> {
    let seccomp = seccomp_mode(std::process::id());
    let sysctls: Vec<(&str, Option<String>)> = [
        MAX_USER_NAMESPACES,
        UNPRIVILEGED_USERNS_CLONE,
        APPARMOR_RESTRICT_USERNS,
    ]
    .into_iter()
    .map(|path| (path, std::fs::read_to_string(path).ok()))
    .collect();
    linux_sandbox_verdict(seccomp, &sysctls, namespace_probe())
        .map_err(|detail| sandbox_unavailable(&detail))
}

/// 把三条观测拼成结论。纯函数，测试可以直接喂合成值。
pub fn linux_sandbox_verdict(
    seccomp: Option<u32>,
    sysctls: &[(&str, Option<String>)],
    namespace_ok: bool,
) -> Result<(), String> {
    match seccomp {
        Some(2) => {}
        Some(mode) => {
            return Err(format!(
                "the process tree is not under a seccomp filter (Seccomp={mode})"
            ));
        }
        None => return Err("the seccomp mode of the process tree could not be read".to_owned()),
    }
    for (path, value) in sysctls {
        let Some(value) = value.as_deref().map(str::trim) else {
            continue;
        };
        // 用比较而不是 match：`match` 里的常量路径是绑定模式，会把每条规则
        // 悄悄变成通配，规则之间还会互相覆盖。
        let allowed = if *path == MAX_USER_NAMESPACES {
            value.parse::<u64>().is_ok_and(|limit| limit > 0)
        } else if *path == UNPRIVILEGED_USERNS_CLONE {
            value == "1"
        } else if *path == APPARMOR_RESTRICT_USERNS {
            value == "0"
        } else {
            true
        };
        if !allowed {
            return Err(format!(
                "{path}={value} does not permit the namespace sandbox"
            ));
        }
    }
    if !namespace_ok {
        return Err(
            "an unprivileged user and pid namespace could not be created on this host".to_owned(),
        );
    }
    Ok(())
}

/// 在一个一次性子进程里试建 `CLONE_NEWUSER|CLONE_NEWPID`。
///
/// 子进程只调用 `unshare` 与 `_exit`，两者都是 async-signal-safe，因此多线程
/// 宿主里 fork 之后不做任何分配。等待有上限：探针卡住不得拖住启动。
#[cfg(target_os = "linux")]
fn namespace_probe() -> bool {
    // SAFETY: `fork` is the syscall under test's precondition; the child only
    // calls `unshare` and `_exit`, and the parent only waits on its own child.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return false;
    }
    if pid == 0 {
        // SAFETY: single syscall in the forked child, no allocation or locks.
        let created = unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWPID) };
        // SAFETY: `_exit` terminates the child without running destructors.
        unsafe { libc::_exit(if created == 0 { 0 } else { 1 }) };
    }
    let deadline = std::time::Instant::now() + Duration::from_millis(500);
    let mut status = 0;
    loop {
        // SAFETY: `pid` is our child and `status` is a valid out pointer.
        let reaped = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if reaped == pid {
            return libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0;
        }
        if reaped < 0 {
            return false;
        }
        if std::time::Instant::now() >= deadline {
            // SAFETY: the child is ours and has not been reaped yet.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            // SAFETY: blocking reap of the same child so it cannot linger.
            unsafe { libc::waitpid(pid, &mut status, 0) };
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 读取 Chromium 的 `DevToolsActivePort`，并确认端口只在 loopback 可连。
pub async fn wait_for_cdp(user_data_dir: &Path, timeout: Duration) -> Result<u16, CoreError> {
    wait_for_cdp_while(user_data_dir, timeout, || true).await
}

/// 同 [`wait_for_cdp`]，但内核已经退出时立刻返回超时错误。
///
/// 一个退出的进程不会再写 `DevToolsActivePort`。继续等满预算只会把崩溃报成
/// 「超时」，并让调用方白等整段预算（`KERNEL-009` 的浸泡就是这样空转了十秒）。
/// `still_alive` 由调用方给出：探针不认识进程模型，只负责等文件。
pub async fn wait_for_cdp_while(
    user_data_dir: &Path,
    timeout: Duration,
    mut still_alive: impl FnMut() -> bool,
) -> Result<u16, CoreError> {
    let deadline = tokio::time::Instant::now() + timeout;
    let path = user_data_dir.join("DevToolsActivePort");
    loop {
        if tokio::time::Instant::now() >= deadline || !still_alive() {
            return Err(cdp_timeout());
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Some(port) = text
                .lines()
                .next()
                .and_then(|line| line.trim().parse::<u16>().ok())
            {
                if port != 0 {
                    let connected = tokio::net::TcpStream::connect(("127.0.0.1", port)).await;
                    if connected.is_ok() {
                        return Ok(port);
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// 读取进程命令行，仅用于安全归属判断；不能确认时返回 false。
pub fn process_belongs_to(pid: u32, binary: &Path, runtime_id: &str) -> bool {
    let output = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output();
    let Ok(output) = output else { return false };
    let command = String::from_utf8_lossy(&output.stdout);
    command.contains(&binary.to_string_lossy().to_string()) && command.contains(runtime_id)
}

pub fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let result = unsafe { libc::kill(pid as i32, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Whether the group holds a process that is not a zombie.
///
/// `kill(-pgid, 0)` also succeeds for an unreaped zombie, so a group whose only
/// members are defunct must not keep a port lease or force `stopping`. The scan
/// goes through `ps -axo pgid=,stat=` because BSD `ps -g` selects by *group
/// name* on macOS and silently returns nothing for a numeric pgid.
pub fn process_group_has_live(pgid: i32) -> bool {
    let output = match std::process::Command::new("ps")
        .args(["-axo", "pgid=,stat="])
        .output()
    {
        Ok(output) => output,
        Err(_) => return process_group_alive(pgid),
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let group = fields.next()?.parse::<i32>().ok()?;
            let stat = fields.next().unwrap_or_default();
            Some((group, stat))
        })
        .any(|(group, stat)| group == pgid && !stat.starts_with('Z'))
}

pub fn process_group_alive(pgid: i32) -> bool {
    #[cfg(unix)]
    {
        let result = unsafe { libc::kill(-pgid, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
        false
    }
}

/// 进程组里还活着的渲染进程数量。
///
/// macOS 上 Chromium 关掉最后一个窗口后主进程通常仍在跑（Dock 里还留着），
/// 它的渲染子进程却会全部退出。`0` 就是"用户关掉了所有窗口"的可观察证据，
/// 不依赖 CDP，也不依赖辅助功能权限（REQ-RUNTIME-021）。
pub fn renderer_count(pgid: i32) -> usize {
    let output = match std::process::Command::new("ps")
        .args(["-axo", "pgid=,command="])
        .output()
    {
        Ok(output) => output,
        Err(_) => return 0,
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| {
            let mut fields = line.split_whitespace();
            let group = fields.next().and_then(|g| g.parse::<i32>().ok());
            group == Some(pgid) && line.contains("--type=renderer")
        })
        .count()
}

pub fn signal_process_group(pgid: i32, force: bool) {
    #[cfg(unix)]
    unsafe {
        let _ = libc::kill(-pgid, if force { libc::SIGKILL } else { libc::SIGTERM });
    }
    #[cfg(not(unix))]
    let _ = (pgid, force);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn parses_ppid_around_spaces_and_parentheses() {
        assert_eq!(parse_ppid("42 (a (b) c) S 7 42"), Some(7));
        assert_eq!(parse_ppid("1 (init) S 0 1"), Some(0));
        assert_eq!(parse_ppid("bad"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn self_probe_reads_seccomp_status() {
        if let Some(mode) = seccomp_mode(std::process::id()) {
            assert!(mode <= 2, "unexpected seccomp mode {mode}");
        }
    }

    /// 基准必须是**本进程**的命名空间，而不是 PID 1。
    ///
    /// PID 1 的 `/proc/1/ns/*` 属于 init，非特权进程读不到；曾经用它作基准，
    /// 结果每个容器化 runner 都判成 `Unknown` 并 fail-closed 拒绝启动，真内核
    /// 用例从来没有跑起来过。这里断言自读成功，锁住「不返回 Unknown」。
    #[cfg(target_os = "linux")]
    #[test]
    fn isolation_baseline_is_readable_from_an_unprivileged_process() {
        let pid = std::process::id();
        assert!(
            ns_link(pid, "user").is_some() && ns_link(pid, "pid").is_some(),
            "an unprivileged process must be able to read its own ns links; \
             if this fails, the probe cannot establish a baseline and will \
             fail closed on every host"
        );
        // 自读得到基准后，本进程没有离开自己的命名空间也没有 seccomp 过滤，
        // 所以结论只能是 `Unsandboxed`，不能是 `Unknown`。
        assert_ne!(
            probe_linux_isolation(pid),
            Isolation::Unknown,
            "a readable baseline must never degrade to Unknown"
        );
    }

    /// 只数渲染进程：它消失而主进程还在，就是"用户关掉了最后一个窗口"。
    #[cfg(target_os = "macos")]
    #[test]
    fn renderer_count_reads_only_renderer_children() {
        let pgid = unsafe { libc::getpgrp() };
        // 当前进程组里没有 `--type=renderer`，期望 0。
        assert_eq!(renderer_count(pgid), 0);
    }

    #[test]
    fn missing_kernel_has_stable_code_in_message() {
        let error = verify_kernel(Path::new("/definitely/missing/kernel"), "00").unwrap_err();
        assert_eq!(error.code(), ErrorCode::KernelNotFound);
        assert_eq!(error.code_str(), "KERNEL_NOT_FOUND");
    }

    /// REQ-RUNTIME-014：Linux 启动前证据的三条缺一不可。
    #[test]
    fn the_linux_namespace_verdict_requires_seccomp_userns_and_a_working_probe() {
        let permissive: &[(&str, Option<String>)] = &[
            (
                "/proc/sys/user/max_user_namespaces",
                Some("63000\n".to_owned()),
            ),
            ("/proc/sys/kernel/unprivileged_userns_clone", None),
            (
                "/proc/sys/kernel/apparmor_restrict_unprivileged_userns",
                Some("0\n".to_owned()),
            ),
        ];
        assert_eq!(linux_sandbox_verdict(Some(2), permissive, true), Ok(()));

        let no_filter = linux_sandbox_verdict(Some(0), permissive, true).unwrap_err();
        assert!(no_filter.contains("seccomp"), "{no_filter}");
        assert!(linux_sandbox_verdict(None, permissive, true).is_err());

        let no_userns = [("/proc/sys/user/max_user_namespaces", Some("0\n".to_owned()))];
        let error = linux_sandbox_verdict(Some(2), &no_userns, true).unwrap_err();
        assert!(error.contains("max_user_namespaces=0"), "{error}");

        let apparmor = [(
            "/proc/sys/kernel/apparmor_restrict_unprivileged_userns",
            Some("1\n".to_owned()),
        )];
        assert!(
            linux_sandbox_verdict(Some(2), &apparmor, true)
                .unwrap_err()
                .contains("apparmor_restrict_unprivileged_userns=1")
        );

        // sysctl 允许但机制实际不工作：结论仍是拒绝，不靠读数猜。
        let error = linux_sandbox_verdict(Some(2), permissive, false).unwrap_err();
        assert!(error.contains("could not be created"), "{error}");
    }
}

/// Outcome of the start probe over the running kernel's command line
/// (PRD-FR-023).
///
/// A missing control or an unreadable command line both mean the control is not
/// observably in effect; the caller must refuse rather than downgrade it to a
/// disclosure and continue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkProbe {
    /// Every expected network-control argument is present in the real command line.
    Verified,
    /// The kernel is running without some of the expected network controls.
    Missing(Vec<String>),
    /// The command line could not be read on this host.
    Unreadable,
}

/// Verify the running kernel's command line against the launch plan.
///
/// A launch with no expected network-control arguments is `Verified` without
/// reading the process: there is nothing to compare. Otherwise the caller must
/// treat both `Missing` and `Unreadable` as a refusal.
pub fn probe_network_controls(root_pid: u32, expected: &[String]) -> NetworkProbe {
    verdict(process_argv(root_pid), expected)
}

/// 把一次 argv 读取结果变成结论。读取器只是 `/proc` 或 `ps` 的薄封装，
/// 真正决定「已生效 / 缺失 / 读不到」的是这里，因此它单独可测。
fn verdict(argv: Option<Vec<String>>, expected: &[String]) -> NetworkProbe {
    let expected: Vec<&String> = expected
        .iter()
        .filter(|flag| is_network_control(flag))
        .collect();
    if expected.is_empty() {
        return NetworkProbe::Verified;
    }
    let Some(actual) = argv else {
        return NetworkProbe::Unreadable;
    };
    let missing: Vec<String> = expected
        .into_iter()
        .filter(|flag| !actual.iter().any(|value| value == *flag))
        .cloned()
        .collect();
    if missing.is_empty() {
        NetworkProbe::Verified
    } else {
        NetworkProbe::Missing(missing)
    }
}

/// 只有与 IPv6、DoH、非代理 UDP 或代理路径相关的开关参与比对。
fn is_network_control(flag: &str) -> bool {
    let name = flag.trim_start_matches('-').to_ascii_lowercase();
    name.split('=').next().is_some_and(|name| {
        name.contains("ipv6")
            || name.contains("dns-over-https")
            || name.contains("doh")
            || name.contains("non-proxied-udp")
            || name.contains("non_proxied_udp")
            || name.contains("webrtc-ip-handling-policy")
            || name == "host-resolver-rules"
            || name == "proxy-server"
    })
}

/// Write and verify the two profile preferences that carry network controls.
///
/// Chromium 148 has no DoH or IPv6 argv switch. DoH is disabled through
/// `dns_over_https.mode` in the profile's `Local State`, and WebRTC's
/// non-proxied UDP is disabled through `webrtc.ip_handling_policy` in
/// `Default/Preferences`. Both are read by the browser at startup, before the
/// network service is created, so writing them before spawn is the control.
/// The read-back is the probe: a preference that cannot be observed as written
/// is not a control and the launch is refused.
pub fn enforce_network_prefs(
    profile_root: &Path,
    doh_disabled: bool,
    disable_non_proxied_udp: bool,
) -> Result<(), CoreError> {
    if doh_disabled {
        write_pref(
            profile_root,
            "Local State",
            &["dns_over_https", "mode"],
            serde_json::Value::String("off".into()),
        )?;
    }
    write_pref(
        profile_root,
        "Default/Preferences",
        &["webrtc", "ip_handling_policy"],
        serde_json::Value::String(non_proxied_udp_policy(disable_non_proxied_udp).into()),
    )?;
    if !network_prefs_are_enforced(profile_root, doh_disabled, disable_non_proxied_udp) {
        return Err(CoreError::validation(
            ErrorCode::KernelUnsupported,
            "the kernel did not accept the required network preferences",
        ));
    }
    Ok(())
}

/// Read back the preferences `enforce_network_prefs` writes.
pub fn network_prefs_are_enforced(
    profile_root: &Path,
    doh_disabled: bool,
    disable_non_proxied_udp: bool,
) -> bool {
    if doh_disabled
        && read_pref(profile_root, "Local State", &["dns_over_https", "mode"]).as_deref()
            != Some("off")
    {
        return false;
    }
    read_pref(
        profile_root,
        "Default/Preferences",
        &["webrtc", "ip_handling_policy"],
    )
    .as_deref()
        == Some(non_proxied_udp_policy(disable_non_proxied_udp))
}

fn non_proxied_udp_policy(disabled: bool) -> &'static str {
    if disabled {
        "disable_non_proxied_udp"
    } else {
        "default"
    }
}

fn write_pref(
    profile_root: &Path,
    file: &str,
    path: &[&str],
    value: serde_json::Value,
) -> Result<(), CoreError> {
    let target = profile_root.join(file);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|_| pref_io_error())?;
    }
    let mut document = std::fs::read_to_string(&target)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
    let mut cursor = &mut document;
    for key in path {
        let object = cursor.as_object_mut().ok_or_else(pref_io_error)?;
        cursor = object
            .entry((*key).to_owned())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    }
    *cursor = value;
    let bytes = serde_json::to_vec(&document).map_err(|_| pref_io_error())?;
    std::fs::write(&target, bytes).map_err(|_| pref_io_error())
}

fn read_pref(profile_root: &Path, file: &str, path: &[&str]) -> Option<String> {
    let text = std::fs::read_to_string(profile_root.join(file)).ok()?;
    let document: serde_json::Value = serde_json::from_str(&text).ok()?;
    let mut cursor = &document;
    for key in path {
        cursor = cursor.get(*key)?;
    }
    cursor.as_str().map(str::to_owned)
}

fn pref_io_error() -> CoreError {
    CoreError::validation(
        ErrorCode::RuntimeSpawnFailed,
        "network preferences could not be written",
    )
}

/// 读进程的完整 argv。
#[cfg(target_os = "linux")]
fn process_argv(pid: u32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(
        raw.split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect(),
    )
}

/// macOS 用 `ps` 读命令行；参数以空格分隔，与 Linux 的 NUL 语义等价记足够。
#[cfg(target_os = "macos")]
fn process_argv(pid: u32) -> Option<Vec<String>> {
    let output = std::process::Command::new("ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let argv: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    // `ps` 对不存在的 pid 也返回成功但输出为空。空 argv 意味着"读不到"，
    // 不能当成"参数全部缺失"——否则任何进程消失都会被误报为未生效。
    (!argv.is_empty()).then_some(argv)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_argv(_pid: u32) -> Option<Vec<String>> {
    None
}

#[cfg(test)]
mod network_tests {
    use super::*;

    #[test]
    fn only_network_flags_participate() {
        assert!(is_network_control("--disable-ipv6"));
        assert!(is_network_control("--disable-non-proxied-udp"));
        assert!(is_network_control(
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp"
        ));
        assert!(is_network_control("--host-resolver-rules=MAP * ~NOTFOUND"));
        assert!(is_network_control("--dns-over-https-mode=off"));
        assert!(is_network_control("--proxy-server=http://127.0.0.1:9"));
        assert!(!is_network_control("--user-data-dir=/tmp/x"));
        assert!(!is_network_control("--no-first-run"));
    }

    #[test]
    fn a_missing_flag_is_reported() {
        // 用本进程自己的 argv 做基线：它一定不含这些 flag。
        let expected = vec!["--disable-ipv6".to_owned(), "--no-first-run".to_owned()];
        assert_eq!(
            probe_network_controls(std::process::id(), &expected),
            NetworkProbe::Missing(vec!["--disable-ipv6".to_owned()])
        );
    }

    #[test]
    fn an_unreadable_process_is_a_probe_failure() {
        // 不存在的 pid 读不到命令行；调用方必须拒绝启动，而不是当成"没有缺失"。
        assert_eq!(
            probe_network_controls(u32::MAX, &["--disable-ipv6".to_owned()]),
            NetworkProbe::Unreadable
        );
    }

    #[test]
    fn a_launch_without_network_arguments_needs_no_process_read() {
        assert_eq!(
            probe_network_controls(u32::MAX, &["--no-first-run".to_owned()]),
            NetworkProbe::Verified
        );
    }

    #[test]
    fn a_present_flag_is_verified_and_a_missing_one_is_reported() {
        // 不在测试里另起一个进程来充当“真实命令行”：不同发行版的 `sh`、
        // 选项解析器和 Python 包装器都会改写或丢弃 argv，让这条用例随 runner
        // 漂移。读取器本身已由本进程 pid 与不存在的 pid 两条覆盖，这里钉住
        // 决定逻辑。
        assert_eq!(
            verdict(
                Some(vec!["--disable-ipv6".to_owned(), "30".to_owned()]),
                &["--disable-ipv6".to_owned()]
            ),
            NetworkProbe::Verified
        );
        assert_eq!(
            verdict(
                Some(vec!["--no-first-run".to_owned()]),
                &["--disable-ipv6".to_owned()]
            ),
            NetworkProbe::Missing(vec!["--disable-ipv6".to_owned()])
        );
    }

    #[test]
    fn network_preferences_are_written_and_verified() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        // Existing unrelated preferences survive the merge.
        std::fs::create_dir_all(root.join("Default")).expect("profile dir");
        std::fs::write(
            root.join("Local State"),
            r#"{"dns_over_https":{"templates":"https://old.invalid/dns-query"},"other":1}"#,
        )
        .expect("local state");
        std::fs::write(
            root.join("Default/Preferences"),
            r#"{"webrtc":{"ip_handling_policy":"default"},"other":2}"#,
        )
        .expect("preferences");

        enforce_network_prefs(root, true, true).expect("enforce");
        assert!(network_prefs_are_enforced(root, true, true));
        let local: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(root.join("Local State")).expect("read local state"),
        )
        .expect("json");
        assert_eq!(local["dns_over_https"]["mode"], "off");
        assert_eq!(local["other"], 1);
        let prefs: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(root.join("Default/Preferences")).expect("read prefs"),
        )
        .expect("json");
        assert_eq!(
            prefs["webrtc"]["ip_handling_policy"],
            "disable_non_proxied_udp"
        );
        assert_eq!(prefs["other"], 2);

        enforce_network_prefs(root, true, false).expect("reset");
        assert!(network_prefs_are_enforced(root, true, false));
    }

    #[test]
    fn a_missing_preference_is_not_reported_as_enforced() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(!network_prefs_are_enforced(dir.path(), true, true));
        assert!(!network_prefs_are_enforced(dir.path(), false, true));
    }
}
