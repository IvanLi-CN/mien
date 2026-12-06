//! 容器配置断言（PRD-FR-033 / 034）。
//!
//! 这两条的真实验证是 agent-vm 里的手动实测，记录在
//! `docs/acceptance/docker.md`。这里锁住那次实测暴露出的两个缺陷不再复发：
//! 非 root 用户与 X11 socket 目录。它们都是"改一行就能悄悄坏掉"的东西，
//! 而坏了之后容器会以 health 失败或显示不可用收场。

use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("repository root")
        .to_path_buf()
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(repo_root().join(relative))
        .unwrap_or_else(|error| panic!("read {relative}: {error}"))
}

// PRD-NFR-001
// PRD-NFR-005
// PRD-FR-033
#[test]
fn the_runtime_stage_switches_to_a_non_root_user() {
    let dockerfile = read("deploy/docker/Dockerfile.server");
    let user_line = dockerfile
        .lines()
        .find(|line| line.trim_start().starts_with("USER "))
        .expect("the runtime stage must drop privileges");

    // 具体 uid 可以变，但必须是数字且不是 0。`USER root` 或 `USER 0` 都会让
    // 容器以 root 运行。
    let user = user_line.trim().trim_start_matches("USER ").trim();
    assert_ne!(user, "root");
    let uid = user.split(':').next().unwrap_or_default();
    assert!(
        uid.parse::<u32>().is_ok_and(|value| value != 0),
        "USER must name a non-zero numeric uid, got {user:?}"
    );
}

// PRD-FR-034
#[test]
fn the_entrypoint_makes_the_x11_socket_directory_usable() {
    let entrypoint = read("deploy/docker/entrypoint.sh");

    // 非 root 下 Xvfb 需要 /tmp/.X11-unix 存在且可写；不预建时启动日志是
    // `_XSERVTransmkdir: ERROR: euid != 0`，随后显示不可用。
    assert!(
        entrypoint.contains("/tmp/.X11-unix"),
        "the entrypoint must create the X11 socket directory"
    );
    assert!(
        entrypoint.contains("exit 1"),
        "an unusable X11 directory must fail loudly, not silently degrade"
    );
}

#[test]
fn the_image_declares_a_health_check_and_the_data_volume() {
    let dockerfile = read("deploy/docker/Dockerfile.server");
    assert!(
        dockerfile.contains("HEALTHCHECK"),
        "the container must declare a health check"
    );
    assert!(
        dockerfile.contains("VOLUME [\"/data\"]"),
        "the data root must be a declared volume"
    );
    assert!(
        dockerfile.contains("EXPOSE 8787"),
        "the control plane port must be exposed"
    );
}

#[test]
fn the_build_entry_point_stages_assets_before_building() {
    let script = read("deploy/docker/build.sh");
    // 这两个归档是发布锁定的资产；缺失时构建必须失败而不是建出半个镜像。
    assert!(script.contains("chromium.tar.xz"));
    assert!(script.contains("xray.zip"));
    assert!(
        script.contains("missing_assets_dir"),
        "a missing asset must be a named failure"
    );
}
