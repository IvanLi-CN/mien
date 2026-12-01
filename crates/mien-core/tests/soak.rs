//! 24 小时浸泡（PERF-006）：无孤儿、无数据库损坏、无 FD/内存持续增长。
//!
//! 这是一个 `#[ignore]` 用例：24 小时不可能进入常规 CI，必须显式运行：
//!
//! ```sh
//! MIEN_KERNEL_BIN=<chrome> MIEN_XRAY_BIN=<xray> \
//!   cargo test -p mien-core --test soak -- --ignored --nocapture
//! ```
//!
//! 它做的事和发布前人工浸泡一样：反复启动/停止真实内核，定时采样本进程的
//! 文件描述符数与 RSS、运行时的孤儿进程数，以及 SQLite 的完整性，最后按趋势
//! 判定。判定不是"跑完就算通过"——采样点必须单调增长的项会让它失败。

use mien_core::domain::profile::ProfileId;
use mien_core::runtime::{RuntimeOptions, RuntimeState, RuntimeSupervisor};
use std::{
    env,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const KERNEL_SHA256: &str = "d918c691ce56648bc555f8f399c29fc83eb02224165a086491688d01707170cb";

/// 默认 24 小时；测试时用 `MIEN_SOAK_HOURS` 缩短到分钟级以验证脚本本身。
fn soak_duration() -> Duration {
    let hours = env::var("MIEN_SOAK_HOURS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| *value > 0.0)
        .unwrap_or(24.0);
    Duration::from_secs_f64(hours * 3600.0)
}

fn kernel() -> Option<PathBuf> {
    let value = env::var_os("MIEN_KERNEL_BIN")?;
    let path = PathBuf::from(value);
    assert!(path.is_file(), "MIEN_KERNEL_BIN is not a file: {path:?}");
    Some(path)
}

fn options(binary: &Path, root: &Path, runtime_id: &str) -> RuntimeOptions {
    let mut options = RuntimeOptions::new(
        runtime_id,
        ProfileId::new(),
        binary,
        KERNEL_SHA256,
        root.join(runtime_id),
    );
    options.direct = true;
    // Headless on purpose: sampling must never pop a window on the operator's
    // desktop. A 24-hour run covers the same lifecycle and resource paths.
    options.mode = mien_core::domain::profile::ProfileMode::Headless;
    options.launch_args = vec![
        "--window-size=800,600".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-background-networking".into(),
        "--disable-gpu".into(),
    ];
    options
}

/// 本进程打开的文件描述符数；用来发现泄漏。
fn open_fds() -> Option<usize> {
    #[cfg(target_os = "macos")]
    {
        // macOS 没有 /proc，用 lsof 数本进程的 fd。
        let output = std::process::Command::new("lsof")
            .args(["-p", &std::process::id().to_string(), "-F", "f"])
            .output()
            .ok()?;
        Some(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|l| l.starts_with('f'))
                .count(),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::fs::read_dir("/proc/self/fd")
            .ok()
            .map(|dir| dir.count())
    }
}

/// 本进程常驻内存（KiB）。
fn rss_kib() -> Option<u64> {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// 带该运行时前缀的存活进程数；停止后必须为 0。
fn orphans(runtime_id: &str) -> usize {
    let output = std::process::Command::new("pgrep")
        .args(["-f", &format!("--mien-runtime-id={runtime_id}")])
        .output();
    match output {
        Ok(output) => String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| {
                line.trim()
                    .parse::<u32>()
                    .is_ok_and(|pid| pid != std::process::id())
            })
            .count(),
        Err(_) => 0,
    }
}

#[derive(Debug)]
struct Sample {
    at: Duration,
    cycle: u32,
    fds: usize,
    rss_kib: u64,
    orphans: usize,
    integrity: String,
}

/// 增长超过这个比例就报告为持续增长；小波动不算泄漏。
const GROWTH_LIMIT: f64 = 0.25;

fn growth(first: usize, last: usize) -> f64 {
    if first == 0 {
        return if last == 0 { 0.0 } else { 1.0 };
    }
    (last as f64 - first as f64) / first as f64
}

#[test]
#[ignore = "24-hour soak; run explicitly before a release"]
fn twenty_four_hour_soak_has_no_orphans_leaks_or_corruption() {
    let Some(binary) = kernel() else {
        eprintln!("skipped: MIEN_KERNEL_BIN not set");
        return;
    };
    if env::consts::OS != "macos" {
        eprintln!("skipped: the soak uses the macOS headful kernel");
        return;
    }

    let total = soak_duration();
    let root = env::temp_dir().join(format!("mien-soak-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("soak root");

    // 浸泡同时覆盖数据库：反复启动/停止必须不破坏它。
    let database = root.join("mien.db");
    let pool = mien_core::storage::open_and_migrate(&database).expect("migrate");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let supervisor = RuntimeSupervisor::new(&root);

    // 24 小时约 6 分钟一采；缩短时长时不要把间隔压到秒级，否则日志会淹没判定。
    // Never coarser than a twentieth of the run: a shortened soak must still
    // produce at least a handful of samples, or the trend judgement is vacuous.
    let sample_every = Duration::from_secs_f64(
        (total.as_secs_f64() / 240.0).clamp(1.0, (total.as_secs_f64() / 20.0).max(1.0)),
    );
    // One cycle per interval, not a busy loop: 24 hours is about behaviour over
    // time, and hammering the kernel thousands of times a minute proves nothing
    // extra while making the machine unusable for whoever owns it.
    let cycle_interval = Duration::from_secs_f64((total.as_secs_f64() / 1440.0).max(1.0));
    let started = Instant::now();
    let mut samples: Vec<Sample> = Vec::new();
    let mut cycle: u32 = 0;
    let mut next_sample = started;

    eprintln!(
        "soak: duration={:?} sample_every={:?} runtime={:?}",
        total, sample_every, root
    );

    while started.elapsed() < total {
        let id = "soak";
        match runtime.block_on(supervisor.start(options(&binary, &root, id))) {
            Ok(snapshot) if snapshot.state == RuntimeState::Running => {}
            Ok(snapshot) => {
                panic!(
                    "cycle {cycle}: start reported {:?}, not running",
                    snapshot.state
                )
            }
            Err(error) => panic!("cycle {cycle}: start failed: {error}"),
        }
        match runtime.block_on(supervisor.stop(id)) {
            Ok(snapshot) => assert_eq!(
                snapshot.state,
                RuntimeState::Stopped,
                "cycle {cycle}: stop did not settle on stopped"
            ),
            Err(error) => panic!("cycle {cycle}: stop failed: {error}"),
        }
        cycle += 1;

        if started.elapsed() < total {
            std::thread::sleep(cycle_interval);
        }

        // 每个周期结束都必须没有残留；这是 PERF-006 的"无孤儿"。
        let residual = orphans(id);
        assert_eq!(
            residual, 0,
            "cycle {cycle}: {residual} orphaned kernel process(es)"
        );

        if Instant::now() >= next_sample {
            let integrity = runtime
                .block_on(
                    sqlx::query_scalar::<_, String>("PRAGMA integrity_check").fetch_one(&pool),
                )
                .unwrap_or_else(|_| "error".to_owned());
            let sample = Sample {
                at: started.elapsed(),
                cycle,
                fds: open_fds().unwrap_or(0),
                rss_kib: rss_kib().unwrap_or(0),
                orphans: residual,
                integrity,
            };
            eprintln!(
                "soak: at={:?} cycle={} fds={} rss_kib={} orphans={} integrity={}",
                sample.at,
                sample.cycle,
                sample.fds,
                sample.rss_kib,
                sample.orphans,
                sample.integrity
            );
            samples.push(sample);
            next_sample = Instant::now() + sample_every;
        }
    }

    // ---- 判定 ----
    assert!(
        samples.len() >= 2,
        "soak produced {} sample(s); it cannot judge a trend",
        samples.len()
    );

    let first = &samples[0];
    let last = &samples[samples.len() - 1];

    // 数据库：每个采样点都必须是 ok。
    for sample in &samples {
        assert_eq!(
            sample.integrity, "ok",
            "at {:?} integrity_check said {:?}",
            sample.at, sample.integrity
        );
    }

    // 孤儿：每个采样点都是 0。
    for sample in &samples {
        assert_eq!(
            sample.orphans, 0,
            "at {:?} {} orphan(s) survived",
            sample.at, sample.orphans
        );
    }

    // FD 与内存：允许波动，不允许持续增长。
    let fd_growth = growth(first.fds, last.fds);
    let rss_growth = growth(first.rss_kib as usize, last.rss_kib as usize);
    assert!(
        fd_growth <= GROWTH_LIMIT,
        "file descriptors grew {:.0}% ({} -> {}) over {} cycles",
        fd_growth * 100.0,
        first.fds,
        last.fds,
        cycle
    );
    assert!(
        rss_growth <= GROWTH_LIMIT,
        "RSS grew {:.0}% ({} KiB -> {} KiB) over {} cycles",
        rss_growth * 100.0,
        first.rss_kib,
        last.rss_kib,
        cycle
    );

    eprintln!(
        "soak: PASS cycles={cycle} samples={} fd_growth={:.1}% rss_growth={:.1}% final_integrity=ok",
        samples.len(),
        fd_growth * 100.0,
        rss_growth * 100.0
    );

    let _ = std::fs::remove_dir_all(&root);
}
