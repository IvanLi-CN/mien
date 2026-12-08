//! Stable error mapping for stored fingerprint JSON loading, including forward
//! migration between spec schema versions (REQ-FP-013).

use serde_json::Value;

use crate::error::{CoreError, ErrorCode};

use super::locale::normalize_locale;
use super::spec::{FingerprintSpec, MIN_MIGRATABLE_SCHEMA_VERSION, SCHEMA_VERSION};

const REQUIRED_FIELDS: &[&str] = &[
    "schema_version",
    "seed",
    "platform",
    "platform_version",
    "brand",
    "brand_version",
    "hardware_concurrency",
    "languages",
    "timezone",
    "window",
    "webrtc",
    "network",
];
const ALLOWED_FIELDS: &[&str] = &[
    "schema_version",
    "seed",
    "platform",
    "platform_version",
    "brand",
    "brand_version",
    "hardware_concurrency",
    "languages",
    "timezone",
    "window",
    "spoof",
    "webrtc",
    "network",
];

/// A spec loaded from stored or exported JSON, already at the current schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedSpec {
    /// The migrated spec; `schema_version` is always the current version.
    pub spec: FingerprintSpec,
    /// The `schema_version` the document declared before migration.
    pub source_schema_version: u32,
}

impl LoadedSpec {
    /// Whether loading had to migrate the document.
    pub const fn migrated(&self) -> bool {
        self.source_schema_version != SCHEMA_VERSION
    }
}

/// Parse a stored/exported fingerprint JSON object without silently dropping fields.
///
/// Missing required properties, unknown fields and malformed values map to
/// `FINGERPRINT_INVALID`; the message names the offending field. A document at a
/// supported older schema version is migrated forward and the original version
/// is recorded in [`LoadedSpec::source_schema_version`]. Secret values are not
/// included in diagnostics.
///
/// # Errors
/// Invalid JSON or shape, an unknown field, an unsupported schema version, or a
/// document whose values cannot be carried into the current schema.
pub fn parse_spec_json(text: &str) -> Result<LoadedSpec, CoreError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|_| CoreError::validation(ErrorCode::FingerprintInvalid, "invalid JSON"))?;
    let object = value.as_object().ok_or_else(|| {
        CoreError::validation(ErrorCode::FingerprintInvalid, "spec must be a JSON object")
    })?;
    // 版本先于形状判定：不认识的版本必须是稳定的不兼容错误，而不是「缺字段」。
    let Some(version) = object.get("schema_version") else {
        return Err(CoreError::validation(
            ErrorCode::FingerprintInvalid,
            "required field is missing: schema_version",
        ));
    };
    let source_schema_version = version
        .as_u64()
        .and_then(|version| u32::try_from(version).ok())
        .ok_or_else(|| {
            CoreError::validation(
                ErrorCode::FingerprintInvalid,
                "schema_version must be an unsigned integer",
            )
        })?;
    if !(MIN_MIGRATABLE_SCHEMA_VERSION..=SCHEMA_VERSION).contains(&source_schema_version) {
        return Err(incompatible(source_schema_version));
    }
    for field in REQUIRED_FIELDS {
        if !object.contains_key(*field) {
            return Err(CoreError::validation(
                ErrorCode::FingerprintInvalid,
                format!("required field is missing: {field}"),
            ));
        }
    }
    for field in object.keys() {
        if !ALLOWED_FIELDS.contains(&field.as_str()) {
            return Err(CoreError::validation(
                ErrorCode::FingerprintInvalid,
                format!("unknown field `{field}`"),
            ));
        }
    }
    let mut spec: FingerprintSpec = serde_json::from_value(value).map_err(|_| {
        CoreError::validation(
            ErrorCode::FingerprintInvalid,
            "field type or nested value is invalid",
        )
    })?;
    if source_schema_version < SCHEMA_VERSION {
        spec = migrate(spec, source_schema_version)?;
    }
    Ok(LoadedSpec {
        spec,
        source_schema_version,
    })
}

/// Apply every migration step from `from` up to [`SCHEMA_VERSION`].
fn migrate(mut spec: FingerprintSpec, from: u32) -> Result<FingerprintSpec, CoreError> {
    let mut version = from;
    while version < SCHEMA_VERSION {
        spec = match version {
            1 => migrate_v1_to_v2(spec)?,
            other => return Err(incompatible(other)),
        };
        version += 1;
    }
    Ok(spec)
}

/// v2 requires canonical locale spellings; migration rewrites only those two
/// fields and leaves the seed and every other explicit field byte-identical.
fn migrate_v1_to_v2(mut spec: FingerprintSpec) -> Result<FingerprintSpec, CoreError> {
    let locale = normalize_locale(&spec.languages, &spec.timezone, None).map_err(|error| {
        CoreError::validation(
            ErrorCode::FingerprintInvalid,
            format!("schema_version 1 cannot be migrated: {error}"),
        )
    })?;
    spec.languages = locale.languages;
    spec.timezone = locale.timezone;
    spec.schema_version = 2;
    Ok(spec)
}

fn incompatible(version: u32) -> CoreError {
    CoreError::validation(
        ErrorCode::FingerprintInvalid,
        format!(
            "unsupported schema_version `{version}`: this build reads {MIN_MIGRATABLE_SCHEMA_VERSION}..={SCHEMA_VERSION}"
        ),
    )
}
