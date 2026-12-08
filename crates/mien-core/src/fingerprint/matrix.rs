//! Brand / platform / brand-version admission matrix (`REQ-FP-005`).
//!
//! One row per persona platform, built from the installed kernel manifest and
//! nothing else: brand candidates come from `fingerprint-brand` (with
//! `per_platform_values` authoritative over `values`), exact brand versions
//! from `fingerprint-brand-version` (an empty set means "any syntactically
//! valid version"), and the version ceiling from the manifest kernel major.
//! The matrix is not a second copy of the data: change a manifest and every
//! row changes with it.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::error::CoreError;

use super::capability::{self, CapabilityManifest};
use super::spec::{Platform, valid_version};

/// Persona platforms the matrix covers, in fixed order.
pub const PLATFORMS: [Platform; 3] = [Platform::Windows, Platform::Macos, Platform::Linux];

/// One row: what the kernel admits for one persona platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrandSupport {
    /// Persona platform this row applies to.
    pub platform: Platform,
    /// Brands the manifest declares for this platform.
    pub brands: Vec<String>,
    /// Exact brand versions the manifest declares for this platform; empty
    /// means any valid version at or below [`Self::max_major`].
    pub versions: Vec<String>,
    /// Highest brand major the kernel admits.
    pub max_major: u32,
}

/// Explicit brand/platform/version matrix derived from one capability manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrandMatrix {
    rows: BTreeMap<Platform, BrandSupport>,
}

impl BrandMatrix {
    /// Build every row from the manifest.
    ///
    /// # Errors
    /// The manifest is invalid, does not declare the brand flags, declares no
    /// brand for a platform, or has a kernel version without a numeric major.
    pub fn from_manifest(manifest: &CapabilityManifest) -> Result<Self, CoreError> {
        manifest.validate()?;
        let brands = manifest.flag("fingerprint-brand")?;
        let versions = manifest.flag("fingerprint-brand-version")?;
        let max_major = kernel_major(manifest)?;
        let mut rows = BTreeMap::new();
        for platform in PLATFORMS {
            let row = BrandSupport {
                platform,
                brands: strings(manifest.values_for(brands, platform)),
                versions: strings(manifest.values_for(versions, platform)),
                max_major,
            };
            if row.brands.is_empty() {
                return Err(capability::manifest_error(format!(
                    "fingerprint-brand must declare at least one brand for `{}`",
                    platform.as_str()
                )));
            }
            rows.insert(platform, row);
        }
        Ok(Self { rows })
    }

    /// Row for one persona platform.
    pub fn support(&self, platform: Platform) -> Option<&BrandSupport> {
        self.rows.get(&platform)
    }

    /// Every row, ordered `windows`, `macos`, `linux`.
    pub fn rows(&self) -> impl Iterator<Item = &BrandSupport> {
        PLATFORMS
            .iter()
            .filter_map(|platform| self.rows.get(platform))
    }

    /// Check one (platform, brand, brand version) combination.
    ///
    /// A brand the manifest does not declare for the platform is
    /// `KERNEL_UNSUPPORTED`; a brand version above the kernel major is a
    /// `FINGERPRINT_INVALID` spec, because the brand would claim a browser
    /// newer than the kernel it runs on.
    ///
    /// # Errors
    /// The combination is not in the matrix, or the version is malformed.
    pub fn supports(
        &self,
        platform: Platform,
        brand: &str,
        brand_version: &str,
    ) -> Result<(), CoreError> {
        let row = self.support(platform).ok_or_else(|| {
            capability::manifest_error(format!(
                "brand matrix has no row for `{}`",
                platform.as_str()
            ))
        })?;
        if !row.brands.iter().any(|candidate| candidate == brand) {
            return Err(capability::unsupported(format!(
                "flag `fingerprint-brand` does not allow `{brand}` on {}; allowed: {}",
                platform.as_str(),
                row.brands.join(", ")
            )));
        }
        if !valid_version(brand_version) {
            return Err(capability::invalid("brand_version has invalid format"));
        }
        let Some(major) = major_of(brand_version) else {
            return Err(capability::invalid("brand_version has invalid format"));
        };
        if major > row.max_major {
            return Err(capability::invalid(format!(
                "brand_version `{brand_version}` cannot exceed kernel major {} on {}",
                row.max_major,
                platform.as_str()
            )));
        }
        if !row.versions.is_empty()
            && !row
                .versions
                .iter()
                .any(|candidate| candidate == brand_version)
        {
            return Err(capability::unsupported(format!(
                "flag `fingerprint-brand-version` does not allow `{brand_version}` on {}; allowed: {}",
                platform.as_str(),
                row.versions.join(", ")
            )));
        }
        Ok(())
    }
}

/// Major of the manifest kernel version; the ceiling every row shares.
fn kernel_major(manifest: &CapabilityManifest) -> Result<u32, CoreError> {
    major_of(&manifest.kernel_version).ok_or_else(|| {
        capability::manifest_error(format!(
            "kernel_version `{}` has no numeric major",
            manifest.kernel_version
        ))
    })
}

fn major_of(version: &str) -> Option<u32> {
    version.split('.').next().and_then(|part| part.parse().ok())
}

fn strings(values: &[Value]) -> Vec<String> {
    values
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
