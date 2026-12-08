//! VER-FP-013：规格 schema 版本、可迁移规格的保留语义与未知字段策略。

use serde_json::{Value, json};

use super::json::parse_spec_json;
use super::spec::{FingerprintSpec, Network, Platform, SCHEMA_VERSION, Webrtc, Window};
use crate::error::ErrorCode;

/// 一份 v1 文档：种子、显式字段与旧拼写的 locale 都在里面。
fn document(version: u32) -> Value {
    json!({
        "schema_version": version,
        "seed": 424242,
        "platform": "macos",
        "platform_version": "14.5",
        "brand": "Edge",
        "brand_version": "148.0.0.0",
        "hardware_concurrency": 12,
        "languages": ["EN-us", "fr_fr"],
        "timezone": "US/Pacific",
        "window": {"width": 1280, "height": 720},
        "webrtc": {"disable_non_proxied_udp": true},
        "network": {"doh_mode": "disabled", "ipv6_mode": "block"}
    })
}

fn load(value: &Value) -> Result<super::json::LoadedSpec, crate::error::CoreError> {
    parse_spec_json(&value.to_string())
}

// VER-FP-013
#[test]
fn a_migratable_spec_keeps_the_seed_and_every_explicit_field() {
    let loaded = load(&document(1)).expect("v1 is migratable");
    assert_eq!(loaded.source_schema_version, 1);
    assert!(loaded.migrated());
    // 逐字段相等：种子与其余显式字段原样保留，只有 locale 写法与版本前进。
    assert_eq!(
        loaded.spec,
        FingerprintSpec {
            schema_version: SCHEMA_VERSION,
            seed: 424242,
            platform: Platform::Macos,
            platform_version: "14.5".to_owned(),
            brand: "Edge".to_owned(),
            brand_version: "148.0.0.0".to_owned(),
            hardware_concurrency: 12,
            languages: vec!["en-US".to_owned(), "fr-FR".to_owned()],
            timezone: "America/Los_Angeles".to_owned(),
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
    );
}

// VER-FP-013
#[test]
fn a_current_spec_is_loaded_without_migration() {
    let mut document = document(SCHEMA_VERSION);
    document["languages"] = json!(["en-US"]);
    document["timezone"] = json!("UTC");
    let loaded = load(&document).expect("current version");
    assert_eq!(loaded.source_schema_version, SCHEMA_VERSION);
    assert!(!loaded.migrated());
    assert_eq!(loaded.spec.schema_version, SCHEMA_VERSION);
}

// VER-FP-013
#[test]
fn an_unsupported_schema_version_is_rejected_with_a_stable_code() {
    for version in [0, SCHEMA_VERSION + 1, 99] {
        let error = load(&document(version)).unwrap_err();
        assert_eq!(error.code(), ErrorCode::FingerprintInvalid, "{version}");
        assert!(
            error.to_string().contains("unsupported schema_version"),
            "{error}"
        );
    }
    let mut supplied = document(SCHEMA_VERSION);
    supplied["schema_version"] = json!("2");
    let error = load(&supplied).unwrap_err();
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
}

// VER-FP-013
#[test]
fn a_spec_that_cannot_be_migrated_is_rejected() {
    let mut document = document(1);
    document["timezone"] = json!("Mars/Olympus");
    let error = load(&document).unwrap_err();
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
    assert!(error.to_string().contains("cannot be migrated"), "{error}");
}

// VER-FP-013
#[test]
fn unknown_fields_are_rejected_instead_of_silently_dropped() {
    let mut supplied = document(SCHEMA_VERSION);
    supplied["window_json"] = json!({"width": 1280, "height": 720});
    let error = load(&supplied).unwrap_err();
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
    assert!(
        error.to_string().contains("unknown field `window_json`"),
        "{error}"
    );

    // 嵌套层同样拒绝：`window` 只接受 width/height。
    let mut supplied = document(SCHEMA_VERSION);
    supplied["window"]["screen_width"] = json!(1920);
    let error = load(&supplied).unwrap_err();
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
}
