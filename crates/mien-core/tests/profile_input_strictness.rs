//! `VER-PROFILE-014`：档案创建与更新输入只接受声明字段。
//!
//! 窗口尺寸只存在于 `fingerprint.window`；顶层 `window` 或任意未知顶层字段必须被
//! 拒绝，而不是被静默忽略。

use mien_core::domain::profile::{CreateProfile, ProfilePatch};
use serde_json::{Value, json};

/// 核心输入承载完整的持久化规格，因此带 `seed`；窗口只在 `fingerprint.window`。
fn fingerprint() -> Value {
    json!({
        "schema_version": 1,
        "seed": 42,
        "platform": "macos",
        "platform_version": "14.5",
        "brand": "Edge",
        "brand_version": "148.0.0.0",
        "hardware_concurrency": 12,
        "languages": ["en-US", "en"],
        "timezone": "America/Los_Angeles",
        "window": { "width": 1280, "height": 720 },
        "webrtc": { "disable_non_proxied_udp": true },
        "network": { "doh_mode": "disabled", "ipv6_mode": "block" },
    })
}

fn create_body() -> Value {
    json!({
        "name": "strict",
        "fingerprint": fingerprint(),
        "mode": "headful",
    })
}

#[test]
fn create_input_rejects_a_top_level_window() {
    let mut body = create_body();
    body["window"] = json!({ "width": 800, "height": 600 });
    let error = serde_json::from_value::<CreateProfile>(body).expect_err("top-level window");
    assert!(
        error.to_string().contains("unknown field `window`"),
        "a top-level window must be rejected: {error}"
    );
}

#[test]
fn create_input_rejects_any_unknown_top_level_field() {
    let mut body = create_body();
    body["display"] = json!("headful");
    let error = serde_json::from_value::<CreateProfile>(body).expect_err("unknown field");
    assert!(
        error.to_string().contains("unknown field `display`"),
        "any unknown top-level field must be rejected: {error}"
    );
}

#[test]
fn create_input_accepts_a_window_only_inside_the_fingerprint() {
    let parsed: CreateProfile = serde_json::from_value(create_body()).expect("valid input");
    assert_eq!(parsed.fingerprint.window.width, 1280);
    assert_eq!(parsed.fingerprint.window.height, 720);
}

#[test]
fn patch_input_rejects_a_top_level_window() {
    let body = json!({
        "name": "renamed",
        "window": { "width": 800, "height": 600 },
    });
    let error = serde_json::from_value::<ProfilePatch>(body).expect_err("top-level window");
    assert!(
        error.to_string().contains("unknown field `window`"),
        "a top-level window must be rejected: {error}"
    );
}

#[test]
fn patch_input_rejects_any_unknown_top_level_field() {
    let body = json!({ "display": "headful" });
    let error = serde_json::from_value::<ProfilePatch>(body).expect_err("unknown field");
    assert!(
        error.to_string().contains("unknown field `display`"),
        "any unknown top-level field must be rejected: {error}"
    );
}

#[test]
fn patch_input_accepts_a_window_only_inside_the_fingerprint() {
    let parsed: ProfilePatch =
        serde_json::from_value(json!({ "fingerprint": fingerprint() })).expect("valid patch");
    let spec = parsed.fingerprint.expect("fingerprint");
    assert_eq!(spec.window.width, 1280);
    assert_eq!(spec.window.height, 720);
}
