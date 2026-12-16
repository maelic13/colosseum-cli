//! Where two resolved configurations differ, each field named by its JSON
//! Pointer, so a refused resume can say what changed rather than only that
//! two hashes disagree.

use serde::Serialize;
use serde_json::Value;

/// How many differences a refusal or a dry run lists; the rest are counted.
pub const LISTED_DIFFERENCES: usize = 20;

/// A value longer than this, written as JSON, is summarised instead of shown.
const SHOWN_VALUE_CHARS: usize = 120;

/// One field whose stored and requested values differ.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConfigDifference {
    /// The field's RFC 6901 JSON Pointer in the resolved configuration.
    pub pointer: String,
    /// The stored run's value; absent when the stored run has no such field.
    /// A long value is replaced by a summary such as `<array of 200 items>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stored: Option<Value>,
    /// This invocation's value; absent when it has no such field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested: Option<Value>,
}

/// The differing fields, in pointer order. Objects are compared field by
/// field and arrays of equal length item by item; an array whose length
/// changed is one difference.
#[must_use]
pub fn differences(stored: &Value, requested: &Value) -> Vec<ConfigDifference> {
    let mut found = Vec::new();
    compare("", Some(stored), Some(requested), &mut found);
    found
}

fn compare(
    pointer: &str,
    stored: Option<&Value>,
    requested: Option<&Value>,
    found: &mut Vec<ConfigDifference>,
) {
    match (stored, requested) {
        (Some(Value::Object(stored)), Some(Value::Object(requested))) => {
            let mut keys = stored.keys().chain(requested.keys()).collect::<Vec<_>>();
            keys.sort();
            keys.dedup();
            for key in keys {
                compare(
                    &format!("{pointer}/{}", escape(key)),
                    stored.get(key),
                    requested.get(key),
                    found,
                );
            }
        }
        (Some(Value::Array(stored)), Some(Value::Array(requested)))
            if stored.len() == requested.len() =>
        {
            for (index, (stored, requested)) in stored.iter().zip(requested).enumerate() {
                compare(
                    &format!("{pointer}/{index}"),
                    Some(stored),
                    Some(requested),
                    found,
                );
            }
        }
        (stored, requested) if stored != requested => found.push(ConfigDifference {
            pointer: if pointer.is_empty() {
                "/".to_owned()
            } else {
                pointer.to_owned()
            },
            stored: stored.map(shown),
            requested: requested.map(shown),
        }),
        _ => {}
    }
}

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// A value as a refusal shows it: itself when short, otherwise a summary.
fn shown(value: &Value) -> Value {
    let text = serde_json::to_string(value).expect("a JSON value serializes");
    if text.chars().count() <= SHOWN_VALUE_CHARS {
        return value.clone();
    }
    Value::String(match value {
        Value::Array(items) => format!("<array of {} items>", items.len()),
        Value::Object(fields) => format!("<object of {} fields>", fields.len()),
        Value::String(text) => {
            let start = text
                .chars()
                .take(SHOWN_VALUE_CHARS - 20)
                .collect::<String>();
            format!("{start}<... {} characters>", text.chars().count())
        }
        other => other.to_string(),
    })
}

/// The differences as one clause of a sentence: the first
/// [`LISTED_DIFFERENCES`], each with its stored and requested value, and how
/// many more there are.
#[must_use]
pub fn describe(differences: &[ConfigDifference]) -> String {
    let value = |value: &Option<Value>| {
        value.as_ref().map_or_else(
            || "absent".to_owned(),
            |value| serde_json::to_string(value).expect("a JSON value serializes"),
        )
    };
    let mut listed = differences
        .iter()
        .take(LISTED_DIFFERENCES)
        .map(|difference| {
            format!(
                "{} (stored {}, requested {})",
                difference.pointer,
                value(&difference.stored),
                value(&difference.requested)
            )
        })
        .collect::<Vec<_>>();
    if differences.len() > LISTED_DIFFERENCES {
        listed.push(format!(
            "and {} more",
            differences.len() - LISTED_DIFFERENCES
        ));
    }
    let count = differences.len();
    format!(
        "{count} field{} differ{}: {}",
        if count == 1 { "" } else { "s" },
        if count == 1 { "s" } else { "" },
        listed.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nested_fields_are_named_by_pointer_and_absence_is_explicit() {
        let stored = json!({
            "engines": [{"options": {"Hash": 64}}, {"options": {"Hash": 64}}],
            "openings": {"path": "book.epd"},
            "seed": 7,
        });
        let requested = json!({
            "engines": [{"options": {"Hash": 64}}, {"options": {"Hash": 128}}],
            "openings": {"path": "book.epd", "move_counters": {"default": "keep"}},
            "seed": 7,
        });
        assert_eq!(
            differences(&stored, &requested),
            vec![
                ConfigDifference {
                    pointer: "/engines/1/options/Hash".into(),
                    stored: Some(json!(64)),
                    requested: Some(json!(128)),
                },
                ConfigDifference {
                    pointer: "/openings/move_counters".into(),
                    stored: None,
                    requested: Some(json!({"default": "keep"})),
                },
            ]
        );
        assert!(differences(&stored, &stored).is_empty());
    }

    #[test]
    fn an_array_that_changed_length_is_one_difference_and_long_values_are_summarised() {
        let stored = json!({"positions": (0..200).map(|i| format!("fen {i}")).collect::<Vec<_>>()});
        let requested = json!({"positions": ["startpos"], "a/b~c": true});
        let found = differences(&stored, &requested);
        assert_eq!(
            found,
            vec![
                ConfigDifference {
                    pointer: "/a~1b~0c".into(),
                    stored: None,
                    requested: Some(json!(true)),
                },
                ConfigDifference {
                    pointer: "/positions".into(),
                    stored: Some(json!("<array of 200 items>")),
                    requested: Some(json!(["startpos"])),
                },
            ]
        );
        assert_eq!(
            describe(&found),
            "2 fields differ: /a~1b~0c (stored absent, requested true), /positions (stored \"<array of 200 items>\", requested [\"startpos\"])"
        );
    }

    #[test]
    fn the_listing_stops_after_its_limit_and_counts_the_rest() {
        let stored = json!((0..25).collect::<Vec<_>>());
        let requested = json!((100..125).collect::<Vec<_>>());
        let found = differences(&stored, &requested);
        assert_eq!(found.len(), 25);
        let text = describe(&found);
        assert!(text.starts_with("25 fields differ: /0 (stored 0, requested 100)"));
        assert!(text.ends_with("/19 (stored 19, requested 119), and 5 more"));
        assert_eq!(
            describe(&found[..1]),
            "1 field differs: /0 (stored 0, requested 100)"
        );
    }
}
