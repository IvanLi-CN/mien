use super::argv::{Enforcement, NetworkScope, build_launch_argv};
use super::capability::CapabilityManifest;
use super::spec::{
    FingerprintSpec, Network, Platform, SCHEMA_VERSION, Spoof, Webrtc, Window, derive_traits,
    validate_spec_with_manifest,
};
use crate::error::ErrorCode;

fn valid_spec() -> FingerprintSpec {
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
    // 这些 fixture 是按 macOS 清单的能力写的；`pinned()` 在 Linux 上会给出
    // 另一份能力表，让负例验证到别的东西。
    CapabilityManifest::from_json_str(include_str!(
        "../../../../docs/contracts/manifests/fingerprint-chromium-148.0.7778.215-macos-arm64.json"
    ))
    .expect("macos manifest")
}

// PRD-FR-007
#[test]
fn validates_verified_spec_and_keeps_derived_traits_separate() {
    let spec = valid_spec();
    let validated = validate_spec_with_manifest(&spec, &manifest()).expect("valid spec");
    assert_eq!(validated.explicit, spec);
    assert_ne!(validated.derived, derive_traits(spec.seed.wrapping_add(1)));
}

// PRD-FR-013
#[test]
fn rejects_schema_version_with_stable_code() {
    let mut spec = valid_spec();
    spec.schema_version = SCHEMA_VERSION + 1;
    let error = validate_spec_with_manifest(&spec, &manifest()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
}

// PRD-FR-012
#[test]
fn rejects_unverified_manifest_values() {
    for mutation in 0_u8..4 {
        let mut spec = valid_spec();
        match mutation {
            0 => spec.brand = "Chrome".to_owned(),
            1 => spec.brand = "Vivaldi".to_owned(),
            2 => spec.hardware_concurrency = 8,
            _ => {
                spec.spoof = Some(Spoof {
                    font: Some(false),
                    ..Spoof::default()
                })
            }
        }
        let error = validate_spec_with_manifest(&spec, &manifest()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::KernelUnsupported);
    }
    let mut spec = valid_spec();
    spec.spoof = Some(Spoof {
        clientrects: Some(false),
        ..Spoof::default()
    });
    assert_eq!(
        validate_spec_with_manifest(&spec, &manifest())
            .unwrap_err()
            .code(),
        ErrorCode::KernelUnsupported
    );
}

// PRD-FR-010
#[test]
fn rejects_unsafe_network_settings_with_stable_codes() {
    let mut spec = valid_spec();
    spec.network.doh_mode = "auto".to_owned();
    assert_eq!(
        validate_spec_with_manifest(&spec, &manifest())
            .unwrap_err()
            .code(),
        ErrorCode::FingerprintInvalid
    );
    let mut spec = valid_spec();
    spec.network.ipv6_mode = "allow".to_owned();
    assert_eq!(
        validate_spec_with_manifest(&spec, &manifest())
            .unwrap_err()
            .code(),
        ErrorCode::FingerprintInvalid
    );
    let mut spec = valid_spec();
    spec.webrtc.disable_non_proxied_udp = false;
    assert_eq!(
        validate_spec_with_manifest(&spec, &manifest())
            .unwrap_err()
            .code(),
        ErrorCode::FingerprintInvalid
    );
}

/// `FP-006` 的参数层：逐类关闭只列出被关闭的类别，不牵动其他类别。
///
/// 判据要的「对应探针变化」需要真实内核；这里钉住的是它前面那一步 ——
/// `--disable-spoofing` 只带被关闭的类别，关闭一类不会顺手带上另一类，
/// 也不会在没有任何类别关闭时凭空出现。
#[test]
fn disable_spoofing_lists_exactly_the_categories_switched_off() {
    let caps = manifest();
    let path = std::path::Path::new("/synthetic/profile");
    let flag_of = |spec: &FingerprintSpec| {
        build_launch_argv(spec, &caps, path, NetworkScope::Direct)
            .expect("plan")
            .argv
            .into_iter()
            .find(|arg| arg.starts_with("--disable-spoofing"))
    };

    // 没关任何类别：这个参数根本不出现。
    assert_eq!(flag_of(&valid_spec()), None);

    // 只关 audio。
    let mut audio = valid_spec();
    audio.spoof = Some(Spoof {
        audio: Some(false),
        ..Spoof::default()
    });
    assert_eq!(
        flag_of(&audio).as_deref(),
        Some("--disable-spoofing=audio"),
        "closing audio must not drag canvas or gpu along"
    );

    // 只关 canvas。
    let mut canvas = valid_spec();
    canvas.spoof = Some(Spoof {
        canvas: Some(false),
        ..Spoof::default()
    });
    assert_eq!(
        flag_of(&canvas).as_deref(),
        Some("--disable-spoofing=canvas")
    );

    // 关两类：按 manifest 顺序列出，不多不少。
    let mut both = valid_spec();
    both.spoof = Some(Spoof {
        audio: Some(false),
        canvas: Some(false),
        ..Spoof::default()
    });
    assert_eq!(
        flag_of(&both).as_deref(),
        Some("--disable-spoofing=audio,canvas")
    );

    // 显式 `true` 是「保持开启」，不该出现。
    let mut keeping = valid_spec();
    keeping.spoof = Some(Spoof {
        audio: Some(true),
        canvas: Some(true),
        gpu: Some(true),
        ..Spoof::default()
    });
    assert_eq!(
        flag_of(&keeping),
        None,
        "explicitly keeping a category spoofed must not emit the flag"
    );
}

#[test]
fn argv_is_deterministic_and_network_controls_are_explicit_but_not_flags() {
    let spec = valid_spec();
    let caps = manifest();
    let first = build_launch_argv(
        &spec,
        &caps,
        std::path::Path::new("/synthetic/profile"),
        NetworkScope::Direct,
    )
    .expect("plan");
    for _ in 0..3 {
        let next = build_launch_argv(
            &spec,
            &caps,
            std::path::Path::new("/synthetic/profile"),
            NetworkScope::Direct,
        )
        .expect("plan");
        assert_eq!(next.argv, first.argv);
    }
    assert_eq!(
        first.argv,
        [
            "--user-data-dir=/synthetic/profile",
            "--fingerprint=148001",
            "--fingerprint-platform=macos",
            "--fingerprint-platform-version=14.5",
            "--fingerprint-brand=Edge",
            "--fingerprint-brand-version=148.0.0.0",
            "--fingerprint-hardware-concurrency=12",
            "--lang=en-US",
            "--accept-lang=en-US,en",
            "--timezone=America/Los_Angeles",
            "--window-size=1280,720",
        ]
    );
    assert_eq!(first.network.doh_mode.value, "disabled");
    assert_eq!(first.network.doh_mode.status, Enforcement::Declared);
    assert_eq!(first.network.ipv6_mode.value, "block");
    // 无 IPv6 阻断开关，直连也没有代理路径；直连不声称该控制。
    assert_eq!(first.network.ipv6_mode.status, Enforcement::Unsupported);
    assert!(first.network.disable_non_proxied_udp.value);
    assert_eq!(
        first.network.disable_non_proxied_udp.status,
        Enforcement::Declared
    );

    // 代理路径是 IPv6 `block` 声明在代码里指向的控制：同一清单、同一规格，
    // 代理范围下该控制才是可执行的。
    let proxied = build_launch_argv(
        &spec,
        &caps,
        std::path::Path::new("/synthetic/profile"),
        NetworkScope::Proxied,
    )
    .expect("proxied plan");
    assert_eq!(proxied.argv, first.argv);
    assert_eq!(proxied.network.ipv6_mode.status, Enforcement::Declared);
    assert_ne!(derive_traits(148001), derive_traits(148002));
}

#[test]
fn rejects_unknown_credentials_and_missing_window() {
    let mut value = serde_json::to_value(valid_spec()).expect("serialize");
    value["proxy_password"] = serde_json::json!("secret");
    assert!(
        serde_json::from_value::<FingerprintSpec>(value)
            .unwrap_err()
            .to_string()
            .contains("unknown field")
    );
    let mut value = serde_json::to_value(valid_spec()).expect("serialize");
    value.as_object_mut().unwrap().remove("window");
    assert!(
        serde_json::from_value::<FingerprintSpec>(value)
            .unwrap_err()
            .to_string()
            .contains("missing field `window`")
    );
}

// PRD-FR-008
#[test]
fn generated_seed_is_cryptographically_sourced_and_nonzero() {
    assert_ne!(super::spec::generate_seed().expect("system CSPRNG"), 0);
}
