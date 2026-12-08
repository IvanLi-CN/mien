//! VER-FP-006：语言与时区作为一个 locale 集合校验、规范化并给出地区冲突警告。

use super::capability::CapabilityManifest;
use super::locale::{LocaleWarning, normalize_locale};
use super::spec::{
    FingerprintSpec, Network, Platform, SCHEMA_VERSION, Webrtc, Window, validate_spec_with_manifest,
};
use crate::error::ErrorCode;

const PINNED_MANIFEST: &str = include_str!(
    "../../../../docs/contracts/manifests/fingerprint-chromium-148.0.7778.215-macos-arm64.json"
);

fn macos_spec() -> FingerprintSpec {
    FingerprintSpec {
        schema_version: SCHEMA_VERSION,
        seed: 148001,
        platform: Platform::Macos,
        platform_version: "14.5".to_owned(),
        brand: "Edge".to_owned(),
        brand_version: "148.0.0.0".to_owned(),
        hardware_concurrency: 12,
        languages: vec!["en-US".to_owned(), "en".to_owned()],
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
}

fn manifest() -> CapabilityManifest {
    CapabilityManifest::pinned().expect("pinned manifest")
}

fn languages(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

// VER-FP-006
#[test]
fn an_empty_language_list_is_rejected() {
    let error = normalize_locale(&[], "America/Los_Angeles", None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
    assert!(error.to_string().contains("languages"), "{error}");
}

// VER-FP-006
#[test]
fn duplicate_languages_are_rejected_before_and_after_normalization() {
    let error =
        normalize_locale(&languages(&["en-US", "en-US"]), "America/Los_Angeles", None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
    assert!(error.to_string().contains("duplicates"), "{error}");

    // `EN-us` 规范化成 `en-US`，与已有项重复；重复判定必须发生在规范化之后。
    let error =
        normalize_locale(&languages(&["en-US", "EN-us"]), "America/Los_Angeles", None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
}

// VER-FP-006
#[test]
fn malformed_languages_are_rejected() {
    for value in ["e", "english", "en--US", "en-", "-US", "en-*", "1n-US"] {
        let error =
            normalize_locale(&languages(&[value]), "America/Los_Angeles", None).unwrap_err();
        assert_eq!(error.code(), ErrorCode::FingerprintInvalid, "{value}");
    }
}

// VER-FP-006
#[test]
fn a_language_outside_the_manifest_candidates_is_rejected() {
    let mut manifest: serde_json::Value =
        serde_json::from_str(PINNED_MANIFEST).expect("pinned manifest json");
    manifest["flags"]["lang"]["values"] = serde_json::json!(["en-US"]);
    let manifest = CapabilityManifest::from_json_str(&manifest.to_string()).expect("manifest");

    let mut spec = macos_spec();
    spec.languages = languages(&["tlh"]);
    let error = validate_spec_with_manifest(&spec, &manifest).unwrap_err();
    assert_eq!(error.code(), ErrorCode::KernelUnsupported);
    assert!(error.to_string().contains("tlh"), "{error}");
}

// VER-FP-006
#[test]
fn unknown_timezones_are_rejected() {
    for value in ["Mars/Olympus", "America/Nowhere", "america/los_angeles", ""] {
        let error = normalize_locale(&languages(&["en-US"]), value, None).unwrap_err();
        assert_eq!(error.code(), ErrorCode::FingerprintInvalid, "{value}");
    }
}

// VER-FP-006
#[test]
fn legal_but_non_canonical_values_are_normalized() {
    let locale = normalize_locale(
        &languages(&["EN-us", "fr_fr", "zh-Hant-tw"]),
        "US/Pacific",
        None,
    )
    .expect("legal values");
    assert_eq!(locale.languages, ["en-US", "fr-FR", "zh-Hant-TW"]);
    assert_eq!(locale.timezone, "America/Los_Angeles");
    assert!(locale.warnings.is_empty());

    // 旧名映射到规范名，最常见的 UTC 拼写保持不变。
    assert_eq!(
        normalize_locale(&languages(&["en"]), "Asia/Calcutta", None)
            .unwrap()
            .timezone,
        "Asia/Kolkata"
    );
    assert_eq!(
        normalize_locale(&languages(&["en"]), "UTC", None)
            .unwrap()
            .timezone,
        "UTC"
    );
    assert_eq!(
        normalize_locale(&languages(&["en"]), "Etc/UTC", None)
            .unwrap()
            .timezone,
        "UTC"
    );

    // 规范化不发明用户没写的区域：`en` 仍然没有区域。
    let locale = normalize_locale(&languages(&["en"]), "Europe/Berlin", None).unwrap();
    assert_eq!(locale.languages, ["en"]);
    assert_eq!(locale.timezone, "Europe/Berlin");
}

// VER-FP-006
#[test]
fn a_proxy_region_conflict_warns_and_leaves_the_values_untouched() {
    let supplied = languages(&["en-US", "en"]);
    let locale = normalize_locale(&supplied, "America/Los_Angeles", Some("jp")).expect("valid");
    assert_eq!(locale.languages, supplied);
    assert_eq!(locale.timezone, "America/Los_Angeles");
    assert_eq!(
        locale.warnings,
        vec![LocaleWarning::ProxyRegionMismatch {
            proxy_region: "JP".to_owned(),
            declared_regions: vec!["US".to_owned()],
        }]
    );

    // 时区单独声明的地区也算：`en` + 东京 + JP 一致，+ US 冲突。
    assert!(
        normalize_locale(&languages(&["en"]), "Asia/Tokyo", Some("JP"))
            .unwrap()
            .warnings
            .is_empty()
    );
    let locale = normalize_locale(&languages(&["en"]), "Asia/Tokyo", Some("US")).unwrap();
    assert_eq!(
        locale.warnings,
        vec![LocaleWarning::ProxyRegionMismatch {
            proxy_region: "US".to_owned(),
            declared_regions: vec!["JP".to_owned()],
        }]
    );

    // 与小写地区写法一致时不告警。
    assert!(
        normalize_locale(&supplied, "America/Los_Angeles", Some("us"))
            .unwrap()
            .warnings
            .is_empty()
    );
}

// VER-FP-006
#[test]
fn spec_validation_returns_the_normalized_locale_and_keeps_user_values() {
    let mut spec = macos_spec();
    spec.languages = languages(&["EN-us"]);
    spec.timezone = "Asia/Calcutta".to_owned();
    let validated = validate_spec_with_manifest(&spec, &manifest()).expect("valid spec");
    assert_eq!(validated.locale.languages, ["en-US"]);
    assert_eq!(validated.locale.timezone, "Asia/Kolkata");
    assert_eq!(validated.explicit, spec);
    assert!(validated.locale.warnings.is_empty());
}

// VER-FP-006
#[test]
fn a_malformed_language_fails_spec_validation_with_a_stable_code() {
    let mut spec = macos_spec();
    spec.languages = languages(&["en--US"]);
    let error = validate_spec_with_manifest(&spec, &manifest()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
}
