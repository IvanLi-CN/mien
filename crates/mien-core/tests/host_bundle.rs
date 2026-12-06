//! 桌面安装包的最低系统版本（PRD-FR-032）。
//!
//! 产品只承诺 Apple Silicon 上的 macOS 13 及以上。Tauri 2 把该承诺写进
//! `bundle.macOS.minimumSystemVersion`，打包器据此写 `LSMinimumSystemVersion`；
//! 写错键名（例如 `MacOS` 或 `minimum_system_version`）不会报错，只是静默地不生效，
//! 于是旧系统上装出来的应用在第一次调用 13 才有的 API 时崩溃。所以这里直接读
//! 真实配置，而不是信任它"应该配了"。

use std::path::PathBuf;

fn tauri_config() -> serde_json::Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../src-tauri/tauri.conf.json")
        .canonicalize()
        .expect("src-tauri/tauri.conf.json exists");
    let text = std::fs::read_to_string(&path).expect("tauri.conf.json is readable");
    serde_json::from_str(&text).expect("tauri.conf.json is valid JSON")
}

// PRD-NFR-001
// PRD-FR-032
#[test]
fn the_bundle_declares_macos_13_as_the_minimum() {
    let config = tauri_config();
    let version = &config["bundle"]["macOS"]["minimumSystemVersion"];
    assert_eq!(
        version.as_str(),
        Some("13.0"),
        "bundle.macOS.minimumSystemVersion must be the string \"13.0\", got {version}"
    );
}

/// 打包必须开启并产出 `.app`，否则最低版本没有一个会写进 `Info.plist` 的落点。
#[test]
fn the_bundle_is_active_and_targets_an_app() {
    let config = tauri_config();
    let targets = config["bundle"]["targets"]
        .as_array()
        .expect("bundle.targets is an array");
    assert!(
        targets.iter().any(|target| target == "app"),
        "the desktop bundle must produce an .app: {targets:?}"
    );
    assert_eq!(
        config["bundle"]["active"],
        serde_json::Value::Bool(true),
        "the bundle must be enabled, otherwise the minimum version is never written"
    );
}
