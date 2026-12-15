//! 本地全量检查，顺序与 `CI.md` §3 `lint`/`rust`/`web` 一致。
//!
//! Tauri keeps its standard standalone `src-tauri/` manifest and lockfile.

use std::path::Path;

use crate::run_step;

pub fn run(root: &Path, skip_host: bool) -> anyhow::Result<()> {
    run_step(root, "cargo", &["fmt", "--all", "--check"])?;
    run_step(
        root,
        "cargo",
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    run_step(root, "cargo", &["test", "--workspace"])?;
    if !skip_host {
        // The desktop host is macOS-only; Linux CI skips its Tauri build.
        run_step(
            root,
            "cargo",
            &[
                "fmt",
                "--manifest-path",
                "src-tauri/Cargo.toml",
                "--all",
                "--",
                "--check",
            ],
        )?;
        run_step(
            root,
            "cargo",
            &[
                "build",
                "--manifest-path",
                "src-tauri/Cargo.toml",
                "--locked",
            ],
        )?;
        run_step(
            root,
            "cargo",
            &[
                "clippy",
                "--manifest-path",
                "src-tauri/Cargo.toml",
                "--all-targets",
                "--locked",
                "--",
                "-D",
                "warnings",
            ],
        )?;
        run_step(
            root,
            "cargo",
            &[
                "test",
                "--manifest-path",
                "src-tauri/Cargo.toml",
                "--locked",
            ],
        )?;
        run_step(
            root,
            "cargo",
            &["run", "-q", "-p", "xtask", "--", "check-deny-exceptions"],
        )?;
        run_step(
            root,
            "cargo",
            &[
                "deny",
                "--config",
                "src-tauri/deny.toml",
                "--manifest-path",
                "src-tauri/Cargo.toml",
                "check",
            ],
        )?;
    }
    run_step(root, "cargo", &["deny", "check"])?;
    run_step(
        root,
        "cargo",
        &["run", "-q", "-p", "xtask", "--", "migrate"],
    )?;
    run_step(
        root,
        "cargo",
        &["run", "-q", "-p", "xtask", "--", "contracts"],
    )?;
    run_step(
        root,
        "cargo",
        &["run", "-q", "-p", "xtask", "--", "fixtures", "verify"],
    )?;
    run_step(
        root,
        "cargo",
        &["run", "-q", "-p", "xtask", "--", "licenses", "--check"],
    )?;
    web(root)
}

/// 前端静态检查。
fn web(root: &Path) -> anyhow::Result<()> {
    if !root.join("node_modules").is_dir() {
        anyhow::bail!("缺少 node_modules，先执行 bun install");
    }
    run_step(root, "bunx", &["biome", "check", "."])?;
    run_step(root, "bun", &["run", "typecheck"])?;
    run_step(root, "bun", &["run", "test:release-gate"])?;
    run_step(root, "bun", &["run", "test:container"])?;
    run_step(root, "bun", &["run", "test"])?;
    run_step(root, "bun", &["run", "build"])
}

/// 构建可分发的桌面宿主。
///
/// 先产出 `dist/`（`bundle` 会让 tauri 把它嵌进二进制），再带 `bundle` 编译。
/// 开发构建不带该 feature，从 `devUrl` 加载，因此热更新仍然可用；漏掉 `bundle`
/// 的发布构建在 `src-tauri/src/main.rs` 里有编译期守卫，会直接编不过。
pub fn desktop_build(root: &Path, target: Option<&str>) -> anyhow::Result<()> {
    if !root.join("node_modules").is_dir() {
        anyhow::bail!("缺少 node_modules，先执行 bun install");
    }
    run_step(root, "bun", &["run", "build"])?;
    let mut args = vec![
        "build".to_owned(),
        "--release".to_owned(),
        "--manifest-path".to_owned(),
        "src-tauri/Cargo.toml".to_owned(),
        "--locked".to_owned(),
        "--features".to_owned(),
        "bundle".to_owned(),
    ];
    if let Some(target) = target {
        args.push("--target".to_owned());
        args.push(target.to_owned());
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run_step(root, "cargo", &args)
}
