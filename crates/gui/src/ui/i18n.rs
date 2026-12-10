//! UI translations.
//!
//! Strings live in `translation/<code>.json` as a flat `{ "key": "text" }`
//! object. The files are embedded into the executable at compile time; a
//! `translation` folder placed next to the executable overrides them at run
//! time, so translators can iterate without rebuilding.
//!
//! Lookup order: selected language, then English, then the key itself.
//! Placeholders are written as `{name}` and filled by [`I18n::tf`].

use audio_turbo_core::Language;
use std::collections::HashMap;

const EMBEDDED_EN: &str = include_str!("../../translation/en.json");
const EMBEDDED_JA: &str = include_str!("../../translation/ja.json");

/// Loaded translation tables.
pub struct I18n {
    lang: Language,
    current: HashMap<String, String>,
    fallback: HashMap<String, String>,
}

impl I18n {
    /// Loads the tables for `lang`.
    pub fn new(lang: Language) -> Self {
        Self {
            lang,
            current: load(lang),
            fallback: load(Language::English),
        }
    }

    /// Switches language (no-op when unchanged).
    pub fn set_language(&mut self, lang: Language) {
        if lang != self.lang {
            *self = Self::new(lang);
        }
    }

    /// Translates `key`.
    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.current
            .get(key)
            .or_else(|| self.fallback.get(key))
            .map_or(key, String::as_str)
    }

    /// Translates `key` and replaces `{name}` placeholders.
    pub fn tf(&self, key: &str, args: &[(&str, &str)]) -> String {
        let mut s = self.t(key).to_owned();
        for (name, value) in args {
            s = s.replace(&format!("{{{name}}}"), value);
        }
        s
    }
}

fn embedded(lang: Language) -> &'static str {
    match lang {
        Language::English => EMBEDDED_EN,
        Language::Japanese => EMBEDDED_JA,
    }
}

/// Parses the override file next to the executable, or the embedded table.
fn load(lang: Language) -> HashMap<String, String> {
    let file = format!("{}.json", lang.code());
    let external = std::env::current_exe()
        .ok()
        .and_then(|exe| std::fs::read_to_string(exe.parent()?.join("translation").join(file)).ok())
        .and_then(|s| serde_json::from_str(&s).ok());
    // The embedded tables are checked by the tests below; an empty table
    // would make `t` show the raw keys instead of crashing.
    external.unwrap_or_else(|| serde_json::from_str(embedded(lang)).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn keys(lang: Language) -> BTreeSet<String> {
        serde_json::from_str::<HashMap<String, String>>(embedded(lang))
            .unwrap()
            .into_keys()
            .collect()
    }

    #[test]
    fn all_languages_have_the_same_keys() {
        let en = keys(Language::English);
        for lang in Language::ALL {
            let other = keys(lang);
            let missing: Vec<_> = en.difference(&other).collect();
            let extra: Vec<_> = other.difference(&en).collect();
            assert!(
                missing.is_empty() && extra.is_empty(),
                "{lang:?}: missing {missing:?}, extra {extra:?}"
            );
        }
    }

    /// Every literal passed to `.t("...")` / `.tf("...")` in the UI sources must
    /// exist in `en.json`.
    #[test]
    fn every_used_key_exists() {
        let en = keys(Language::English);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("ui");
        let mut missing = Vec::new();
        for path in rust_files(&dir) {
            // This file's own tests use made-up keys on purpose.
            if path.file_name().is_some_and(|n| n == "i18n.rs") {
                continue;
            }
            let src = std::fs::read_to_string(path).unwrap();
            for pat in [".t(\"", ".tf(\""] {
                for (i, _) in src.match_indices(pat) {
                    let rest = &src[i + pat.len()..];
                    let key = &rest[..rest.find('"').unwrap()];
                    if !en.contains(key) {
                        missing.push(key.to_owned());
                    }
                }
            }
        }
        assert!(missing.is_empty(), "keys missing from en.json: {missing:?}");
    }

    /// All `.rs` files below `dir`, recursively.
    fn rust_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(rust_files(&path));
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
        out
    }

    /// Keys built at run time from library enums.
    #[test]
    fn dynamic_keys_exist() {
        use audio_turbo_core::{DeviceKind, EndReason};
        let en = keys(Language::English);
        let kinds = [
            DeviceKind::Speaker,
            DeviceKind::Headphones,
            DeviceKind::Headset,
            DeviceKind::Microphone,
            DeviceKind::Other,
        ]
        .map(|k| format!("device.kind.{}", k.key()));
        let reasons = [
            EndReason::LocalHangup,
            EndReason::RemoteHangup,
            EndReason::Declined,
            EndReason::NoAnswer,
            EndReason::Missed,
            EndReason::TimedOut,
        ]
        .map(|r| format!("call.end.{}", r.key()));
        for k in kinds.iter().chain(&reasons) {
            assert!(en.contains(k), "missing {k}");
        }
    }

    #[test]
    fn placeholders_and_fallback() {
        let i = I18n::new(Language::Japanese);
        assert_eq!(i.t("no.such.key"), "no.such.key");
        assert!(i.tf("call.incoming", &[("name", "Bob")]).contains("Bob"));
    }
}
