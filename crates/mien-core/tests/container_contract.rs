//! 容器配置断言（PRD-FR-033 / 034 / REQ-RUNTIME-007）。
//!
//! 前两条的真实验证是 agent-vm 里的手动实测，记录在
//! `docs/acceptance/docker.md`。这里锁住那次实测暴露出的两个缺陷不再复发：
//! 非 root 用户与 X11 socket 目录。它们都是"改一行就能悄悄坏掉"的东西，
//! 而坏了之后容器会以 health 失败或显示不可用收场。
//!
//! 共享显示这一组锁的是"运行中的容器应当报告什么"：`DISPLAY`、Xvfb 几何、
//! openbox 与内核窗口尺寸都是容器启动后才能观察的值。真实容器里的
//! `xdpyinfo`、进程表与内核 argv 断言在 `deploy/docker/verify-server.sh` 的
//! `display` 阶段和有头启动段执行，由 CI 的 Docker + Xvfb job 驱动；这里断言
//! 镜像、entrypoint 与那份验收脚本不会悄悄丢掉这些步骤。

use std::path::PathBuf;

use mien_core::fingerprint::{
    CapabilityManifest, FingerprintSpec, NetworkScope, build_launch_argv,
    spec::{Network, Platform, SCHEMA_VERSION, Webrtc, Window},
};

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

// ---------------------------------------------------------------------------
// 共享 Xvfb 显示（REQ-RUNTIME-007 / VER-RUNTIME-007）
// ---------------------------------------------------------------------------

/// The Linux kernel manifest the container actually ships.
///
/// `CapabilityManifest::pinned()` embeds the macOS arm64 manifest, so the
/// container contract is asserted against the file the image installs instead.
fn container_manifest() -> CapabilityManifest {
    CapabilityManifest::from_path(
        &repo_root()
            .join("docs/contracts/manifests/fingerprint-chromium-148.0.7778.215-linux-x86_64.json"),
    )
    .expect("the container kernel manifest must parse")
}

/// The same headful profile shape the container acceptance creates.
///
/// The 1280x720 window is deliberately smaller than the default 1920x1080
/// screen: equal values would hide a window/screen coupling.
fn container_profile() -> FingerprintSpec {
    FingerprintSpec {
        // 直接喂给 `build_launch_argv`，必须是当前 schema；迁移走 `parse_spec_json`。
        schema_version: SCHEMA_VERSION,
        seed: 148001,
        platform: Platform::Linux,
        platform_version: "6.8.0".to_owned(),
        brand: "Edge".to_owned(),
        brand_version: "148.0.0.0".to_owned(),
        hardware_concurrency: 12,
        languages: vec!["en-US".to_owned(), "en".to_owned()],
        timezone: "UTC".to_owned(),
        window: Window {
            width: 1280,
            height: 720,
        },
        spoof: None,
        webrtc: Webrtc {
            disable_non_proxied_udp: true,
        },
        network: Network {
            doh_mode: "disabled".to_owned(),
            ipv6_mode: "block".to_owned(),
        },
    }
}

