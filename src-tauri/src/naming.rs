use crate::model::ParsedName;
use std::cmp::Ordering;

/// Noise words (lowercase) that disappear from titles.
const NOISE: &[&str] = &[
    "pc",
    "win",
    "windows",
    "public",
    "patreon",
    "final",
    "uncensored",
    "steampatched",
    "eng",
    "en",
    "prod",
];

/// Labels that are kept (lowercase, display).
const LABELS: &[(&str, &str)] = &[("demo", "Demo"), ("alpha", "Alpha"), ("beta", "Beta")];

/// Minimum length of a noise word to count as an attached suffix.
const MIN_SUFFIX_NOISE: usize = 5;

/// Names of download sites that appear as `[tag]` or `(tag)` before or in a folder name
/// (lowercase). Only these are removed from titles; other release noise stays.
pub const SITE_TAGS: &[&str] = &[
    "kimochi",
    "kimochi.info",
    "ryuugames",
    "ryuu",
    "otomi",
    "otomi-games",
    "f95",
    "f95zone",
    "hentaiera",
    "hentaiera.com",
    "dlsite",
];

pub fn is_site_tag(s: &str) -> bool {
    let t = s.trim().to_lowercase();
    SITE_TAGS.contains(&t.as_str())
}

/// Removes `[site]` and `(site)` groups (see `SITE_TAGS`) from `raw`; each group becomes a space,
/// the rest is left alone. Spaces are not collapsed.
pub fn strip_site_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let close = match chars[i] {
            '[' => Some(']'),
            '(' => Some(')'),
            _ => None,
        };
        if let Some(close) = close
            && let Some(len) = chars[i + 1..].iter().position(|c| *c == close)
        {
            let inner: String = chars[i + 1..i + 1 + len].iter().collect();
            if is_site_tag(&inner) {
                out.push(' ');
                i += len + 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Removes `[RJ01234567]` and `(RJ01234567)` groups (RJ/VJ/BJ/RE code) from the title, but only if
/// text remains afterwards: a title that is only the code stays the code.
fn strip_code_groups(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let close = match chars[i] {
            '[' => Some(']'),
            '(' => Some(')'),
            _ => None,
        };
        if let Some(close) = close
            && let Some(len) = chars[i + 1..].iter().position(|c| *c == close)
        {
            let inner: String = chars[i + 1..i + 1 + len].iter().collect();
            if crate::scrape::normalize::is_code_token(inner.trim()) {
                out.push(' ');
                i += len + 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    if out.chars().any(char::is_alphanumeric) {
        out
    } else {
        s.to_string()
    }
}

/// A word part with the separator that preceded it (" " or "-").
struct Token {
    sep: &'static str,
    text: String,
}

fn tokenize(raw: &str) -> Vec<Token> {
    let spaced = raw.replace('_', " ");
    let mut tokens = Vec::new();
    for word in spaced.split_whitespace() {
        if word == "-" {
            tokens.push(Token {
                sep: " ",
                text: "-".to_string(),
            });
            continue;
        }
        let mut sep = " ";
        for piece in word.split('-') {
            if piece.is_empty() {
                sep = "-";
                continue;
            }
            tokens.push(Token {
                sep,
                text: piece.to_string(),
            });
            sep = "-";
        }
    }
    tokens
}

/// `^\d+(\.\d+)*[a-zA-Z]?$`
fn is_version_body(s: &str) -> bool {
    let body = match s.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => &s[..i],
        _ => s,
    };
    !body.is_empty()
        && body
            .split('.')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// Extracts the version from a loose word (`1.0`, `v1.0`, `ver1.0`, `v.0.8`).
fn parse_version_token(t: &str) -> Option<String> {
    let lower = t.to_ascii_lowercase();
    let rest = ["ver.", "ver", "v.", "v"]
        .iter()
        .find_map(|p| {
            lower
                .strip_prefix(p)
                .filter(|r| r.starts_with(|c: char| c.is_ascii_digit()))
        })
        .unwrap_or(&lower);
    if is_version_body(rest) {
        Some(rest.to_string())
    } else {
        None
    }
}

fn is_version_marker(t: &str) -> bool {
    matches!(t.to_ascii_lowercase().as_str(), "v" | "v." | "ver" | "ver.")
}

/// `^\d+[a-zA-Z]?$` — a loose version segment (from `v_0_61f`).
fn is_version_segment(t: &str) -> bool {
    is_version_body(t) && !t.contains('.')
}

fn label_for(t: &str) -> Option<&'static str> {
    let l = t.to_lowercase();
    LABELS.iter().find(|(k, _)| *k == l).map(|(_, v)| *v)
}

/// Cuts off a noise word that is stuck to the word in camelCase (`MaterialGirlUncensored`).
fn strip_suffix_noise(text: &str) -> Option<String> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for &(i, c) in chars.iter().skip(1) {
        let suffix = &text[i..];
        if !c.is_uppercase() || suffix.chars().count() < MIN_SUFFIX_NOISE {
            continue;
        }
        let prev = text[..i].chars().last()?;
        if !(prev.is_lowercase() || prev.is_ascii_digit()) {
            continue;
        }
        if NOISE.contains(&suffix.to_lowercase().as_str()) {
            return Some(text[..i].to_string());
        }
    }
    None
}

pub fn parse_name(raw: &str) -> ParsedName {
    parse_name_inner(&strip_code_groups(&strip_site_tags(raw)))
}

/// Like `parse_name` before removing site tags and bracketed codes: what older versions of the
/// launcher put as the title in `game.json`. Only to recognize such a title.
pub fn parse_name_legacy(raw: &str) -> ParsedName {
    parse_name_inner(raw)
}

fn parse_name_inner(stripped: &str) -> ParsedName {
    let mut tokens = tokenize(stripped.trim());
    let mut version: Option<String> = None;
    let mut label: Option<String> = None;

    while let Some(last) = tokens.last() {
        let text = last.text.clone();
        let only = tokens.len() == 1;

        if text == "-" {
            tokens.pop();
            continue;
        }
        if !only && NOISE.contains(&text.to_lowercase().as_str()) {
            tokens.pop();
            continue;
        }
        if !only && let Some(l) = label_for(&text) {
            label.get_or_insert_with(|| l.to_string());
            tokens.pop();
            continue;
        }
        if version.is_none() {
            // [x.y] or (x.y), possibly stuck to the title
            if let Some(open) = text.rfind(['[', '(']) {
                let matches = (text.ends_with(']') && text[open..].starts_with('['))
                    || (text.ends_with(')') && text[open..].starts_with('('));
                if matches && let Some(v) = parse_version_token(&text[open + 1..text.len() - 1]) {
                    version = Some(v);
                    if open == 0 {
                        tokens.pop();
                    } else if let Some(t) = tokens.last_mut() {
                        t.text.truncate(open);
                    }
                    continue;
                }
            }
            // `v_0_61f`: loose digit segments after a v/ver marker
            if is_version_segment(&text) {
                let mut start = tokens.len() - 1;
                while start > 0 && is_version_segment(&tokens[start - 1].text) {
                    start -= 1;
                }
                if start >= 2 && is_version_marker(&tokens[start - 1].text) {
                    let v: Vec<&str> = tokens[start..].iter().map(|t| t.text.as_str()).collect();
                    version = Some(v.join("."));
                    tokens.truncate(start - 1);
                    continue;
                }
            }
            if !only && let Some(v) = parse_version_token(&text) {
                version = Some(v);
                tokens.pop();
                continue;
            }
        }
        if let Some(stripped) = strip_suffix_noise(&text) {
            if let Some(t) = tokens.last_mut() {
                t.text = stripped;
            }
            continue;
        }
        break;
    }

    let mut title = String::new();
    for (i, t) in tokens.iter().enumerate() {
        if i > 0 {
            title.push_str(t.sep);
        }
        title.push_str(&t.text);
    }
    let title = title.trim_matches(|c: char| c == '-' || c == '_' || c.is_whitespace());
    ParsedName {
        title: title.to_string(),
        version,
        label,
    }
}

/// Comparison key: lowercase, alphanumeric characters only.
pub fn title_key(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn version_segments(v: &str) -> Vec<(u64, String)> {
    v.split('.')
        .map(|seg| {
            let digits: String = seg.chars().take_while(char::is_ascii_digit).collect();
            let suffix = seg[digits.len()..].to_lowercase();
            (digits.parse().unwrap_or(0), suffix)
        })
        .collect()
}

/// Natural version order; missing segments count as 0.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (sa, sb) = (version_segments(a), version_segments(b));
    for i in 0..sa.len().max(sb.len()) {
        let zero = (0, String::new());
        let ord = sa.get(i).unwrap_or(&zero).cmp(sb.get(i).unwrap_or(&zero));
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_tags_stripped() {
        assert_eq!(parse_name("[Kimochi] RJ01386981").title, "RJ01386981");
        assert_eq!(parse_name("(Otomi-Games) Foo Bar").title, "Foo Bar");
        assert_eq!(parse_name("[Studio] Foo").title, "[Studio] Foo");
        let p = parse_name("[Kimochi] [RJ01353111] 孕ませトラブル家族 …妻と娘の秘密…");
        assert!(p.title.contains("孕ませトラブル家族"), "{}", p.title);
        assert!(!p.title.to_lowercase().contains("kimochi"), "{}", p.title);
        assert_eq!(strip_site_tags("A [f95] B [x"), "A   B [x");
    }

    #[test]
    fn bracketed_code_out_of_title() {
        let raw = "[Kimochi] [RJ01353111] 孕ませトラブル家族 …妻と娘の秘密…";
        assert_eq!(parse_name(raw).title, "孕ませトラブル家族 …妻と娘の秘密…");
        // The code stays available for searching.
        assert_eq!(
            crate::scrape::normalize::code_in(raw).as_deref(),
            Some("RJ01353111")
        );
        assert_eq!(parse_name("Foo Bar (RJ01234567)").title, "Foo Bar");
        // Only the code: stays the code.
        assert_eq!(parse_name("[Kimochi] [RJ01386981]").title, "[RJ01386981]");
        assert_eq!(parse_name("(RJ01386981)").title, "(RJ01386981)");
    }

    #[test]
    fn parse_name_table() {
        let cases: &[(&str, &str, Option<&str>, Option<&str>)] = &[
            (
                "Crimson_Quartet_Pure_Elements-1.0",
                "Crimson Quartet Pure Elements",
                Some("1.0"),
                None,
            ),
            ("Daiteikoku-EN_v1.02", "Daiteikoku", Some("1.02"), None),
            ("Elven_Watcher_Demo", "Elven Watcher", None, Some("Demo")),
            ("FarmDystopia[0.0.3]", "FarmDystopia", Some("0.0.3"), None),
            ("HDUN-1.0-pc", "HDUN", Some("1.0"), None),
            (
                "Hex_Becoming_a_Succubus-0.4.2-win",
                "Hex Becoming a Succubus",
                Some("0.4.2"),
                None,
            ),
            ("Kotoneiro ver1.01", "Kotoneiro", Some("1.01"), None),
            (
                "Lazy_Lord_of_Frontier_v0.06_windows",
                "Lazy Lord of Frontier",
                Some("0.06"),
                None,
            ),
            (
                "Love_and_Ledger_-_Weimar_1.1",
                "Love and Ledger - Weimar",
                Some("1.1"),
                None,
            ),
            (
                "Love and Ledger - Weimar (1.1)",
                "Love and Ledger - Weimar",
                Some("1.1"),
                None,
            ),
            (
                "Monster Girl Tavern v1.1.0",
                "Monster Girl Tavern",
                Some("1.1.0"),
                None,
            ),
            (
                "Red_Hood_Dark_Desire_-_0.36_Public",
                "Red Hood Dark Desire",
                Some("0.36"),
                None,
            ),
            (
                "Soulscape_v_0_61f_patreon",
                "Soulscape",
                Some("0.61f"),
                None,
            ),
            (
                "ShamelessGensokyoLife_Alpha",
                "ShamelessGensokyoLife",
                None,
                Some("Alpha"),
            ),
            (
                "The world after silence v.0.8",
                "The world after silence",
                Some("0.8"),
                None,
            ),
            ("yorutina_ver1.0.10", "yorutina", Some("1.0.10"), None),
            (
                "TameIt2-prod-PC-0.13.0.239",
                "TameIt2",
                Some("0.13.0.239"),
                None,
            ),
            (
                "The Reason for Your Smile-SteamPatched-ENG",
                "The Reason for Your Smile",
                None,
                None,
            ),
            ("Nursey_Clicker_Final", "Nursey Clicker", None, None),
            ("MaterialGirlUncensored", "MaterialGirl", None, None),
            ("Summertime V1", "Summertime", Some("1"), None),
            ("ふしだら幻想郷_v1.07", "ふしだら幻想郷", Some("1.07"), None),
        ];
        for (raw, title, version, label) in cases {
            let p = parse_name(raw);
            assert_eq!(p.title, *title, "titel van {raw:?}");
            assert_eq!(p.version.as_deref(), *version, "versie van {raw:?}");
            assert_eq!(p.label.as_deref(), *label, "label van {raw:?}");
        }
    }

    #[test]
    fn title_key_normalizes() {
        assert_eq!(title_key("Summertime"), title_key("summertime"));
        assert_eq!(title_key("Love and Ledger - Weimar"), "loveandledgerweimar");
        assert_eq!(title_key("ふしだら幻想郷"), "ふしだら幻想郷");
    }

    #[test]
    fn compare_versions_natural() {
        assert_eq!(compare_versions("0.9", "0.10"), Ordering::Less);
        assert_eq!(compare_versions("1.0.10", "1.0.9"), Ordering::Greater);
        assert_eq!(compare_versions("0.61f", "0.61"), Ordering::Greater);
        assert_eq!(compare_versions("0.36", "1.0"), Ordering::Less);
        assert_eq!(compare_versions("1", "1.0"), Ordering::Equal);
    }
}
