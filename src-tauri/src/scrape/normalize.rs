//! Normalizing titles for comparing local and external game names.

/// Extracts all (nested) groups with the given brackets from `s`. Returns the rest (groups
/// replaced by a space) and the groups as (opening character, text). An unclosed
/// group runs to the end of the text.
fn groups(s: &str, open_close: &[(char, char)]) -> (String, Vec<(char, String)>) {
    let mut rest = String::new();
    let mut found: Vec<(char, String)> = Vec::new();
    let mut stack: Vec<char> = Vec::new(); // expected closing characters
    let mut kind = ' ';
    let mut cur = String::new();
    for c in s.chars() {
        if let Some(&(o, close)) = open_close.iter().find(|(o, _)| *o == c) {
            if stack.is_empty() {
                kind = o;
                cur.clear();
                rest.push(' ');
            } else {
                cur.push(c);
            }
            stack.push(close);
        } else if stack.last() == Some(&c) {
            stack.pop();
            if stack.is_empty() {
                found.push((kind, std::mem::take(&mut cur)));
            } else {
                cur.push(c);
            }
        } else if stack.is_empty() {
            rest.push(c);
        } else {
            cur.push(c);
        }
    }
    if !stack.is_empty() {
        // An unclosed group only counts as a group if it is short; otherwise the text stays.
        if cur.chars().count() <= 40 {
            found.push((kind, cur));
        } else {
            rest.push_str(&cur);
        }
    }
    (rest, found)
}

const ALL_GROUPS: &[(char, char)] = &[('[', ']'), ('(', ')'), ('【', '】')];
const SQUARE_GROUPS: &[(char, char)] = &[('[', ']'), ('【', '】')];

/// Texts of the `[...]` groups (without brackets), in order.
pub fn bracket_groups(s: &str) -> Vec<String> {
    groups(s, SQUARE_GROUPS)
        .1
        .into_iter()
        .map(|(_, t)| t.trim().to_string())
        .collect()
}

/// Texts of the `(...)` groups (without brackets), in order.
pub fn paren_groups(s: &str) -> Vec<String> {
    groups(s, &[('(', ')')])
        .1
        .into_iter()
        .map(|(_, t)| t.trim().to_string())
        .collect()
}

fn trim_punct(t: &str) -> &str {
    t.trim_matches(|c: char| !c.is_alphanumeric())
}

fn is_digits_dotted(s: &str) -> bool {
    s.split('.')
        .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// Minimum number of numeric parts if `s` does not start with `v`/`ver` (`min_parts`).
/// Optionally one letter after it (`1.2a`).
fn is_version_body(s: &str, min_parts: usize) -> bool {
    let core = match s.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() && i > 0 => &s[..i],
        _ => s,
    };
    is_digits_dotted(core) && core.split('.').count() >= min_parts
}

fn version_token(token: &str, bare_min_parts: usize) -> bool {
    let t = trim_punct(token).to_lowercase();
    if t.is_empty() {
        return false;
    }
    if let Some(r) = t.strip_prefix("ver.").or_else(|| t.strip_prefix("ver")) {
        return is_version_body(r, 1);
    }
    if let Some(r) = t.strip_prefix('v') {
        return is_version_body(r, 1);
    }
    is_version_body(&t, bare_min_parts)
}

/// Version token in running title text: `v0.5`, `ver1.2`, `v2` or a number with at least three
/// parts (`0.13.0.239`). `2.0` belongs to the title.
pub fn is_version_token(token: &str) -> bool {
    version_token(token, 3)
}

/// Like `is_version_token`, but for the content of a bracket group, where `1.2` is also a
/// version.
pub fn is_version_in_group(token: &str) -> bool {
    version_token(token, 2)
}

/// DLsite-style codes: RJ/VJ/RE/BJ plus 6-8 digits.
pub fn is_code_token(token: &str) -> bool {
    let t = trim_punct(token).to_lowercase();
    let Some(d) = ["rj", "vj", "re", "bj"]
        .iter()
        .find_map(|p| t.strip_prefix(p))
    else {
        return false;
    };
    (6..=8).contains(&d.len()) && d.chars().all(|c| c.is_ascii_digit())
}

/// First DLsite code (RJ/VJ/RE/BJ + 6-8 digits) anywhere in `s`, in uppercase.
pub fn code_in(s: &str) -> Option<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .find(|w| is_code_token(w))
        .map(|w| w.to_uppercase())
}

/// DLsite code (RJ/VJ/BJ + 6 or 8 digits) from the file name of a URL, in uppercase.
pub fn url_file_code(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let file = path.rsplit('/').next().unwrap_or("");
    file.split(|c: char| !c.is_alphanumeric()).find_map(|w| {
        let u = w.to_uppercase();
        let d = u
            .strip_prefix("RJ")
            .or_else(|| u.strip_prefix("VJ"))
            .or_else(|| u.strip_prefix("BJ"))?;
        ((d.len() == 6 || d.len() == 8) && d.chars().all(|c| c.is_ascii_digit())).then_some(u)
    })
}

