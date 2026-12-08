//! Fingerprint specification admission and launch planning.
//!
//! Fingerprint flags are the kernel contract. Network controls are a separate
//! runtime/proxy contract and remain explicit in [`LaunchPlan`] rather than
//! becoming guessed Chromium argv entries. Enforcement is two-valued: `Declared`
//! means this launch applies a control the repository can point at and the start
//! probe verifies it; `Unsupported` means a proxied launch is refused and a
//! direct launch discloses reduced assurance. There is no launch-permitting
//! `unverified` state.
//!
//! `window` affects browser window geometry only, never `screen.*`; pseudo-headful
//! mode adjusts UA only and does not claim headful equivalence.

pub mod argv;
pub mod capability;
pub mod classify;
#[cfg(test)]
mod golden_tests;
pub(crate) mod iana_tz;
pub mod json;
pub mod locale;
#[cfg(test)]
mod locale_tests;
pub mod matrix;
#[cfg(test)]
mod matrix_tests;
pub mod persona;
#[cfg(test)]
mod persona_tests;
pub mod readback;
#[cfg(test)]
mod schema_tests;
pub mod spec;
pub mod spoofing;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod window_tests;

pub use argv::{
    Enforcement, HEADLESS_ARG, HEADLESS_LIMITATION, LaunchPlan, ModeArgs, NetworkControl,
    NetworkControls, NetworkScope, PSEUDO_HEADFUL_LIMITATION, build_launch_argv,
    build_launch_argv_for_mode,
};
pub use capability::{CapabilityManifest, load_pinned_manifest};
pub use classify::{
    Classification, HostBoundRecord, TraitClass, classify, classify_observed,
    excluded_from_seed_difference, record_host_bound, seed_difference_denominator,
};
pub use json::{LoadedSpec, parse_spec_json};
pub use locale::{LocaleWarning, NormalizedLocale, normalize_locale};
pub use matrix::{BrandMatrix, BrandSupport};
pub use persona::{CROSS_SYSTEM_LIMITATION, PersonaAssurance, admit_persona};
pub use readback::{ReadbackRecord, ReadbackVerdict};
pub use spec::{
    FingerprintSpec, NetworkDowngrade, validate_spec, validate_spec_acknowledged,
    validate_spec_with_manifest,
};
pub use spoofing::{SpoofingEffect, compare as compare_spoofing};
