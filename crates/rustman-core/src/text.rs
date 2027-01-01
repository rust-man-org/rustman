//! Small text helpers shared by the app, the CLI and the formats.

/// The longest prefix of `text` that fits in `max_bytes` and ends on a char
/// boundary. Slicing a `str` mid-character panics, and release builds abort
/// on panic, so every byte-budget cut goes through this.
pub fn head_capped(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Whether `text` parses as a JSON object or array: the shape of a JSON body.
pub fn is_json_document(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with(['{', '['])
        && serde_json::from_str::<serde::de::IgnoredAny>(trimmed).is_ok()
}

/// `text` re-indented as JSON, or `None` when it isn't JSON.
pub fn pretty_json(text: &str, use_tabs: bool) -> Option<String> {
    if text.trim_start().starts_with('[') {
        // Large API results commonly contain thousands of independent rows.
        // Keep one row alive at a time, including its nested objects.
        let mut input = serde_json::Deserializer::from_str(text);
        let mut output = Vec::with_capacity(text.len());
        let indent: &[u8] = if use_tabs { b"\t" } else { b"  " };
        let formatter = serde_json::ser::PrettyFormatter::with_indent(indent);
        let mut writer = serde_json::Serializer::with_formatter(&mut output, formatter);
        serde::Deserializer::deserialize_seq(&mut input, ArrayWriter(&mut writer)).ok()?;
        input.end().ok()?;
        return String::from_utf8(output).ok();
    }
    let value = serde_json::from_str::<serde_json::Value>(text).ok()?;
    Some(pretty_value(&value, use_tabs))
}

struct ArrayWriter<S>(S);

impl<'de, S: serde::Serializer> serde::de::Visitor<'de> for ArrayWriter<S> {
    type Value = S::Ok;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON array")
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut input: A,
    ) -> Result<Self::Value, A::Error> {
        use serde::de::Error as _;
        use serde::ser::SerializeSeq as _;

        let mut out = self.0.serialize_seq(None).map_err(A::Error::custom)?;
        while let Some(item) = input.next_element::<serde_json::Value>()? {
            out.serialize_element(&item).map_err(A::Error::custom)?;
        }
        out.end().map_err(A::Error::custom)
    }
}

/// `value` printed one member per line, indented by two spaces or a tab.
pub fn pretty_value(value: &serde_json::Value, use_tabs: bool) -> String {
    if !use_tabs {
        return serde_json::to_string_pretty(value).expect("a JSON value always serializes");
    }
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    serde::Serialize::serialize(
        value,
        &mut serde_json::Serializer::with_formatter(&mut buf, formatter),
    )
    .expect("a JSON value always serializes");
    String::from_utf8(buf).expect("serde_json writes UTF-8")
}

/// A byte count for display: `512 B`, `1.5 KB`, `5.0 MB`.
pub fn human_size(bytes: usize) -> String {
    const KB: usize = 1024;
    const MB: usize = 1024 * KB;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    }
}

/// The first `shown` of `items` joined with `; `, then how many are left
/// out: `a; b; c; and 2 more`.
pub fn listed(items: &[String], shown: usize) -> String {
    let mut out = items
        .iter()
        .take(shown)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("; ");
    if items.len() > shown {
        out.push_str(&format!("; and {} more", items.len() - shown));
    }
    out
}

/// Whether Windows reserves `stem` for a device (`con`, `nul`, `com1`, …), in
/// which case no file can be named `stem` or `stem.<anything>`.
pub fn is_windows_device_name(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || matches!(
            lower.as_bytes(),
            [b'c', b'o', b'm', d] | [b'l', b'p', b't', d] if d.is_ascii_digit()
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_documents_are_objects_or_arrays_that_parse() {
        assert!(is_json_document(" {\"a\": [1, 2]}"));
        assert!(is_json_document("[]"));
        assert!(!is_json_document("{oops"));
        assert!(!is_json_document("\"just a string\""));
        assert!(!is_json_document("42"));
    }

    #[test]
    fn json_is_re_indented_with_spaces_or_tabs() {
        assert_eq!(
            pretty_json("{\"a\":[1]}", false).unwrap(),
            "{\n  \"a\": [\n    1\n  ]\n}"
        );
        assert_eq!(pretty_json("{\"a\":1}", true).unwrap(), "{\n\t\"a\": 1\n}");
        assert_eq!(pretty_json("not json", false), None);
    }

    #[test]
    fn streaming_arrays_match_whole_document_formatting() {
        for raw in [
            " [] ",
            "[null, true, 1e4, [], {}]",
            r#"[{"z":"あ","x":[1,2],"z":"a\nb"}]"#,
        ] {
            let expected = serde_json::from_str(raw).unwrap();
            for tabs in [true, false] {
                assert_eq!(
                    pretty_json(raw, tabs).unwrap(),
                    pretty_value(&expected, tabs)
                );
            }
        }
        for bad in ["[", "[1,", "[1,]", "[1] false", "[{}] []"] {
            assert_eq!(pretty_json(bad, false), None);
        }
    }

    #[test]
    fn human_size_picks_the_unit() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(5_242_880), "5.0 MB");
    }

    #[test]
    fn a_list_names_the_first_few_and_counts_the_rest() {
        let items: Vec<String> = (1..=5).map(|i| format!("w{i}")).collect();
        assert_eq!(listed(&items[..1], 3), "w1");
        assert_eq!(listed(&items[..3], 3), "w1; w2; w3");
        assert_eq!(listed(&items, 3), "w1; w2; w3; and 2 more");
    }

    #[test]
    fn windows_device_names_are_recognised_in_any_case() {
        for name in ["con", "CON", "Nul", "aux", "prn", "com1", "LPT9"] {
            assert!(is_windows_device_name(name), "{name}");
        }
        for name in ["console", "com", "com10", "lpt", "nul1", "api"] {
            assert!(!is_windows_device_name(name), "{name}");
        }
    }
}
