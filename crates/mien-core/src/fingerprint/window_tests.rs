use super::capability::CapabilityManifest;
use super::spec::{
    FingerprintSpec, Network, Platform, SCHEMA_VERSION, Webrtc, Window, validate_spec_with_manifest,
};
use crate::error::{CoreError, ErrorCode};

const PINNED_MANIFEST: &str = include_str!(
    "../../../../docs/contracts/manifests/fingerprint-chromium-148.0.7778.215-macos-arm64.json"
);

/// 除窗口尺寸外与钉住清单匹配的规格；用来把断言钉在窗口这一条上。
fn macos_spec(window: Window) -> FingerprintSpec {
    FingerprintSpec {
        schema_version: SCHEMA_VERSION,
        seed: 148001,
        platform: Platform::Macos,
        platform_version: "14.5".to_owned(),
        brand: "Edge".to_owned(),
        brand_version: "148.0.0.0".to_owned(),
        hardware_concurrency: 12,
        languages: vec!["en-US".to_owned()],
        timezone: "America/Los_Angeles".to_owned(),
        window,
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

fn describe(error: &CoreError) -> String {
    match error {
        CoreError::Validation { message, .. } => message.clone(),
        other => format!("{other:?}"),
    }
}

#[test]
fn rejects_window_dimensions_outside_manifest_candidates() {
    let spec = macos_spec(Window {
        width: 800,
        height: 600,
    });
    let manifest = CapabilityManifest::pinned().expect("pinned manifest");
    let error = validate_spec_with_manifest(&spec, &manifest).unwrap_err();
    assert_eq!(error.code(), ErrorCode::KernelUnsupported);
}

// VER-FP-007
/// 越界值必须回报**可选范围**，而不只是「不允许」。
///
/// 候选集合本来就来自清单，不是秘密；把它写进消息，排障才有下一步。
#[test]
fn an_out_of_candidates_value_reports_the_allowed_range() {
    let spec = macos_spec(Window {
        width: 800,
        height: 600,
    });
    let manifest = CapabilityManifest::pinned().expect("pinned manifest");
    let error = validate_spec_with_manifest(&spec, &manifest).unwrap_err();
    assert_eq!(error.code(), ErrorCode::KernelUnsupported);
    let message = describe(&error);
    assert!(message.contains("allowed:"), "{message}");
    assert!(
        message.contains("1024,768"),
        "the message must name the candidates: {message}"
    );
}

// VER-FP-007
#[test]
fn a_manifest_without_window_candidates_is_rejected() {
    let mut manifest: serde_json::Value =
        serde_json::from_str(PINNED_MANIFEST).expect("pinned manifest json");
    manifest["flags"]["window-size"]["values"] = serde_json::json!([]);
    let error = CapabilityManifest::from_json_str(&manifest.to_string()).unwrap_err();
    assert!(
        describe(&error).contains("must declare candidates"),
        "{}",
        describe(&error)
    );
}

// VER-FP-007
#[test]
fn per_platform_values_must_cover_every_platform() {
    let mut manifest: serde_json::Value =
        serde_json::from_str(PINNED_MANIFEST).expect("pinned manifest json");
    let window = &mut manifest["flags"]["window-size"];
    window["values"] = serde_json::json!([]);
    // 只声明两个平台：第三个平台没有候选，无法判定。
    window["per_platform_values"] = serde_json::json!({
        "macos": ["1024,768"],
        "linux": ["1024,768"],
    });
    let error = CapabilityManifest::from_json_str(&manifest.to_string()).unwrap_err();
    assert!(
        describe(&error).contains("must cover every platform"),
        "{}",
        describe(&error)
    );
}

// VER-FP-007
/// `per_platform_values` 是权威，不与 `values` 合并。
///
/// 合并会让「这个平台没声明」与「声明了但恰好等于共享列表」无法区分，
/// 于是清单作者以为收紧了的取值其实没有收紧。
#[test]
fn per_platform_values_supersede_the_shared_list() {
    let mut manifest: serde_json::Value =
        serde_json::from_str(PINNED_MANIFEST).expect("pinned manifest json");
    let window = &mut manifest["flags"]["window-size"];
    window["values"] = serde_json::json!(["1920,1080"]);
    window["per_platform_values"] = serde_json::json!({
        "macos": ["1024,768"],
        "linux": ["1024,768"],
        "windows": ["1024,768"],
    });
    let parsed = CapabilityManifest::from_json_str(&manifest.to_string()).expect("valid manifest");
    let flag = parsed.flags.get("window-size").expect("window-size flag");
    assert_eq!(
        parsed.values_for(flag, Platform::Macos).len(),
        1,
        "per_platform_values must not merge with values"
    );
    // `1920,1080` 只在 `values` 里，按权威规则对 macOS 不可用。
    let error = validate_spec_with_manifest(
        &macos_spec(Window {
            width: 1920,
            height: 1080,
        }),
        &parsed,
    )
    .unwrap_err();
    assert_eq!(error.code(), ErrorCode::KernelUnsupported);
}