fn is_noise_word(token: &str) -> bool {
    matches!(
        trim_punct(token).to_lowercase().as_str(),
        "eng" | "uncensored" | "uncen" | "final" | "ea"
    )
}

/// Is the group text a version, code or status word (and thus not a title or developer)?
pub fn is_noise_group(text: &str) -> bool {
    let mut any = false;
    for t in text.split_whitespace() {
        any = true;
        if !(is_version_in_group(t) || is_code_token(t) || is_noise_word(t)) {
            return false;
        }
    }
    any
}

/// Words that are not a title in a folder name (lowercase).
const PLACEHOLDER_WORDS: &[&str] = &[
    "64bit",
    "32bit",
    "x64",
    "x86",
    "dlc",
    "eng",
    "english",
    "jp",
    "japanese",
    "uncensored",
    "uncen",
    "ver",
    "version",
];

/// Is `title` only a placeholder (folder name such as `[Kimochi] RJ01386981 v2.01+DLC`)? That is
/// the case if nothing (or only digits) remains after removing site tags, RJ/VJ/BJ codes, versions, `64bit`/`x86`, `DLC`,
/// language words and punctuation. An empty title counts too.
pub fn is_placeholder_title(title: &str) -> bool {
    let stripped = crate::naming::strip_site_tags(title);
    let spaced: String = stripped
        .chars()
        .map(|c| {
            if matches!(
                c,
                '[' | ']' | '(' | ')' | '{' | '}' | '【' | '】' | '_' | '-' | '+' | ',' | '&'
            ) {
                ' '
            } else {
                c
            }
        })
        .collect();
    spaced.split_whitespace().all(|w| {
        let t = trim_punct(w).to_lowercase();
        t.is_empty()
            || !t.chars().any(char::is_alphabetic)
            || is_code_token(&t)
            || is_version_token(&t)
            || crate::naming::is_site_tag(&t)
            || PLACEHOLDER_WORDS.contains(&t.as_str())
    })
}

/// The title of a source as clean text for `game.json`: site tags and groups removed; `None` if
/// nothing (or only a placeholder such as an RJ code) remains.
pub fn usable_source_title(raw: &str) -> Option<String> {
    let t = display_title(&crate::naming::strip_site_tags(raw));
    let t = t.trim();
    (!t.is_empty() && !is_placeholder_title(t)).then(|| t.to_string())
}

/// Version text without leading `v` (`V1.2.1` becomes `1.2.1`; `Final` stays `Final`).
pub fn clean_version(s: &str) -> String {
    let t = s.trim();
    match t.strip_prefix(['v', 'V']) {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => rest.to_string(),
        _ => t.to_string(),
    }
}

