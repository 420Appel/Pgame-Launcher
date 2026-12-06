//! Multilingual support for backend messages (NL/EN). Dutch is the source.
//!
//! - Keys are dot-separated names (`tray.open`), placeholders are `{naam}`.
//! - Lookup order: chosen language, then English, then the key itself. Never a panic.
//! - Plurals: keys `<base>_one` and `<base>_other`; use `trn(base, n, args)` (`{n}` is filled in
//!   automatically). Dutch/English: `n == 1` is `one`, the rest `other`.
//! - Adding new text: add the same key to `NL` and `EN` (for a new language: a new `Lang` variant
//!   plus table); use the same placeholders everywhere. The parity test guards that.
//! - What is already on disk (journal, queue, game.json) is not translated; only new messages use
//!   the current language.

use crate::i18n_msgs::{EN, NL};
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Nl,
    En,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::Nl => "nl",
            Lang::En => "en",
        }
    }

    /// Unknown code gives English.
    pub fn from_code(code: &str) -> Lang {
        match code {
            "nl" => Lang::Nl,
            _ => Lang::En,
        }
    }

    /// Language of the Windows user interface; unknown or failed gives English.
    pub fn detect_windows() -> Lang {
        detect_windows()
    }
}

/// Primary language id of a Windows LANGID: 0x13 nl, everything else en.
pub fn lang_from_langid(langid: u16) -> Lang {
    match langid & 0x3ff {
        0x13 => Lang::Nl,
        _ => Lang::En,
    }
}

#[cfg(windows)]
pub fn detect_windows() -> Lang {
    // SAFETY: GetUserDefaultUILanguage has no arguments and no preconditions.
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    lang_from_langid(id)
}

#[cfg(not(windows))]
pub fn detect_windows() -> Lang {
    Lang::En
}

/// Convert a stored language (or `None` = not chosen yet) to a language; `None` uses `detect`.
pub fn resolve_with(stored: Option<&str>, detect: impl FnOnce() -> Lang) -> Lang {
    match stored {
        Some(c) => Lang::from_code(c),
        None => detect(),
    }
}

pub fn resolve_language(stored: Option<&str>) -> Lang {
    resolve_with(stored, detect_windows)
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        _ => Lang::Nl,
    }
}

pub fn set_current(lang: Lang) {
    let v = match lang {
        Lang::Nl => 0,
        Lang::En => 1,
    };
    CURRENT.store(v, Ordering::Relaxed);
}

type Table = &'static [(&'static str, &'static str)];

fn table(lang: Lang) -> Table {
    match lang {
        Lang::Nl => NL,
        Lang::En => EN,
    }
}

/// Looks up `key` in the table of `lang`, then in that of English; `table_of` supplies the tables.
fn lookup_in(table_of: impl Fn(Lang) -> Table, lang: Lang, key: &str) -> Option<&'static str> {
    let find = |l: Lang| table_of(l).iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
    find(lang).or_else(|| find(Lang::En))
}

