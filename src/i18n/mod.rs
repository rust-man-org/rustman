//! The interface's languages. Only labels are translated: request data,
//! stored names and protocol terms stay as they are.
//!
//! Each language is a table of English labels and their translations, sorted
//! by label, in static memory. The tests hold every table to the labels the
//! source uses.

mod de;
mod es;
mod fr;
mod ja;
mod pt_br;
mod zh_cn;

use serde::{Deserialize, Serialize};
use std::{cell::Cell, fmt, fmt::Write as _, sync::OnceLock};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    English,
    Spanish,
    French,
    German,
    BrazilianPortuguese,
    Japanese,
    SimplifiedChinese,
    /// The device's language. Also what a name from a newer version reads as.
    #[default]
    #[serde(other)]
    System,
}

type Labels = &'static [(&'static str, &'static str)];

impl Language {
    pub const ALL: [Self; 8] = [
        Self::System,
        Self::English,
        Self::German,
        Self::Spanish,
        Self::French,
        Self::BrazilianPortuguese,
        Self::Japanese,
        Self::SimplifiedChinese,
    ];

    pub fn is_system(&self) -> bool {
        *self == Self::System
    }

    /// The language for a locale such as `pt_PT.UTF-8`; English when there is
    /// no translation for it.
    fn detect(locale: &str) -> Self {
        let tag = locale.split(['.', '@']).next().unwrap_or_default().to_ascii_lowercase();
        let mut parts = tag.split(['-', '_']);
        match parts.next().unwrap_or_default() {
            "de" => Self::German,
            "es" => Self::Spanish,
            "fr" => Self::French,
            "ja" => Self::Japanese,
            "pt" => Self::BrazilianPortuguese,
            // Traditional Chinese has no translation.
            "zh" if matches!(parts.next(), None | Some("cn" | "sg" | "hans")) => Self::SimplifiedChinese,
            _ => Self::English,
        }
    }

    /// The translations; English and the unresolved `System` have none.
    fn labels(self) -> Labels {
        match self {
            Self::English | Self::System => &[],
            Self::German => de::LABELS,
            Self::Spanish => es::LABELS,
            Self::French => fr::LABELS,
            Self::BrazilianPortuguese => pt_br::LABELS,
            Self::Japanese => ja::LABELS,
            Self::SimplifiedChinese => zh_cn::LABELS,
        }
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::System => tr("System"),
            Self::English => "English",
            Self::German => "Deutsch",
            Self::Spanish => "Español",
            Self::French => "Français",
            Self::BrazilianPortuguese => "Português (Brasil)",
            Self::Japanese => "日本語",
            Self::SimplifiedChinese => "简体中文",
        })
    }
}

thread_local! {
    static ACTIVE: Cell<Language> = const { Cell::new(Language::English) };
}

/// Sets the language of the labels that follow. Each view starts with this;
/// the device's language is read once.
pub fn select(language: Language) {
    static DEVICE: OnceLock<Language> = OnceLock::new();
    let language = match language {
        Language::System => *DEVICE.get_or_init(|| Language::detect(&sys_locale::get_locale().unwrap_or_default())),
        chosen => chosen,
    };
    ACTIVE.set(language);
}

/// The selected language for a code editor's own menu, which has no
/// Japanese.
pub fn for_editor() -> iced_code_editor::Language {
    use iced_code_editor::Language as Editor;
    match ACTIVE.get() {
        Language::English | Language::Japanese | Language::System => Editor::English,
        Language::German => Editor::German,
        Language::Spanish => Editor::Spanish,
        Language::French => Editor::French,
        Language::BrazilianPortuguese => Editor::PortugueseBR,
        Language::SimplifiedChinese => Editor::ChineseSimplified,
    }
}

/// The label in the selected language.
pub fn tr(label: &'static str) -> &'static str {
    let labels = ACTIVE.get().labels();
    labels.binary_search_by_key(&label, |(english, _)| english).map_or(label, |i| labels[i].1)
}

/// `tr(label)` with each `{name}` replaced by its argument. Anything else in
/// braces stays, `{{variables}}` included, and arguments aren't rescanned.
pub fn fill(label: &'static str, args: &[(&str, &dyn fmt::Display)]) -> String {
    let mut rest = tr(label);
    let mut out = String::with_capacity(rest.len() + 16);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open + 1..];
        let arg = rest
            .split_once('}')
            .and_then(|(name, after)| Some((args.iter().find(|(arg, _)| *arg == name)?.1, after)));
        if let Some((value, after)) = arg {
            let _ = write!(out, "{value}");
            rest = after;
        } else {
            out.push('{');
        }
    }
    out.push_str(rest);
    out
}

