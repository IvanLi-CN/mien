//! `VER-FP-005`: the brand/platform/version matrix is explicit per platform and
//! is built from manifest data, not from a second hard-coded table.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::capability::CapabilityManifest;
use super::spec::{
    FingerprintSpec, Network, Platform, SCHEMA_VERSION, Webrtc, Window, validate_spec_with_manifest,
};
use crate::error::{CoreError, ErrorCode};

const VERSION: &str = "148.0.7778.215";

const PINNED: &str = include_str!(
    "../../../../docs/contracts/manifests/fingerprint-chromium-148.0.7778.215-macos-arm64.json"
);

/// 发布清单里的三份 148 构件；矩阵在每一份上都应成立。
const MANIFESTS: [&str; 3] = ["windows-x64", "macos-arm64", "linux-x86_64"];

const PLATFORMS: [Platform; 3] = [Platform::Windows, Platform::Macos, Platform::Linux];

fn pinned() -> CapabilityManifest {
    CapabilityManifest::from_json_str(PINNED).expect("pinned manifest")
}

fn pinned_json() -> Value {
    serde_json::from_str(PINNED).expect("pinned manifest json")
}

fn manifest_path(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/contracts/manifests")
        .join(format!("fingerprint-chromium-{VERSION}-{file}.json"))
}

fn manifest_from(value: &Value) -> CapabilityManifest {
    CapabilityManifest::from_json_str(&value.to_string()).expect("mutated manifest")
}

fn describe(error: &CoreError) -> String {
    match error {
        CoreError::Validation { message, .. } => message.clone(),
        other => format!("{other:?}"),
    }
}