/// Translates `key` in `lang` (fallback: English, then the key) and fills in `{naam}`.
pub fn tr_in(lang: Lang, key: &str, args: &[(&str, &str)]) -> String {
    let template = lookup_in(table, lang, key).unwrap_or(key);
    // Single pass: values are never rescanned for `{naam}`.
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let hit = tail.find('}').and_then(|j| {
            let name = &tail[1..j];
            args.iter().find(|(n, _)| *n == name).map(|(_, v)| (j, *v))
        });
        match hit {
            Some((j, value)) => {
                out.push_str(value);
                rest = &tail[j + 1..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Translates in the current language.
pub fn tr(key: &str, args: &[(&str, &str)]) -> String {
    tr_in(current(), key, args)
}

fn plural_suffix(lang: Lang, n: u64) -> &'static str {
    let _ = lang;
    let one = n == 1;
    if one { "one" } else { "other" }
}

/// Plural: picks `<base>_one` or `<base>_other` and fills in `{n}` plus `args`.
pub fn trn_in(lang: Lang, base: &str, n: u64, args: &[(&str, &str)]) -> String {
    let key = format!("{base}_{}", plural_suffix(lang, n));
    let count = n.to_string();
    let mut all: Vec<(&str, &str)> = vec![("n", count.as_str())];
    all.extend_from_slice(args);
    tr_in(lang, &key, &all)
}

pub fn trn(base: &str, n: u64, args: &[(&str, &str)]) -> String {
    trn_in(current(), base, n, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn from_code_mapping() {
        assert_eq!(Lang::from_code("nl"), Lang::Nl);
        assert_eq!(Lang::from_code("en"), Lang::En);
        assert_eq!(Lang::from_code("es"), Lang::En);
        assert_eq!(Lang::from_code("fr"), Lang::En);
        assert_eq!(Lang::from_code("xx"), Lang::En);
        assert_eq!(Lang::from_code(""), Lang::En);
        for l in [Lang::Nl, Lang::En] {
            assert_eq!(Lang::from_code(l.code()), l);
        }
    }

    #[test]
    fn langid_mapping() {
        assert_eq!(lang_from_langid(0x0413), Lang::Nl);
        assert_eq!(lang_from_langid(0x0813), Lang::Nl);
        assert_eq!(lang_from_langid(0x0409), Lang::En);
        assert_eq!(lang_from_langid(0x0C0A), Lang::En);
        assert_eq!(lang_from_langid(0x040C), Lang::En);
        assert_eq!(lang_from_langid(0x0407), Lang::En);
    }

    #[test]
    fn resolve_uses_detection_only_when_unset() {
        assert_eq!(resolve_with(None, || Lang::Nl), Lang::Nl);
        assert_eq!(resolve_with(Some("en"), || Lang::Nl), Lang::En);
        assert_eq!(resolve_with(Some("fr"), || Lang::Nl), Lang::En);
        assert_eq!(resolve_with(Some("kapot"), || Lang::Nl), Lang::En);
    }

    #[test]
    fn tr_in_known_and_fallbacks() {
        assert_eq!(tr_in(Lang::Nl, "tray.quit", &[]), "Afsluiten");
        assert_eq!(tr_in(Lang::En, "tray.quit", &[]), "Quit");
        // Unknown key: the key itself.
        assert_eq!(tr_in(Lang::Nl, "bestaat.niet", &[]), "bestaat.niet");
    }

    #[test]
    fn missing_in_nl_falls_back_to_en() {
        const TEST_NL: Table = &[("a", "alleen nl")];
        const TEST_EN: Table = &[("a", "only nl-en"), ("b", "only en")];
        let tables = |l: Lang| if l == Lang::Nl { TEST_NL } else { TEST_EN };
        assert_eq!(lookup_in(tables, Lang::Nl, "a"), Some("alleen nl"));
        assert_eq!(lookup_in(tables, Lang::Nl, "b"), Some("only en"));
        assert_eq!(lookup_in(tables, Lang::Nl, "c"), None);
        assert_eq!(tr_in(Lang::Nl, "tray.zzz", &[]), "tray.zzz");
    }

    #[test]
    fn placeholders_are_substituted() {
        assert_eq!(
            tr_in(Lang::En, "x {a}-{b}-{a}", &[("a", "1"), ("b", "2")]),
            "x 1-2-1"
        );
        assert_eq!(tr_in(Lang::En, "x {a}", &[]), "x {a}");
        // Values are not rescanned, even if they contain a placeholder.
        assert_eq!(
            tr_in(Lang::En, "{a} en {b}", &[("a", "{b}"), ("b", "2")]),
            "{b} en 2"
        );
        assert_eq!(tr_in(Lang::En, "{ {a} {", &[("a", "1")]), "{ 1 {");
    }

    #[test]
    fn plural_rules() {
        assert_eq!(plural_suffix(Lang::Nl, 1), "one");
        assert_eq!(plural_suffix(Lang::Nl, 0), "other");
        assert_eq!(plural_suffix(Lang::En, 2), "other");
    }

    fn placeholders(s: &str) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        let mut rest = s;
        while let Some(i) = rest.find('{') {
            if let Some(j) = rest[i..].find('}') {
                set.insert(rest[i + 1..i + j].to_string());
                rest = &rest[i + j + 1..];
            } else {
                break;
            }
        }
        set
    }

    #[test]
    fn tables_have_same_keys_and_placeholders() {
        let nl_keys: BTreeSet<_> = NL.iter().map(|(k, _)| *k).collect();
        assert_eq!(nl_keys.len(), NL.len(), "dubbele sleutel in NL");
        for lang in [Lang::En] {
            let t = table(lang);
            let keys: BTreeSet<_> = t.iter().map(|(k, _)| *k).collect();
            assert_eq!(keys.len(), t.len(), "dubbele sleutel in {}", lang.code());
            assert_eq!(keys, nl_keys, "sleutels van {}", lang.code());
            for (k, v) in t {
                assert_eq!(
                    placeholders(v),
                    placeholders(lookup_in(table, Lang::Nl, k).unwrap()),
                    "placeholders van {k} in {}",
                    lang.code()
                );
            }
        }
    }

    #[test]
    fn set_current_round_trip() {
        // Only Nl (the default) so parallel tests are not disturbed.
        set_current(Lang::Nl);
        assert_eq!(current(), Lang::Nl);
        assert_eq!(tr("tray.open", &[]), "Openen");
    }
}
