//! Locale set validation and canonicalization (REQ-FP-006).
//!
//! `languages` and `timezone` are validated as one set: a legal-but-non-canonical
//! spelling is rewritten (BCP-47 casing and separator, IANA zone name), an empty,
//! duplicate, malformed, unknown or unsupported value is rejected, and a known
//! proxy exit region that the locale set does not declare produces a warning.
//!
//! A warning never rewrites the user's values: the caller keeps the normalized
//! spec and decides how to surface the contradiction.

use std::collections::BTreeSet;
use std::fmt;

use crate::error::{CoreError, ErrorCode};

use super::iana_tz;

/// A validated locale set with canonical spellings and non-fatal warnings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedLocale {
    /// Canonical BCP-47 tags, in the user's order.
    pub languages: Vec<String>,
    /// Canonical IANA zone name.
    pub timezone: String,
    /// Contradictions the caller should surface; never applied to the values.
    pub warnings: Vec<LocaleWarning>,
}

/// A valid locale set that contradicts something the caller knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocaleWarning {
    /// The proxy exit region is not among the regions the locale declares
    /// (language region subtags plus the timezone's country).
    ProxyRegionMismatch {
        proxy_region: String,
        declared_regions: Vec<String>,
    },
}

impl fmt::Display for LocaleWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProxyRegionMismatch {
                proxy_region,
                declared_regions,
            } => write!(
                f,
                "proxy region {proxy_region} does not match the locale regions ({})",
                declared_regions.join(", ")
            ),
        }
    }
}

/// Validate and canonicalize `languages` and `timezone` as one locale set.
///
/// `proxy_region` is the optional ISO 3166-1 alpha-2 exit region of the profile's
/// proxy. When it is known and contradicts the declared regions, the returned
/// warning records it and every supplied value is left as normalized, not
/// rewritten to fit the proxy.
///
/// # Errors
/// Empty, duplicate, malformed or unknown values map to `FINGERPRINT_INVALID`
/// and the message names the offending field.
pub fn normalize_locale(
    languages: &[String],
    timezone: &str,
    proxy_region: Option<&str>,
) -> Result<NormalizedLocale, CoreError> {
    if languages.is_empty() {
        return Err(invalid("languages is required"));
    }
    let mut normalized = Vec::with_capacity(languages.len());
    let mut seen = BTreeSet::new();
    let mut regions = BTreeSet::new();
    for language in languages {
        let Some((tag, region)) = canonical_language(language) else {
            return Err(invalid(format!(
                "languages contains an invalid value: `{language}`"
            )));
        };
        if !seen.insert(tag.clone()) {
            return Err(invalid(format!(
                "languages must not contain duplicates: `{tag}`"
            )));
        }
        if let Some(region) = region {
            regions.insert(region);
        }
        normalized.push(tag);
    }
    let Some(zone) = canonical_zone(timezone) else {
        return Err(invalid(format!(
            "timezone is not a known IANA zone: `{timezone}`"
        )));
    };
    if let Some(country) = zone_country(zone) {
        regions.insert(country.to_owned());
    }
    let mut warnings = Vec::new();
    if let Some(proxy_region) = proxy_region {
        let Some(region) = canonical_region(proxy_region) else {
            return Err(invalid(format!(
                "proxy region must be an ISO 3166-1 alpha-2 code: `{proxy_region}`"
            )));
        };
        if !regions.is_empty() && !regions.contains(&region) {
            warnings.push(LocaleWarning::ProxyRegionMismatch {
                proxy_region: region,
                declared_regions: regions.into_iter().collect(),
            });
        }
    }
    Ok(NormalizedLocale {
        languages: normalized,
        timezone: zone.to_owned(),
        warnings,
    })
}

/// Canonical BCP-47 form of one tag, plus its region subtag when it declares one.
///
/// Accepts `-` and `_` as separators and rewrites to `-`; the language subtag is
/// lowercased, a script subtag is titlecased, an alpha region subtag is
/// uppercased, and variants are lowercased. Nothing is invented: a tag without a
/// region stays without one.
fn canonical_language(value: &str) -> Option<(String, Option<String>)> {
    let mut parts = value.split(['-', '_']);
    let language = parts.next()?;
    if !(2..=3).contains(&language.len())
        || !language.bytes().all(|byte| byte.is_ascii_alphabetic())
    {
        return None;
    }
    let mut tag = language.to_ascii_lowercase();
    let mut region: Option<String> = None;
    for part in parts {
        if !(2..=8).contains(&part.len()) || !part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return None;
        }
        let canonical = if part.len() == 4 && part.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            // 脚本子标签（`Latn`）：首字母大写、其余小写。
            let lower = part.to_ascii_lowercase();
            lower[..1].to_ascii_uppercase() + &lower[1..]
        } else if part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            // 区域子标签（`US`）：大写；重复出现时只认第一个。
            let upper = part.to_ascii_uppercase();
            region.get_or_insert_with(|| upper.clone());
            upper
        } else {
            // 变体（`1996`、`polyton`）小写。
            part.to_ascii_lowercase()
        };
        tag.push('-');
        tag.push_str(&canonical);
    }
    Some((tag, region))
}

/// Canonical IANA name for a zone or one of its accepted legacy aliases.
fn canonical_zone(name: &str) -> Option<&'static str> {
    if let Ok(index) = iana_tz::ZONES.binary_search_by(|entry| entry.0.cmp(name)) {
        return Some(iana_tz::ZONES[index].0);
    }
    iana_tz::LINKS
        .binary_search_by(|entry| entry.0.cmp(name))
        .ok()
        .map(|index| iana_tz::LINKS[index].1)
}

/// Primary ISO 3166-1 country of a canonical zone, when it has one.
fn zone_country(zone: &str) -> Option<&'static str> {
    let index = iana_tz::ZONES
        .binary_search_by(|entry| entry.0.cmp(zone))
        .ok()?;
    let country = iana_tz::ZONES[index].1;
    (!country.is_empty()).then_some(country)
}

/// `US`/`us` are the same region; anything else is not a region code.
fn canonical_region(value: &str) -> Option<String> {
    if value.len() == 2 && value.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        Some(value.to_ascii_uppercase())
    } else {
        None
    }
}

fn invalid(detail: impl Into<String>) -> CoreError {
    CoreError::validation(ErrorCode::FingerprintInvalid, detail)
}