/// Marks a label kept in a constant and translated where it is shown, so the
/// tests find it.
pub const fn key(label: &'static str) -> &'static str {
    label
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    /// Calls whose first argument is a label.
    const MARKERS: [&str; 4] = ["tr(", "fill(", "key(", "command("];

    fn translations() -> impl Iterator<Item = (Language, Labels)> {
        Language::ALL.into_iter().map(|l| (l, l.labels())).filter(|(_, labels)| !labels.is_empty())
    }

    /// The string literal `source` starts with, unescaped.
    fn literal(source: &str) -> Option<String> {
        let mut chars = source.trim_start().strip_prefix('"')?.chars();
        let mut out = String::new();
        loop {
            match chars.next()? {
                '"' => return Some(out),
                '\\' => match chars.next()? {
                    'n' => out.push('\n'),
                    '\n' => chars = chars.as_str().trim_start().chars(),
                    other => out.push(other),
                },
                c => out.push(c),
            }
        }
    }

    fn labels_in(dir: &Path, found: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !path.ends_with("i18n") {
                    labels_in(&path, found);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                for marker in MARKERS {
                    found.extend(source.match_indices(marker).filter_map(|(at, _)| {
                        let whole_word = !source[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
                        whole_word.then(|| literal(&source[at + marker.len()..])).flatten()
                    }));
                }
            }
        }
    }

    fn placeholders(label: &str) -> Vec<&str> {
        let mut names: Vec<&str> =
            label.split('{').skip(1).filter_map(|rest| rest.split_once('}')).map(|(name, _)| name).collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn every_language_translates_exactly_the_labels_in_use() {
        let mut used = BTreeSet::from(["System".to_owned()]);
        labels_in(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut used);
        assert!(used.len() > 400, "the scan finds the labels");
        for (language, labels) in translations() {
            let have: BTreeSet<String> = labels.iter().map(|(english, _)| (*english).to_owned()).collect();
            let missing: Vec<_> = used.difference(&have).collect();
            let unused: Vec<_> = have.difference(&used).collect();
            assert!(missing.is_empty() && unused.is_empty(), "{language:?}: missing {missing:?}, unused {unused:?}");
        }
    }

    #[test]
    fn tables_are_sorted_and_keep_placeholders() {
        for (language, labels) in translations() {
            assert!(labels.is_sorted_by(|a, b| a.0 < b.0), "{language:?} is looked up by binary search");
            for (english, translated) in labels {
                assert!(!translated.trim().is_empty(), "{language:?}: {english}");
                assert_eq!(placeholders(english), placeholders(translated), "{language:?}: {english}");
            }
        }
    }

    #[test]
    fn locales_pick_their_language() {
        for (locale, language) in [
            ("zh-CN", Language::SimplifiedChinese),
            ("zh_SG.UTF-8", Language::SimplifiedChinese),
            ("zh-Hans-CN", Language::SimplifiedChinese),
            ("zh", Language::SimplifiedChinese),
            ("zh-Hant-TW", Language::English),
            ("zh-TW", Language::English),
            ("de_AT.UTF-8", Language::German),
            ("es-419", Language::Spanish),
            ("fr_CA@euro", Language::French),
            ("pt_PT", Language::BrazilianPortuguese),
            ("ja-JP", Language::Japanese),
            ("den", Language::English),
            ("C", Language::English),
            ("", Language::English),
        ] {
            assert_eq!(Language::detect(locale), language, "{locale}");
        }
    }

    #[test]
    fn labels_follow_the_selected_language() {
        select(Language::German);
        assert_eq!(tr("Send"), "Senden");
        assert_eq!(tr("Not a label"), "Not a label");
        assert_eq!(fill("Delete '{name}'?", &[("name", &"{n}")]), "„{n}“ löschen?");
        select(Language::English);
        assert_eq!(tr("Send"), "Send");
        assert_eq!(fill("{{base}} {n} {", &[("n", &3)]), "{{base}} 3 {");
    }

    #[test]
    fn a_language_from_a_newer_version_reads_as_the_system_s() {
        assert_eq!(serde_json::from_str::<Language>("\"Klingon\"").unwrap(), Language::System);
        for language in Language::ALL {
            let json = serde_json::to_string(&language).unwrap();
            assert_eq!(serde_json::from_str::<Language>(&json).unwrap(), language);
        }
    }
}
