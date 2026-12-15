//! 仓库任务：`check`、`migrate`、`contracts`、`check-deny-exceptions`、`fixtures fetch|verify`、
//! `release-gate`。
//!
//! 全部命令以仓库根为工作目录运行；任一步非零退出即整体失败（不使用 `continue-on-error`）。
//! 迁移只作用于临时 SQLite 库，除非显式给出 `--database`。

mod check;
mod contracts;
mod db;
mod deny_exceptions;
mod fixtures;
mod licenses;
mod migrate;
mod perf;
mod release_gate;

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "xtask", about = "Mien 仓库任务")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 串行执行 fmt、clippy、test、deny、migrate、contracts 和 Web 检查。
    Check {
        /// Skip the macOS-only desktop host (src-tauri) build and checks.
        #[arg(long)]
        skip_host: bool,
    },
    /// `PERF-001`：测量桌面宿主的冷启动 p95，预算 3 秒。
    ///
    /// 真的启动 release 二进制并等窗口出现；只在 macOS 上可用。
    DesktopColdStart {
        /// 采样次数；第一轮作为预热不计入 p95。
        #[arg(long, default_value_t = 5)]
        samples: usize,
    },
    /// 构建可分发的桌面宿主：先产出前端 `dist/`，再带 `bundle` 编译。
    ///
    /// `bundle` 让 tauri 嵌入 `frontendDist`；开发构建（`cargo run`）不带它，
    /// 因此仍从 `devUrl` 加载并支持热更新。
    DesktopBuild {
        /// 交叉编译目标三元组；省略即主机架构。
        ///
        /// 发布机是 Intel——本账户的 macOS arm64 托管 runner 容量受限，三次尝试
        /// 里两次拿不到机器——而发布物必须是 aarch64，因此发布路径显式传入
        /// `aarch64-apple-darwin`。
        #[arg(long)]
        target: Option<String>,
    },
    /// 对临时库执行全部迁移。
    Migrate {
        /// 目标库；省略则新建临时库并在结束后删除。
        #[arg(long)]
        database: Option<PathBuf>,
    },
    /// 契约校验：JSON 解析、OpenAPI 结构、错误码目录交叉引用。
    Contracts,
    /// 校验 deny.toml 中每个 advisory exception 的说明与本地 advisory database 记录。
    CheckDenyExceptions,
    /// 生成或校验 NOTICE、LICENSES/ 和第三方许可报告。
    Licenses {
        /// 只校验已生成产物，不写文件。
        #[arg(long)]
        check: bool,
    },
    /// 测试 fixture。
    Fixtures {
        #[command(subcommand)]
        command: fixtures::FixturesCommand,
    },
    /// GATE-001：校验 `release-gate.json`，或用 `--init` 生成全 missing 骨架。
    ReleaseGate {
        /// 校验指定报告；缺失、缺 ID 或证据不足均非零退出。
        #[arg(long, conflicts_with = "init")]
        check: Option<PathBuf>,
        /// 生成全部为 missing 的骨架；骨架本身不代表通过。
        #[arg(long, conflicts_with = "check")]
        init: bool,
        /// `--init` 的输出路径，默认 `release-gate.json`。
        #[arg(long, requires = "init")]
        out: Option<PathBuf>,
        /// 机器可读结论输出路径（通过项、失败项与原因）。
        #[arg(long)]
        report: Option<PathBuf>,
    },
}

fn main() -> anyhow::Result<()> {
    let root = std::env::var_os("MIEN_REPO_ROOT")
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(repo_root)?;
    match Cli::parse().command {
        Command::DesktopBuild { target } => check::desktop_build(&root, target.as_deref()),
        Command::DesktopColdStart { samples } => perf::run(&root, samples),
        Command::Check { skip_host } => check::run(&root, skip_host),
        Command::Migrate { database } => migrate::run(&root, database.as_deref()),
        Command::Contracts => contracts::run(&root),
        Command::CheckDenyExceptions => deny_exceptions::run(&root),
        Command::Licenses { check } => licenses::run(&root, check),
        Command::Fixtures { command } => fixtures::run(&root, &command),
        Command::ReleaseGate {
            check,
            init,
            out,
            report,
        } => release_gate::run(
            &root,
            check.as_deref(),
            init,
            out.as_deref(),
            report.as_deref(),
        ),
    }
}

/// 仓库根：`xtask` crate 的上一级。
fn repo_root() -> anyhow::Result<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("xtask 不在仓库根的子目录中")
        .map(Path::to_path_buf)
}

/// 执行外部命令；非零退出即失败，并回显状态码。
pub fn run_step(root: &Path, program: &str, args: &[&str]) -> anyhow::Result<()> {
    eprintln!("==> {program} {}", args.join(" "));
    let status = std::process::Command::new(program)
        .args(args)
        .current_dir(root)
        .status()
        .with_context(|| format!("无法启动 {program}，确认已安装"))?;
    if !status.success() {
        bail!("{program} {} 失败：{status}", args.join(" "));
    }
    Ok(())
}
