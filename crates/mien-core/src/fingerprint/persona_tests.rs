//! `VER-FP-008`: host-aligned default, cross-system reduced-assurance marker,
//! and refusal of an unconfirmed cross-system launch.

use super::persona::{CROSS_SYSTEM_LIMITATION, PersonaAssurance, admit_persona};
use super::spec::{FingerprintSpec, Platform};
use crate::error::{CoreError, ErrorCode};

fn describe(error: &CoreError) -> String {
    match error {
        CoreError::Validation { message, .. } => message.clone(),
        other => format!("{other:?}"),
    }
}

#[test]
fn a_fresh_spec_defaults_to_the_host_platform() {
    let host = Platform::host().expect("this build runs on windows, macos or linux");
    let spec = FingerprintSpec::host_aligned().expect("host-aligned spec");
    assert_eq!(
        spec.platform, host,
        "the default persona platform must be the host platform"
    );
    assert_eq!(
        PersonaAssurance::for_host(spec.platform),
        PersonaAssurance::HostAligned
    );
    assert!(!PersonaAssurance::for_host(spec.platform).reduced_assurance());
}

#[test]
fn a_cross_system_spec_carries_the_reduced_assurance_marker() {
    for (host, platform) in [
        (Platform::Linux, Platform::Macos),
        (Platform::Macos, Platform::Windows),
        (Platform::Windows, Platform::Linux),
    ] {
        let assurance = PersonaAssurance::resolve(Some(host), platform);
        assert!(
            assurance.is_cross_system(),
            "{} on {} is cross-system",
            platform.as_str(),
            host.as_str()
        );
        assert!(assurance.reduced_assurance());
        assert_eq!(assurance.limitation(), Some(CROSS_SYSTEM_LIMITATION));
    }
    assert_eq!(PersonaAssurance::HostAligned.limitation(), None);
}

#[test]
fn an_unconfirmed_cross_system_launch_is_refused_with_a_stable_code() {
    let error = admit_persona(Some(Platform::Linux), Platform::Macos, false)
        .expect_err("an unconfirmed cross-system launch must be refused");
    assert_eq!(error.code(), ErrorCode::FingerprintInvalid);
    assert!(
        describe(&error).contains("cross-system persona `macos` requires explicit confirmation"),
        "{}",
        describe(&error)
    );

    assert_eq!(
        admit_persona(Some(Platform::Linux), Platform::Macos, true)
            .expect("the explicit confirmation admits the same combination"),
        PersonaAssurance::CrossSystem,
        "the explicit confirmation admits the same combination"
    );
    assert_eq!(
        admit_persona(Some(Platform::Macos), Platform::Macos, false)
            .expect("a host-aligned persona never needs the confirmation"),
        PersonaAssurance::HostAligned,
        "a host-aligned persona never needs the confirmation"
    );
}

#[test]
fn an_undetermined_host_cannot_claim_alignment() {
    let assurance = PersonaAssurance::resolve(None, Platform::Linux);
    assert!(assurance.is_cross_system());
    assert_eq!(
        admit_persona(None, Platform::Linux, false)
            .expect_err("an unknown host is not alignment")
            .code(),
        ErrorCode::FingerprintInvalid
    );
}