/// Resolve the entrypoint's `SCREEN=` line the way the container does.
///
/// The artifact under test is a POSIX shell script; evaluating its own
/// assignment is what keeps this assertion valid if the expansion spelling
/// changes.
fn resolve_entrypoint_screen(entrypoint: &str, variables: &[(&str, &str)]) -> String {
    let assignment = entrypoint
        .lines()
        .find(|line| line.starts_with("SCREEN="))
        .expect("the entrypoint must resolve the Xvfb geometry into SCREEN");
    let mut command = std::process::Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(format!("{assignment}; printf '%s' \"$SCREEN\""))
        .env_clear();
    for (name, value) in variables {
        command.env(name, value);
    }
    let output = command
        .output()
        .expect("evaluate the entrypoint's screen resolution");
    assert!(
        output.status.success(),
        "the entrypoint's SCREEN assignment must run: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("the resolved screen must be UTF-8")
        .trim_end()
        .to_owned()
}

// REQ-RUNTIME-007
#[test]
fn the_image_and_entrypoint_share_one_xvfb_display_on_ninety_nine() {
    let dockerfile = read("deploy/docker/Dockerfile.server");
    let entrypoint = read("deploy/docker/entrypoint.sh");

    assert!(
        dockerfile.contains("DISPLAY=:99"),
        "the image must set the shared display to :99"
    );
    assert!(
        entrypoint.contains("export DISPLAY=\"${DISPLAY:-:99}\""),
        "the entrypoint must default to the documented shared display"
    );
    // `xdpyinfo` lives in `x11-utils`; the entrypoint's readiness probe and the
    // in-container assertion both call it. Without the package the container
    // could never prove the display answered.
    for package in ["xvfb", "x11-utils", "xauth", "openbox"] {
        assert!(
            dockerfile.contains(package),
            "the runtime stage must install {package}"
        );
    }
    assert!(
        entrypoint.contains("-screen 0 \"$SCREEN\""),
        "Xvfb must start at the screen resolved from MIEN_SCREEN"
    );
    assert!(
        entrypoint.contains("xdpyinfo -display \"$DISPLAY\""),
        "the display must be proven ready with xdpyinfo before the command starts"
    );
    assert!(
        entrypoint.contains("openbox --sm-disable"),
        "one openbox must manage the shared display"
    );
}

// REQ-RUNTIME-007
#[test]
fn the_shared_screen_geometry_defaults_to_full_hd_and_honours_mien_screen() {
    let entrypoint = read("deploy/docker/entrypoint.sh");
    assert_eq!(
        resolve_entrypoint_screen(&entrypoint, &[]),
        "1920x1080x24",
        "the documented default screen must be the one Xvfb gets"
    );
    assert_eq!(
        resolve_entrypoint_screen(&entrypoint, &[("MIEN_SCREEN", "1280x1024x24")]),
        "1280x1024x24",
        "MIEN_SCREEN must replace the default instead of being ignored"
    );
    // The image documents `MIEN_SCREEN_SIZE`; the entrypoint lets that spelling
    // win. The acceptance script mirrors the same precedence, so pin it here.
    assert_eq!(
        resolve_entrypoint_screen(
            &entrypoint,
            &[
                ("MIEN_SCREEN_SIZE", "1600x900x24"),
                ("MIEN_SCREEN", "1280x1024x24")
            ]
        ),
        "1600x900x24",
        "MIEN_SCREEN_SIZE must keep its documented precedence"
    );
}

// REQ-RUNTIME-007
#[test]
fn the_kernel_window_size_comes_from_the_profile_not_the_screen() {
    let entrypoint = read("deploy/docker/entrypoint.sh");
    let supervisor = read("crates/mien-core/src/runtime/supervisor.rs");

    // `MIEN_SCREEN` is the X server's geometry. A supervisor that read it for
    // the per-profile window would couple every profile to the shared screen.
    assert!(
        !supervisor.contains("MIEN_SCREEN"),
        "the kernel launcher must never derive the window from the shared screen"
    );
    assert!(
        !entrypoint.contains("--window-size"),
        "the shared display must not pin a window size for every profile"
    );

    let manifest = container_manifest();
    // 容器档案没有代理绑定：直连范围不改变窗口参数，只决定披露文本。
    let plan = build_launch_argv(
        &container_profile(),
        &manifest,
        std::path::Path::new("/data/profiles/container-contract"),
        // 容器档案是直连模式：这里只验证窗口来源，网络控制不在本用例范围。
        NetworkScope::Direct,
    )
    .expect("the container profile must build launch argv");

    assert_eq!(
        plan.window,
        Window {
            width: 1280,
            height: 720
        },
        "the launch plan must carry the profile window"
    );
    let window_arg = plan
        .argv
        .iter()
        .find(|arg| arg.starts_with("--window-size="))
        .expect("a headful launch must pass the profile window to the kernel");
    assert_eq!(window_arg, "--window-size=1280,720");
    assert!(
        !plan.argv.iter().any(|arg| arg.contains("1920,1080")),
        "the kernel argv must not carry the shared screen size"
    );
}

// VER-RUNTIME-007
#[test]
fn the_running_container_asserts_the_display_contract_in_the_same_gate() {
    let script = read("deploy/docker/verify-server.sh");

    // The static assertions above only lock the wiring. These names are the
    // in-container checks the Docker + Xvfb CI job runs for both the default
    // and a custom `MIEN_SCREEN`; removing one must fail here.
    for needle in [
        "run_display_check",
        "xdpyinfo -display \"$DISPLAY\"",
        "'display openbox_running'",
        "'start1 kernel_window_follows_fingerprint'",
    ] {
        assert!(
            script.contains(needle),
            "the container acceptance must keep the display assertion {needle}"
        );
    }
}
