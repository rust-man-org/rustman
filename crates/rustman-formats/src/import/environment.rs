//! Standalone environment files: Postman environment/globals exports and
//! Bruno `vars { }` `.bru` files.

use std::path::Path;

use rustman_core::text::head_capped;

use super::{ImportOutcome, bruno, postman};

const SNIFF_BYTES: usize = 4096;

fn default_name_from_file(file_name: &str) -> String {
    let mut stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Imported");
    if let Some(short) = stem.strip_suffix(".postman_environment") {
        stem = short;
    } else if let Some(short) = stem.strip_suffix(".postman_globals") {
        stem = short;
    }
    stem.to_owned()
}

/// A Postman environment/globals JSON file or a Bruno environment `.bru`.
pub(super) fn import_environment(text: &str, file_name: Option<&str>) -> Result<ImportOutcome, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let head = head_capped(text, SNIFF_BYTES);
    let default_name = file_name.map(default_name_from_file).unwrap_or_else(|| "Imported".to_owned());

    if head.trim_start().starts_with('{') {
        if postman::sniff_environment(head) {
            return postman::import_environment_named(text, &default_name);
        }
        return Err(
            "Not a Postman environment file (expected \"values\" and a name, not a collection)"
                .to_owned(),
        );
    }
    bruno::import_standalone_env_bru(text, &default_name)
}

#[cfg(test)]
mod tests {
    use super::{default_name_from_file, import_environment};

    #[test]
    fn postman_export_file_names_drop_the_double_extension() {
        assert_eq!(default_name_from_file("QA.postman_environment.json"), "QA");
        assert_eq!(default_name_from_file("Globals.postman_globals.json"), "Globals");
        assert_eq!(default_name_from_file("Local.bru"), "Local");
    }
    use super::*;

    const POSTMAN_ENV: &str = r#"{
        "id": "e1",
        "name": "Development",
        "values": [
            {"key": "base_url", "value": "http://localhost:3000", "enabled": true},
            {"key": "off", "value": "skip", "enabled": false}
        ],
        "_postman_variable_scope": "environment"
    }"#;

    #[test]
    fn postman_environment_variables_import() {
        let outcome = import_environment(POSTMAN_ENV, Some("dev.postman_environment.json")).unwrap();
        let [env] = outcome.environments.as_slice() else {
            panic!("{:?}", outcome.environments);
        };
        assert_eq!(env.name, "Development");
        assert!(!env.is_active);
        assert_eq!(
            env.variables.get("base_url").map(String::as_str),
            Some("http://localhost:3000")
        );
        assert!(!env.variables.contains_key("off"));
        assert!(outcome.collections.is_empty());
    }

    #[test]
    fn bruno_environment_bru_imports() {
        let bru = "vars {\n  api: https://api.example.com\n}\n";
        let outcome = import_environment(bru, Some("Production.bru")).unwrap();
        let [env] = outcome.environments.as_slice() else {
            panic!("{:?}", outcome.environments);
        };
        assert_eq!(env.name, "Production");
        assert_eq!(
            env.variables.get("api").map(String::as_str),
            Some("https://api.example.com")
        );
    }

    #[test]
    fn a_collection_json_is_not_an_environment() {
        let collection = r#"{"info":{"name":"C","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},"item":[]}"#;
        assert!(import_environment(collection, None).is_err());
    }

    #[test]
    fn postman_globals_import_like_an_environment() {
        let globals = r#"{
            "name": "Globals",
            "values": [{"key": "token", "value": "abc"}],
            "_postman_variable_scope": "globals"
        }"#;
        let outcome = import_environment(globals, None).unwrap();
        assert_eq!(outcome.environments[0].name, "Globals");
        assert_eq!(outcome.environments[0].variables["token"], "abc");
    }

    #[test]
    fn a_byte_order_mark_before_postman_json_still_imports() {
        let with_bom = format!("\u{feff}{POSTMAN_ENV}");
        assert_eq!(
            import_environment(&with_bom, None).unwrap().environments[0].name,
            "Development"
        );
    }

    #[test]
    fn the_file_name_is_used_when_postman_json_has_no_name() {
        let unnamed = r#"{"values":[{"key":"x","value":"1"}]}"#;
        let outcome = import_environment(unnamed, Some("QA.postman_environment.json")).unwrap();
        assert_eq!(outcome.environments[0].name, "QA");
    }

    #[test]
    fn a_bruno_request_bru_is_not_an_environment() {
        let request_bru = "meta {\n  name: Ping\n  type: http\n}\n\nget {\n  url: https://x.io\n}\n";
        assert!(import_environment(request_bru, Some("ping.bru")).is_err());
    }
}