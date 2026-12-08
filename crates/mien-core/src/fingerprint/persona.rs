//! Host-aligned persona admission (`REQ-FP-008`).
//!
//! A persona whose platform differs from the host is an advanced option, never
//! a default: it carries a reduced-assurance marker, and a launch is refused
//! until the caller passes the explicit confirmation. The confirmation is a
//! spec/launch input — nothing here reads an environment variable or silently
//! rewrites the user's platform to the host.

use crate::error::CoreError;

use super::capability;
use super::spec::Platform;

/// Stable marker appended to launch disclosures and profile limitations for a
/// cross-system persona.
pub const CROSS_SYSTEM_LIMITATION: &str = "Cross-system persona: the declared platform differs from the host; host fonts, display and graphics stack may leak. Every launch requires the explicit cross-system confirmation.";

/// Whether a spec's persona platform matches the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonaAssurance {
    /// The persona platform is the host platform.
    HostAligned,
    /// The persona platform differs from the host; a launch that reached this
    /// value was confirmed.
    CrossSystem,
}

impl PersonaAssurance {
    /// Classify `platform` against `host`.
    ///
    /// An undetermined host (`None`) can never claim alignment: the safe
    /// classification is cross-system, which then needs confirmation.
    pub fn resolve(host: Option<Platform>, platform: Platform) -> Self {
        if host == Some(platform) {
            Self::HostAligned
        } else {
            Self::CrossSystem
        }
    }

    /// Classify against the running host.
    pub fn for_host(platform: Platform) -> Self {
        Self::resolve(Platform::host(), platform)
    }

    pub const fn is_cross_system(self) -> bool {
        matches!(self, Self::CrossSystem)
    }

    /// A cross-system persona always carries reduced assurance.
    pub const fn reduced_assurance(self) -> bool {
        self.is_cross_system()
    }

    /// Disclosure the response must carry; `None` for a host-aligned persona.
    pub const fn limitation(self) -> Option<&'static str> {
        match self {
            Self::HostAligned => None,
            Self::CrossSystem => Some(CROSS_SYSTEM_LIMITATION),
        }
    }

    /// Append the reduced-assurance marker to a limitation/disclosure list.
    pub fn push_limitation(self, out: &mut Vec<String>) {
        if let Some(marker) = self.limitation() {
            out.push(marker.to_owned());
        }
    }
}

/// Admit a persona for a launch.
///
/// `confirmed` is the spec/launch input that carries the user's explicit
/// cross-system choice. Without it a cross-system persona is refused with
/// `FINGERPRINT_INVALID` before the profile directory exists or a kernel
/// process is spawned; a host-aligned persona never needs it.
///
/// # Errors
/// The persona is cross-system and the caller did not confirm it.
pub fn admit_persona(
    host: Option<Platform>,
    platform: Platform,
    confirmed: bool,
) -> Result<PersonaAssurance, CoreError> {
    let assurance = PersonaAssurance::resolve(host, platform);
    if assurance.is_cross_system() && !confirmed {
        return Err(capability::invalid(format!(
            "cross-system persona `{}` requires explicit confirmation",
            platform.as_str()
        )));
    }
    Ok(assurance)
}
