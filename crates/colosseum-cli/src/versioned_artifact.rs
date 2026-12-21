//! Checks a stored artifact's schema version before its fields are parsed.
//! Unknown fields are denied, so a full parse alone would name a field of
//! another version instead of the version.

use serde_json::Value;

/// The schema version a document declares. `None` when it declares none, which
/// the full parse reports as a missing field.
#[must_use]
pub fn declared_schema_version(document: &Value) -> Option<u32> {
    document
        .get("schema_version")
        .and_then(Value::as_u64)
        .and_then(|version| u32::try_from(version).ok())
}

/// Refuse a document that declares an unsupported schema version, returning
/// that version.
pub fn require_schema_version(document: &Value, supported: u32) -> Result<(), u32> {
    match declared_schema_version(document) {
        Some(version) if version != supported => Err(version),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declared_version_is_read_without_any_other_field() {
        // The version is read although the other fields are unknown.
        let document: Value =
            serde_json::from_str(r#"{"schema_version":1,"stats_version":1,"nonsense":[1,2,3]}"#)
                .unwrap();
        assert_eq!(declared_schema_version(&document), Some(1));
        assert_eq!(require_schema_version(&document, 2), Err(1));
        assert_eq!(require_schema_version(&document, 1), Ok(()));
    }

    #[test]
    fn a_document_without_a_declared_version_is_left_to_the_full_parse() {
        let document: Value = serde_json::from_str(r#"{"schedule":{}}"#).unwrap();
        assert_eq!(declared_schema_version(&document), None);
        assert_eq!(require_schema_version(&document, 2), Ok(()));
    }
}