/// 除品牌三元组外与钉住清单匹配的规格；断言只落在矩阵这一条上。
fn spec(platform: Platform, brand: &str, brand_version: &str) -> FingerprintSpec {
    FingerprintSpec {
        schema_version: SCHEMA_VERSION,
        seed: 148_001,
        platform,
        platform_version: match platform {
            Platform::Windows => "10.0.0",
            Platform::Macos => "14.5",
            Platform::Linux => "6.8.0",
        }
        .to_owned(),
        brand: brand.to_owned(),
        brand_version: brand_version.to_owned(),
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

#[test]
fn every_platform_row_is_built_from_the_manifest() {
    let matrix = pinned().brand_matrix().expect("matrix");
    let rows: Vec<_> = matrix.rows().collect();
    assert_eq!(
        rows.iter().map(|row| row.platform).collect::<Vec<_>>(),
        PLATFORMS.to_vec(),
        "the matrix must cover windows, macos and linux explicitly"
    );
    for row in rows {
        assert_eq!(
            row.brands,
            vec!["Edge".to_owned(), "Opera".to_owned()],
            "brands come from the manifest for {}",
            row.platform.as_str()
        );
        assert!(
            row.versions.is_empty(),
            "the pinned manifest declares no exact brand versions"
        );
        assert_eq!(row.max_major, 148, "the ceiling is the kernel major");
    }
}

/// `VER-FP-005` 方法：每个品牌在每个画像平台上的版本组合。
#[test]
fn every_released_manifest_admits_edge_and_opera_on_every_persona_platform() {
    for file in MANIFESTS {
        let manifest = CapabilityManifest::from_path(&manifest_path(file)).expect(file);
        for platform in PLATFORMS {
            for brand in ["Edge", "Opera"] {
                for version in ["148.0.0.0", "148.1.2.3"] {
                    validate_spec_with_manifest(&spec(platform, brand, version), &manifest)
                        .unwrap_or_else(|error| {
                            panic!(
                                "{file} must admit {brand} {version} on {}: {}",
                                platform.as_str(),
                                describe(&error)
                            )
                        });
                }
            }
        }
    }
}

#[test]
fn a_brand_the_manifest_does_not_declare_is_rejected_on_every_platform() {
    for platform in PLATFORMS {
        for brand in ["Chrome", "Vivaldi"] {
            let error = validate_spec_with_manifest(&spec(platform, brand, "148.0.0.0"), &pinned())
                .expect_err("undeclared brand");
            assert_eq!(
                error.code(),
                ErrorCode::KernelUnsupported,
                "{brand} on {}",
                platform.as_str()
            );
            let message = describe(&error);
            assert!(
                message.contains("fingerprint-brand") && message.contains("allowed: Edge, Opera"),
                "{message}"
            );
        }
    }
}

#[test]
fn a_platform_scoped_brand_list_rejects_the_brand_on_the_other_platform() {
    let mut value = pinned_json();
    value["flags"]["fingerprint-brand"] = json!({
        "values": ["Edge", "Opera"],
        "per_platform_values": {
            "windows": ["Edge"],
            "macos": ["Edge", "Opera"],
            "linux": ["Edge", "Opera"]
        }
    });
    let manifest = manifest_from(&value);

    validate_spec_with_manifest(&spec(Platform::Macos, "Opera", "148.0.0.0"), &manifest)
        .expect("macos declares Opera");

    let error =
        validate_spec_with_manifest(&spec(Platform::Windows, "Opera", "148.0.0.0"), &manifest)
            .expect_err("windows does not declare Opera");
    assert_eq!(error.code(), ErrorCode::KernelUnsupported);
    let message = describe(&error);
    assert!(
        message.contains("on windows") && message.contains("allowed: Edge"),
        "the rejection must name the platform and its candidates: {message}"
    );

    let matrix = manifest.brand_matrix().expect("matrix");
    assert_eq!(
        matrix
            .support(Platform::Windows)
            .expect("windows row")
            .brands,
        vec!["Edge".to_owned()]
    );
    assert_eq!(
        matrix.support(Platform::Macos).expect("macos row").brands,
        vec!["Edge".to_owned(), "Opera".to_owned()]
    );
}

#[test]
fn a_brand_major_above_the_kernel_major_is_rejected() {
    let error = validate_spec_with_manifest(&spec(Platform::Macos, "Edge", "149.0.0.0"), &pinned())
        .expect_err("a brand cannot claim a browser newer than the kernel");
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
    assert!(
        describe(&error).contains("cannot exceed kernel major 148"),
        "{}",
        describe(&error)
    );

    validate_spec_with_manifest(&spec(Platform::Macos, "Edge", "148.0.0.0"), &pinned())
        .expect("the kernel major itself is admitted");

    // 上限来自清单，不是常量：把内核主版本抬高后同一个品牌版本就合法了。
    let mut value = pinned_json();
    value["kernel_version"] = json!("150.0.7778.215");
    let raised = manifest_from(&value);
    validate_spec_with_manifest(&spec(Platform::Macos, "Edge", "149.0.0.0"), &raised)
        .expect("149 is below the raised kernel major");
}

#[test]
fn declared_brand_versions_are_authoritative_per_platform() {
    let mut value = pinned_json();
    value["flags"]["fingerprint-brand-version"] = json!({
        "type": "string",
        "values": ["148.0.0.0", "148.0.1.0"],
        "per_platform_values": {
            "windows": ["148.0.0.0"],
            "macos": ["148.0.0.0", "148.0.1.0"],
            "linux": ["148.0.0.0", "148.0.1.0"]
        }
    });
    let manifest = manifest_from(&value);

    validate_spec_with_manifest(&spec(Platform::Macos, "Edge", "148.0.1.0"), &manifest)
        .expect("macos declares this version");

    let error =
        validate_spec_with_manifest(&spec(Platform::Windows, "Edge", "148.0.1.0"), &manifest)
            .expect_err("windows does not declare this version");
    assert_eq!(error.code(), ErrorCode::KernelUnsupported);
    assert!(
        describe(&error).contains("fingerprint-brand-version")
            && describe(&error).contains("on windows"),
        "{}",
        describe(&error)
    );

    let outside =
        validate_spec_with_manifest(&spec(Platform::Macos, "Edge", "148.0.2.0"), &manifest)
            .expect_err("a version outside the declared set is rejected");
    assert_eq!(outside.code(), ErrorCode::KernelUnsupported);
}
