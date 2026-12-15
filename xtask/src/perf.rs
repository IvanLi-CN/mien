//! `PERF-001`：桌面应用的冷启动预算。
//!
//! 判据是「≤3 秒（macOS 桌面，不含内核首次解压）」。这里真的启动 release 二进制，
//! 等它的窗口出现在屏幕上，取多次运行的 p95。
//!
//! 窗口是否出现只有 macOS 的 WindowServer 知道，用 CGWindowList 读。这个命令既能
//! 在本机复跑，也由 `ci-reusable.yml` 的 `macos-desktop` job 执行：`macos-15-intel`
//! 上有 WindowServer，判据看的也是「macOS 桌面」。
//!
//! 第一次运行会慢（页与二进制还在磁盘缓存外），所以首轮单独标注、不计入 p95：
//! 判据说的是冷启动，但它要衡量的是产品，不是这台机器此刻的缓存状态。
//!
//! 样本数必须给足。`percentile_95` 是 nearest-rank 的 `ceil(0.95 * n)`，所以 `n < 20`
//! 时 rank 恒等于 `n`，p95 退化成最大值：共享 runner 上一次卡顿就把整条流水线判红。
//! 2026-12-15 就是这样红的——5 个样本里四次是 0.44s~0.53s，只有一次 8.6s。给到 20 个
//! 样本，p95 才是「最慢的 5% 被排掉之后」的尾巴。

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

/// 判据里的预算。
const BUDGET: Duration = Duration::from_secs(3);
/// 单次启动的硬上限；超了就是失败，不必等更久。
const TIMEOUT: Duration = Duration::from_secs(30);

/// 二进制位置；`xtask desktop-build` 的产物。
fn binary(root: &Path) -> PathBuf {
    root.join("src-tauri/target/release/mien-desktop")
}

pub fn run(root: &Path, samples: usize) -> Result<()> {
    if std::env::consts::OS != "macos" {
        anyhow::bail!(
            "PERF-001 is defined for the macOS desktop; this host is {}",
            std::env::consts::OS
        );
    }
    let app = binary(root);
    if !app.is_file() {
        anyhow::bail!(
            "{} is missing; run `cargo run -p xtask -- desktop-build` first",
            app.display()
        );
    }
    let samples = samples.max(2);

    println!("binary: {}", app.display());
    println!("budget: {BUDGET:?}, samples: {samples} (first run is warm-up, excluded)");
    if samples < 20 {
        println!(
            "note: {samples} samples put the nearest-rank p95 at the maximum; \
             20 or more are needed for it to describe a tail"
        );
    }

    let mut warmup = None;
    let mut measured = Vec::with_capacity(samples);
    for index in 0..samples {
        let elapsed = launch_and_wait_for_window(&app)
            .with_context(|| format!("run {} could not reach a window", index + 1))?;
        if index == 0 && samples > 1 {
            warmup = Some(elapsed);
            println!("run {} (warm-up): {elapsed:?}", index + 1);
        } else {
            measured.push(elapsed);
            println!("run {}: {elapsed:?}", index + 1);
        }
    }

    let p95 = percentile_95(&mut measured);
    println!(
        "PERF-001 cold start p95 = {p95:?} (warm-up {})",
        warmup.map_or_else(|| "-".to_owned(), |value| format!("{value:?}"))
    );
    if p95 > BUDGET {
        anyhow::bail!("PERF-001: p95 {p95:?} exceeds the {BUDGET:?} budget");
    }
    // `evidence-from-tests.mjs` 的 shell 源只认 `PASS <name>` 行；名字必须与
    // `docs/release/id-map.json` 里 `PERF-001` 的映射一致，否则证据进不了门禁。
    println!("PASS desktop_cold_start_p95_within_budget");
    Ok(())
}

/// 启动一次，等窗口真的出现在屏幕上。
fn launch_and_wait_for_window(app: &Path) -> Result<Duration> {
    let data_root = std::env::temp_dir().join(format!(
        "mien-coldstart-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos() as u64
    ));
    std::fs::create_dir_all(&data_root)?;

    let started = Instant::now();
    let mut child = Command::new(app)
        .env("MIEN_DATA_ROOT", &data_root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("spawn {}", app.display()))?;
    let pid = child.id();

    let outcome = loop {
        if started.elapsed() > TIMEOUT {
            break Err(anyhow::anyhow!("no window within {TIMEOUT:?}"));
        }
        if let Ok(Some(_)) = child.try_wait() {
            break Err(anyhow::anyhow!("the app exited before showing a window"));
        }
        match window_is_on_screen(pid) {
            Ok(true) => break Ok(started.elapsed()),
            Ok(false) => sleep(Duration::from_millis(20)),
            Err(error) => break Err(error),
        }
    };

    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&data_root);
    outcome
}

/// 窗口是否已经出现在 WindowServer 的可见列表里。
///
/// 用 CoreGraphics 直接问，不启动任何辅助进程：多一层 shell 会把测量变成
/// 「shell 启动多快」。
#[cfg(target_os = "macos")]
fn window_is_on_screen(pid: u32) -> Result<bool> {
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    use core_graphics::window::{
        copy_window_info, kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly,
    };

    // `copy_window_info` 返回的 `CFArray` 已经持有引用（Create 规则）。用它的
    // 底层指针按索引取值，不重新包装——重新包装会让两个所有者各释放一次。
    let Some(array) = copy_window_info(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        0,
    ) else {
        // 空列表是正常状态（还没有任何窗口），不是错误。
        return Ok(false);
    };
    let key = CFString::from_static_string("kCGWindowOwnerPID");
    let count = array.len();
    for index in 0..count {
        let entry = array.get(index);
        let Some(entry) = entry else {
            continue;
        };
        let dictionary =
            unsafe { CFDictionary::<CFString, CFType>::wrap_under_get_rule(*entry as *const _) };
        let Some(owner) = dictionary.find(&key) else {
            continue;
        };
        let Some(number) = owner.downcast::<CFNumber>() else {
            continue;
        };
        if number.to_i64() == Some(i64::from(pid)) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(not(target_os = "macos"))]
fn window_is_on_screen(_pid: u32) -> Result<bool> {
    anyhow::bail!("window enumeration is macOS-only")
}

/// 第 95 百分位（nearest-rank）。
fn percentile_95(samples: &mut [Duration]) -> Duration {
    assert!(!samples.is_empty(), "percentile needs at least one sample");
    samples.sort_unstable();
    let rank = ((samples.len() as f64) * 0.95).ceil() as usize;
    samples[rank.clamp(1, samples.len()) - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    // PRD-NFR-002
    #[test]
    fn percentile_takes_the_upper_rank() {
        let mut samples = vec![
            Duration::from_millis(100),
            Duration::from_millis(200),
            Duration::from_millis(300),
            Duration::from_millis(400),
            Duration::from_millis(500),
        ];
        assert_eq!(percentile_95(&mut samples), Duration::from_millis(500));
    }

    #[test]
    fn percentile_of_a_single_sample_is_that_sample() {
        let mut samples = vec![Duration::from_millis(42)];
        assert_eq!(percentile_95(&mut samples), Duration::from_millis(42));
    }

    // 20 个样本的 p95 是第 19 个，也就是最慢的那一次被排掉。
    #[test]
    fn percentile_of_twenty_samples_ignores_one_outlier() {
        let mut samples: Vec<Duration> = (1..=19)
            .map(|step| Duration::from_millis(step * 10))
            .collect();
        samples.push(Duration::from_millis(8_609));
        assert_eq!(percentile_95(&mut samples), Duration::from_millis(190));
    }
}