/// Title for display: `[...]` groups removed, `(...)` groups only if they contain just a version/code/status;
/// spaces collapsed.
pub fn display_title(s: &str) -> String {
    let (no_square, _) = groups(s, SQUARE_GROUPS);
    let mut out = String::new();
    let mut depth = 0usize;
    let mut buf = String::new();
    for c in no_square.chars() {
        match c {
            '(' => {
                depth += 1;
                buf.push(c);
            }
            ')' if depth > 0 => {
                depth -= 1;
                buf.push(c);
                if depth == 0 {
                    let inner = &buf[1..buf.len() - 1];
                    if !is_noise_group(inner) {
                        out.push_str(&buf);
                    }
                    buf.clear();
                }
            }
            _ if depth > 0 => buf.push(c),
            _ => out.push(c),
        }
    }
    out.push_str(&buf);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Normalized title: lowercase, groups removed, codes/versions/"eng"/"uncensored"/"final"
/// removed, punctuation to spaces, spaces collapsed. Japanese characters are kept.
pub fn title_key(s: &str) -> String {
    tokens(s).join(" ")
}

pub fn tokens(s: &str) -> Vec<String> {
    let (rest, _) = groups(s, ALL_GROUPS);
    let mut out: Vec<String> = Vec::new();
    for word in rest.split_whitespace() {
        if is_version_token(word) || is_code_token(word) {
            continue;
        }
        let cleaned: String = word
            .chars()
            .filter(|c| !matches!(c, '\'' | '\u{2019}' | '`'))
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect();
        out.extend(cleaned.split_whitespace().map(|t| t.to_lowercase()));
    }
    // Status words ("Final", "Uncensored") only count at the end; "Final Fantasy X" stays whole.
    while out.len() > 1 && out.last().is_some_and(|t| is_noise_word(t)) {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_strips_tags_and_noise() {
        assert_eq!(
            title_key("[ENG] Monster Girl Survivor! Uncensored"),
            "monster girl survivor"
        );
        assert_eq!(
            title_key("Monster Girl Town [RJ01234567] [Dev]"),
            "monster girl town"
        );
        assert_eq!(title_key("TameIt2 0.13.0.239"), "tameit2");
        assert_eq!(title_key("Tame It v0.5 [Final]"), "tame it");
        assert_eq!(title_key("Tame It ver1.2"), "tame it");
        assert_eq!(
            title_key("MONSTER CRUSH ~Win and Fuck~ (V26.11.23) (V1.2.1) (RJ01751752)"),
            "monster crush win and fuck"
        );
    }

    #[test]
    fn key_keeps_sequel_numbers_and_distinguishes() {
        assert_eq!(title_key("Tame It 2"), "tame it 2");
        assert_ne!(title_key("Tame It"), title_key("Tame It 2"));
        assert_ne!(
            title_key("Monster Girl Tavern"),
            title_key("Monster Girl Survivor")
        );
        assert_eq!(title_key("It's a Girl's Life"), "its a girls life");
    }

    #[test]
    fn key_status_words_only_trailing() {
        assert_eq!(title_key("Final Fantasy X"), "final fantasy x");
        assert_eq!(title_key("Ea Sports Game"), "ea sports game");
        assert_eq!(title_key("Eng Lish Class"), "eng lish class");
        assert_eq!(title_key("Tame It Final"), "tame it");
        assert_eq!(title_key("Tame It v0.5 Final Uncensored"), "tame it");
        assert_eq!(title_key("Final"), "final");
    }

    #[test]
    fn key_dotted_numbers() {
        assert_eq!(title_key("Tame It 2.0"), "tame it 2 0");
        assert_eq!(title_key("Tame It 0.13.0"), "tame it");
        assert_ne!(title_key("Tame It 2.0"), title_key("Tame It"));
    }

    #[test]
    fn key_long_unclosed_group_keeps_text() {
        let long = format!("Game [{}", "x".repeat(60));
        assert!(title_key(&long).starts_with("game xxx"));
    }

    #[test]
    fn key_keeps_japanese() {
        assert_eq!(
            title_key("モンスターガールタウン [RJ01460421] 【体験版】"),
            "モンスターガールタウン"
        );
        assert_eq!(
            title_key("女潜入官ライカ ～恥辱の潜入～"),
            "女潜入官ライカ 恥辱の潜入"
        );
    }

    #[test]
    fn key_unbalanced_and_empty() {
        assert_eq!(title_key(""), "");
        assert_eq!(title_key("Game [oops"), "game");
        assert_eq!(title_key("[ENG]"), "");
    }

    #[test]
    fn tokens_split_key() {
        assert_eq!(tokens("Monster Girl Town [x]"), ["monster", "girl", "town"]);
        assert!(tokens("").is_empty());
    }

    #[test]
    fn display_title_and_groups() {
        assert_eq!(
            display_title("Monster Girl Town [RJ01460421] [Studio 404]"),
            "Monster Girl Town"
        );
        assert_eq!(
            display_title("MONSTER CRUSH (Chubby ACT) (V26.11.23) (V1.2.1) (RJ01751752)"),
            "MONSTER CRUSH (Chubby ACT)"
        );
        assert_eq!(
            bracket_groups("A [RJ01460421] [Studio 404]"),
            ["RJ01460421", "Studio 404"]
        );
        assert_eq!(paren_groups("A (V1) (x (y))"), ["V1", "x (y)"]);
    }

    #[test]
    fn placeholder_titles() {
        assert!(is_placeholder_title("[Kimochi] RJ01386981"));
        assert!(is_placeholder_title("[Kimochi] RJ01171084 v2.01+DLC"));
        assert!(is_placeholder_title("[Kimochi] RJ01549112 64bit"));
        assert!(is_placeholder_title("RJ01386981-Ver2025.06.15"));
        assert!(is_placeholder_title("  "));
        assert!(!is_placeholder_title("Monster Girl Town"));
        assert!(!is_placeholder_title("Ojisan Escape RJ01386981"));
        assert!(!is_placeholder_title(
            "[Kimochi] [RJ01353111] 孕ませトラブル家族"
        ));
        assert_eq!(usable_source_title("[Kimochi] RJ01386981"), None);
        assert_eq!(
            usable_source_title("Foo Bar [RJ01386981] (V1.0)").as_deref(),
            Some("Foo Bar")
        );
    }

    #[test]
    fn code_in_finds_codes() {
        assert_eq!(
            code_in("Game [rj01234567] x").as_deref(),
            Some("RJ01234567")
        );
        assert_eq!(code_in("Tame It 2 RJ12"), None);
        assert_eq!(
            url_file_code("https://k.info/up/RJ01664771_img_main-300x225.jpg?x=1").as_deref(),
            Some("RJ01664771")
        );
        assert_eq!(url_file_code("https://k.info/RJ01664771/cover.jpg"), None);
        assert_eq!(url_file_code("https://k.info/RE01664771_a.jpg"), None);
        assert_eq!(url_file_code("https://k.info/RJ0166477_a.jpg"), None);
    }

    #[test]
    fn version_helpers() {
        assert!(is_version_token("v0.5"));
        assert!(is_version_token("0.13.0.239"));
        assert!(is_version_token("Ver1.2"));
        assert!(!is_version_token("2"));
        assert!(!is_version_token("tame"));
        assert!(is_code_token("RJ01234567"));
        assert!(!is_code_token("RJ12"));
        assert_eq!(clean_version("V1.2.1"), "1.2.1");
        assert_eq!(clean_version("Final"), "Final");
        assert!(is_noise_group("V1.2.1"));
        assert!(!is_noise_group("Studio 404"));
    }
}
