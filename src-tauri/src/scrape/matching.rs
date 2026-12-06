//! Matching a local game to search results from a site, with a certainty level.
//! A false `Sure` is the worst mistake: when in doubt it becomes `Likely` or `Unlikely`.
//!
//! Scoring (only for ordering within a certainty level):
//! - Code (RJ/VJ/BJ) in the title equal to the local code: 200. Code only in the file name
//!   of the thumbnail equal: 150.
//! - Title equal (same tokens, or all tokens glued together equal with the same
//!   numbers): 70.
//! - Otherwise: Jaccard of the token sets * 60 (max 59); numbers differ: max 20.
//! - Developer both known and equal (or the one, at least 5 characters, is contained in the other): +15;
//!   both known and different: -30. A short name (< 5 characters) contained in the other is
//!   undecided.
//! - Version both known and equal (after `v` prefix): +10; a different version is not a
//!   conflict (the site may show a newer version).
//!
//! Certainty:
//! - `Sure`: title code equal; or title equal and none of the brakes below; or thumbnail code
//!   equal with title Jaccard >= 0.3.
//! - Brakes (at most `Likely`): both codes known but different; developers
//!   differ; distinguishing bracket groups ("[Remake]", "(2nd Edition)", "【体験版】")
//!   differ or appear on one side only; distinguishing words (remake, demo, edition, ...)
//!   differ; a one-word title shorter than 8 characters (non-CJK) without confirmation
//!   by code, developer or version.
//! - `Likely`: Jaccard >= 0.75 with the same numbers; or a braked `Sure`.
//! - `Unlikely`: numbers (ordered list) differ, or the rest.
//!
//! `rank` sorts on (certainty, score) and lowers title-based `Sure`s to `Likely` if
//! one site has more than one; code-based `Sure`s stay.
//!
//! Local titles such as "TameIt2" are first split on capital-letter and digit boundaries
//! ("Tame It 2"); both sides get the same treatment.

use super::Candidate;
use super::normalize::{
    bracket_groups, code_in, display_title, is_code_token, is_noise_group, is_version_token,
    paren_groups, tokens, url_file_code,
};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    Sure,
    Likely,
    Unlikely,
}

impl Confidence {
    fn rank(self) -> u8 {
        match self {
            Confidence::Sure => 2,
            Confidence::Likely => 1,
            Confidence::Unlikely => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Local<'a> {
    pub title: &'a str,
    pub version: Option<&'a str>,
    pub developer: Option<&'a str>,
    pub rj_code: Option<&'a str>,
}

/// Score of a thumbnail code match.
const CODE_SCORE: u32 = 150;
/// Score of a code match in the title; only these `Sure`s remain when there are duplicates.
const TITLE_CODE_SCORE: u32 = 200;

/// Splits words such as `TameIt2` or `HDUnit` on capital-letter and letter-digit boundaries. Codes and
/// versions stay whole.
fn split_camel(s: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for word in s.split_whitespace() {
        if is_code_token(word) || is_version_token(word) {
            out.push(word.to_string());
            continue;
        }
        let chars: Vec<char> = word.chars().collect();
        let mut w = String::new();
        for (i, &c) in chars.iter().enumerate() {
            if i > 0 {
                let p = chars[i - 1];
                let next = chars.get(i + 1).copied();
                let lower_upper = p.is_lowercase() && c.is_uppercase();
                let acronym_end = p.is_uppercase()
                    && c.is_uppercase()
                    && next.is_some_and(|n| n.is_lowercase())
                    && chars[..i]
                        .iter()
                        .rev()
                        .take_while(|x| x.is_uppercase())
                        .count()
                        >= 2;
                let letter_digit = p.is_alphabetic() && c.is_ascii_digit() && p.is_ascii();
                if lower_upper || acronym_end || letter_digit {
                    w.push(' ');
                }
            }
            w.push(c);
        }
        out.push(w);
    }
    out.join(" ")
}

fn title_tokens(s: &str) -> Vec<String> {
    tokens(&split_camel(s))
}

fn is_number_token(t: &str) -> bool {
    t.chars().all(|c| c.is_ascii_digit())
        || matches!(
            t,
            "ii" | "iii" | "iv" | "v" | "vi" | "vii" | "viii" | "ix" | "x"
        )
}

/// Number tokens in order ("Game 12" and "Game 1 2" differ).
fn numbers(toks: &[String]) -> Vec<&str> {
    toks.iter()
        .map(String::as_str)
        .filter(|t| is_number_token(t))
        .collect()
}

fn compact(toks: &[String]) -> String {
    toks.concat()
}

fn norm_version(v: &str) -> String {
    super::normalize::clean_version(v).to_lowercase()
}

fn alnum_key(d: &str) -> String {
    d.chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

/// `Some(true)` equal or clearly overlapping, `Some(false)` different, `None` if a
/// side is unknown or the overlap is too short to say anything.
fn developer_agrees(local: Option<&str>, cand: Option<&str>) -> Option<bool> {
    let a = alnum_key(local?);
    let b = alnum_key(cand?);
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if a == b {
        return Some(true);
    }
    let (short, long) = if a.chars().count() <= b.chars().count() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    if long.contains(short.as_str()) {
        return if short.chars().count() >= 5 {
            Some(true)
        } else {
            None
        };
    }
    Some(false)
}

/// Developer equal, or the words of one are a whole-word subset of the
/// other ("Ruhut" in "Ruhut Soft", but not "Soft" as a letter group).
fn developer_strict(local: Option<&str>, cand: Option<&str>) -> bool {
    let (Some(a), Some(b)) = (local, cand) else {
        return false;
    };
    let words = |s: &str| -> BTreeSet<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let (wa, wb) = (words(a), words(b));
    if wa.is_empty() || wb.is_empty() {
        return false;
    }
    alnum_key(a) == alnum_key(b) || wa.is_subset(&wb) || wb.is_subset(&wa)
}

/// Number of numeric parts of a version ("v0.13.0.239" is 4).
fn numeric_parts(v: &str) -> usize {
    super::normalize::clean_version(v)
        .split('.')
        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        .count()
}

/// Language/status/platform labels that do not denote a variant of the game.
fn is_ignorable_group(text: &str) -> bool {
    for w in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if !matches!(
            w.to_lowercase().as_str(),
            "jp" | "jpn"
                | "jap"
                | "en"
                | "eng"
                | "english"
                | "cn"
                | "chs"
                | "cht"
                | "kr"
                | "win"
                | "windows"
                | "pc"
                | "uncensored"
                | "uncen"
                | "final"
                | "ea"
                | "patched"
                | "completed"
                | "complete"
                | "updated"
                | "ongoing"
                | "abandoned"
                | "on"
                | "hold"
                | "wip"
        ) {
            return false;
        }
    }
    true
}

/// Distinguishing bracket groups of a raw title (without versions/codes/language labels and without
/// the developer names in `devs`).
fn distinguishing_groups(raw: &str, devs: &[String]) -> BTreeSet<String> {
    bracket_groups(raw)
        .into_iter()
        .chain(paren_groups(raw))
        .filter(|g| !g.is_empty() && !is_noise_group(g) && !is_ignorable_group(g))
        .map(|g| alnum_key(&g))
        .filter(|k| !k.is_empty() && !devs.contains(k))
        .collect()
}

const VARIANT_WORDS: &[&str] = &[
    "remake",
    "remaster",
    "remastered",
    "demo",
    "trial",
    "deluxe",
    "edition",
    "android",
    "port",
    "prologue",
    "chapter",
];
const VARIANT_CJK: &[&str] = &["体験版", "体験", "リメイク", "デモ"];

/// Distinguishing words in the title and groups of a raw title.
fn variant_words(raw: &str, toks: &[String]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let lower = raw.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    for w in VARIANT_WORDS {
        if toks.iter().any(|t| t == w) || words.contains(w) {
            let canon = if *w == "remastered" { "remaster" } else { w };
            out.insert(canon.to_string());
        }
    }
    for w in VARIANT_CJK {
        if lower.contains(w) {
            out.insert((*w).to_string());
        }
    }
    out
}

fn is_cjk(s: &str) -> bool {
    s.chars().any(|c| c as u32 >= 0x2E80)
}

pub fn score(local: &Local, c: &Candidate) -> (u32, Confidence) {
    let local_code = local
        .rj_code
        .map(|r| r.trim().to_uppercase())
        .filter(|r| !r.is_empty());
    let title_code = c.rj_code.as_deref().map(|r| r.trim().to_uppercase());
    let thumb_code = c.thumb.as_deref().and_then(url_file_code);
    let cand_code = title_code.clone().or_else(|| thumb_code.clone());

    let lt = title_tokens(local.title);
    let ct = title_tokens(&c.title);
    let jaccard = {
        let a: BTreeSet<&String> = lt.iter().collect();
        let b: BTreeSet<&String> = ct.iter().collect();
        if a.is_empty() || b.is_empty() {
            0.0
        } else {
            a.intersection(&b).count() as f64 / a.union(&b).count() as f64
        }
    };

    if local_code.is_some() && title_code == local_code {
        return (TITLE_CODE_SCORE, Confidence::Sure);
    }
    let thumb_match = title_code.is_none() && thumb_code.is_some() && thumb_code == local_code;
    let codes_differ = matches!((&local_code, &cand_code), (Some(a), Some(b)) if a != b);

    let dev = developer_agrees(local.developer, c.developer.as_deref());
    let dev_conflict = dev == Some(false);

    let nl = numbers(&lt);
    let nc = numbers(&ct);
    let numbers_equal = nl == nc;
    let title_equal =
        !lt.is_empty() && (lt == ct || (numbers_equal && compact(&lt) == compact(&ct)));

    let version_agrees = match (local.version, c.version.as_deref()) {
        (Some(lv), Some(cv)) if !lv.trim().is_empty() => norm_version(lv) == norm_version(cv),
        _ => false,
    };

    // Brake reasons: at most Likely.
    let raw_cand = c.raw_title.as_deref().unwrap_or(&c.title);
    let devs: Vec<String> = [local.developer, c.developer.as_deref()]
        .into_iter()
        .flatten()
        .map(alnum_key)
        .filter(|k| !k.is_empty())
        .collect();
    let groups_differ =
        distinguishing_groups(local.title, &devs) != distinguishing_groups(raw_cand, &devs);
    let variants_differ = variant_words(local.title, &lt) != variant_words(raw_cand, &ct);
    let confirmed = developer_strict(local.developer, c.developer.as_deref())
        || (version_agrees && local.version.is_some_and(|v| numeric_parts(v) >= 3));
    let short_single = lt.len() == 1
        && (if is_cjk(local.title) {
            compact(&lt).chars().count() < 3
        } else {
            compact(&lt).chars().count() < 8
        })
        && !confirmed;
    let no_raw = c.raw_title.is_none();
    let brake =
        codes_differ || dev_conflict || groups_differ || variants_differ || short_single || no_raw;

    if thumb_match {
        let ok = numbers_equal
            && !variants_differ
            && !groups_differ
            && !dev_conflict
            && !no_raw
            && jaccard >= 0.5;
        let conf = if ok {
            Confidence::Sure
        } else {
            Confidence::Likely
        };
        return (CODE_SCORE, conf);
    }

    let mut base: i32 = if title_equal {
        70
    } else if lt.is_empty() || ct.is_empty() {
        0
    } else {
        let mut s = ((jaccard * 60.0).floor() as i32).min(59);
        if !numbers_equal {
            s = s.min(20);
        }
        s
    };

    let conf = if title_equal {
        if brake {
            Confidence::Likely
        } else {
            Confidence::Sure
        }
    } else if numbers_equal && jaccard >= 0.75 {
        Confidence::Likely
    } else {
        Confidence::Unlikely
    };

    match dev {
        Some(true) => base += 15,
        Some(false) => base -= 30,
        None => {}
    }
    if version_agrees {
        base += 10;
    }
    (base.max(0) as u32, conf)
}

/// Search terms (max 3, without duplicates): the normalized title; the glued-together form
/// (for a one-word title, such as "TameIt2") or otherwise the original title without tags; the
/// two longest words.
pub fn queries(title: &str) -> Vec<String> {
    queries_with_code(title, code_in(title).as_deref())
}

/// Like `queries`, with the bare RJ/VJ/BJ code (from title, folder or id) as first search term: each
/// site finds a game most reliably by its code. A title that consists only of a code
/// therefore searches on the code only.
pub fn queries_with_code(title: &str, code: Option<&str>) -> Vec<String> {
    let code = code
        .map(|c| c.trim().to_uppercase())
        .filter(|c| !c.is_empty());
    let mut out: Vec<String> = code.into_iter().collect();
    for q in title_queries(title) {
        if !out.iter().any(|o| o.to_lowercase() == q.to_lowercase()) {
            out.push(q);
        }
    }
    out.truncate(3);
    out
}

fn title_queries(title: &str) -> Vec<String> {
    let toks = title_tokens(title);
    if toks.is_empty() {
        return Vec::new();
    }
    let full = toks.join(" ");
    let original = display_title(title);
    let sig: Vec<&String> = {
        let s: Vec<&String> = toks
            .iter()
            .filter(|t| {
                !matches!(
                    t.as_str(),
                    "the"
                        | "a"
                        | "an"
                        | "of"
                        | "in"
                        | "on"
                        | "at"
                        | "to"
                        | "and"
                        | "or"
                        | "for"
                        | "with"
                )
            })
            .collect();
        if s.is_empty() {
            toks.iter().collect()
        } else {
            s
        }
    };
    let second = if original.split_whitespace().count() == 1 {
        compact(&toks)
    } else {
        original.clone()
    };
    let mut longest: Vec<(usize, &String)> = sig.iter().copied().enumerate().collect();
    longest.sort_by_key(|(i, t)| (std::cmp::Reverse(t.chars().count()), *i));
    longest.truncate(2);
    longest.sort_by_key(|(i, _)| *i);
    let third = longest
        .iter()
        .map(|(_, t)| t.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    let mut out: Vec<String> = Vec::new();
    for q in [full, second.trim().to_string(), third] {
        if !q.is_empty() && !out.iter().any(|o| o.to_lowercase() == q.to_lowercase()) {
            out.push(q);
        }
    }
    out.truncate(3);
    out
}

/// Compares the site id (works for &str and String).
fn same_site(c: &Candidate, site: &str) -> bool {
    c.site == site
}

/// Scores all candidates, sorts on (certainty, score) descending and leaves at most one
/// `Sure` per site if it is based on the title.
pub fn rank(local: &Local, cands: Vec<Candidate>) -> Vec<(Candidate, u32, Confidence)> {
    let mut v: Vec<(Candidate, u32, Confidence)> = cands
        .into_iter()
        .map(|c| {
            let (s, conf) = score(local, &c);
            (c, s, conf)
        })
        .collect();
    let sites: Vec<String> = v.iter().map(|(c, _, _)| c.site.to_string()).collect();
    for site in sites {
        let sure = v
            .iter()
            .filter(|(c, _, k)| same_site(c, &site) && *k == Confidence::Sure)
            .count();
        if sure > 1 {
            for (c, s, k) in v.iter_mut() {
                if same_site(c, &site) && *k == Confidence::Sure && *s < TITLE_CODE_SCORE {
                    *k = Confidence::Likely;
                }
            }
        }
    }
    v.sort_by_key(|(_, s, k)| std::cmp::Reverse((k.rank(), *s)));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::useless_conversion)]
    fn cand(site: &'static str, title: &str) -> Candidate {
        Candidate {
            site: site.into(),
            title: title.to_string(),
            url: format!("https://x.test/{}", title.replace(' ', "-")),
            thumb: None,
            developer: None,
            version: None,
            rj_code: None,
            raw_title: Some(title.to_string()),
        }
    }

    fn local(title: &str) -> Local<'_> {
        Local {
            title,
            ..Default::default()
        }
    }

    fn conf(l: &str, c: &str) -> Confidence {
        score(&local(l), &cand("otomi", c)).1
    }

    #[test]
    fn title_table() {
        use Confidence::*;
        let cases: &[(&str, &str, Confidence)] = &[
            ("Love and Ledger - Weimar", "Love and Ledger - Weimar", Sure),
            ("love and ledger weimar", "Love and Ledger: Weimar", Sure),
            ("TameIt2", "Tame It 2", Sure),
            ("Tame It 2", "TameIt2", Sure),
            ("FarmDystopia", "Farm Dystopia", Sure),
            ("ShamelessGensokyoLife", "Shameless Gensokyo Life", Sure),
            ("Tame It", "Tame It 2", Unlikely),
            ("Tame It 2", "Tame It", Unlikely),
            ("Tame It 2", "Tame It 3", Unlikely),
            ("Game 2.5", "Game", Unlikely),
            ("Game", "Game 2.5", Unlikely),
            ("Game 12", "Game 1 2", Unlikely),
            ("Game 12", "Game12", Sure),
            ("Monster Girl Tavern", "Monster Girl Survivor", Unlikely),
            (
                "Noel in the Dawnless Labyrinth",
                "Noel in the Dawnless Labyrinth v0.5 [ENG]",
                Sure,
            ),
            ("モンスターガールタウン", "モンスターガールタウン", Sure),
            (
                "モンスターガールタウン",
                "モンスターガールタウン2",
                Unlikely,
            ),
            ("Monster Girl Tavern", "Monster Girl Tavern Deluxe", Likely),
            ("Monster Girl Tavern", "Something Else Entirely", Unlikely),
            ("", "Anything", Unlikely),
        ];
        for (l, c, want) in cases {
            assert_eq!(conf(l, c), *want, "{l:?} vs {c:?}");
        }
    }

    #[test]
    fn short_single_word_is_at_most_likely() {
        assert_eq!(conf("HDUN", "HDUN"), Confidence::Likely);
        assert_eq!(conf("Orc X", "OrcX"), Confidence::Sure);
        assert_eq!(conf("Dystopian", "Dystopian"), Confidence::Sure);
        // Confirmation by developer or version.
        let mut c = cand("otomi", "HDUN");
        c.developer = Some("Dev Studio".into());
        let l = Local {
            title: "HDUN",
            developer: Some("Dev Studio"),
            ..Default::default()
        };
        assert_eq!(score(&l, &c).1, Confidence::Sure);
        let l = Local {
            title: "HDUN",
            version: Some("v1.2.3"),
            ..Default::default()
        };
        c.developer = None;
        c.version = Some("1.2.3".into());
        assert_eq!(score(&l, &c).1, Confidence::Sure);
        // A one-token CJK title counts from 3 characters.
        assert_eq!(conf("あいう", "あいう"), Confidence::Sure);
        assert_eq!(conf("あい", "あい"), Confidence::Likely);
    }

    #[test]
    fn short_single_confirmation_is_strict() {
        let l = Local {
            title: "HDUN",
            developer: Some("Ruhut Soft"),
            version: Some("v1.2"),
            ..Default::default()
        };
        let mut c = cand("otomi", "HDUN");
        // A substring of letters is not a whole word.
        c.developer = Some("Ruhutsoftware".into());
        assert_eq!(score(&l, &c).1, Confidence::Likely);
        // A whole word does.
        c.developer = Some("Ruhut".into());
        assert_eq!(score(&l, &c).1, Confidence::Sure);
        // A version with 2 parts does not confirm, with 3 it does.
        c.developer = None;
        c.version = Some("1.2".into());
        assert_eq!(score(&l, &c).1, Confidence::Likely);
    }

    #[test]
    fn missing_raw_title_caps_at_likely() {
        let mut c = cand("otomi", "Tame It Now");
        c.raw_title = None;
        assert_eq!(score(&local("Tame It Now"), &c).1, Confidence::Likely);
    }

    #[test]
    fn status_groups_are_noise() {
        let mut c = cand("otomi", "Tame It Now");
        c.raw_title = Some("Tame It Now [Completed] [On Hold] (WIP) [Updated]".into());
        assert_eq!(score(&local("Tame It Now"), &c).1, Confidence::Sure);
        c.raw_title = Some("Tame It Now [Ongoing] [Abandoned] [Complete]".into());
        assert_eq!(score(&local("Tame It Now"), &c).1, Confidence::Sure);
    }

    #[test]
    fn thumbnail_sure_respects_brakes() {
        let l = Local {
            title: "Monster Girl Tavern",
            rj_code: Some("RJ01664771"),
            ..Default::default()
        };
        let thumb = "https://kimochi.info/up/RJ01664771_img_main.jpg";
        let mut c = cand("kimochi", "Monster Girl Tavern 2");
        c.thumb = Some(thumb.into());
        assert_ne!(score(&l, &c).1, Confidence::Sure);
        let mut c = cand("kimochi", "Monster Girl Tavern");
        c.thumb = Some(thumb.into());
        c.raw_title = Some("Monster Girl Tavern [Remake]".into());
        assert_eq!(score(&l, &c).1, Confidence::Likely);
        // Jaccard below 0.5.
        let mut c = cand("kimochi", "Monster Girl Tavern Dark Lord Story Remix");
        c.thumb = Some(thumb.into());
        assert_eq!(score(&l, &c).1, Confidence::Likely);
        let mut c = cand("kimochi", "Monster Girl Tavern");
        c.thumb = Some(thumb.into());
        c.raw_title = None;
        assert_eq!(score(&l, &c).1, Confidence::Likely);
    }

    #[test]
    fn thumbnail_sure_not_exempt_from_duplicates() {
        let l = Local {
            title: "Monster Girl Tavern",
            rj_code: Some("RJ01664771"),
            ..Default::default()
        };
        let mut a = cand("kimochi", "Monster Girl Tavern");
        a.thumb = Some("https://kimochi.info/up/RJ01664771_a.jpg".into());
        let mut b = cand("kimochi", "Monster Girl Tavern");
        b.thumb = Some("https://kimochi.info/up/RJ01664771_b.jpg".into());
        let r = rank(&l, vec![a, b]);
        assert!(r.iter().all(|(_, _, k)| *k == Confidence::Likely));
    }

    #[test]
    fn distinguishing_groups_block_sure() {
        let mut c = cand("otomi", "Tame It");
        c.raw_title = Some("Tame It [Remake] ".into());
        let l = local("Tame It");
        assert_eq!(score(&l, &c).1, Confidence::Likely);
        c.raw_title = Some("Tame It (2nd Edition)".into());
        assert_eq!(score(&l, &c).1, Confidence::Likely);
        c.raw_title = Some("Tame It 【体験版】".into());
        assert_eq!(score(&l, &c).1, Confidence::Likely);
        // Same group on both sides, or only language/version/developer: Sure.
        c.raw_title = Some("Tame It [Remake]".into());
        assert_eq!(score(&local("Tame It [Remake]"), &c).1, Confidence::Sure);
        c.raw_title = Some("Tame It [JP+ENG] [v1.2] (V1.2.1)".into());
        assert_eq!(score(&l, &c).1, Confidence::Sure);
        c.raw_title = Some("Tame It [Studio 404]".into());
        c.developer = Some("Studio 404".into());
        assert_eq!(score(&l, &c).1, Confidence::Sure);
    }

    #[test]
    fn variant_words_block_sure() {
        assert_eq!(conf("Tame It Demo", "Tame It"), Confidence::Unlikely);
        assert_eq!(conf("Tame It", "Tame It Demo"), Confidence::Unlikely);
        assert_eq!(
            conf("Monster Girl Tavern Remake", "Monster Girl Tavern"),
            Confidence::Likely
        );
    }

    #[test]
    fn rj_code_rules() {
        let l = Local {
            title: "Totally Different",
            rj_code: Some("rj01234567"),
            ..Default::default()
        };
        let mut c = cand("otomi", "Another Name");
        c.rj_code = Some("RJ01234567".into());
        assert_eq!(score(&l, &c), (200, Confidence::Sure));
        c.rj_code = Some("RJ09999999".into());
        assert_eq!(score(&l, &c).1, Confidence::Unlikely);
        // Same title but different codes: at most Likely.
        let l2 = Local {
            title: "Tame It",
            rj_code: Some("RJ01234567"),
            ..Default::default()
        };
        let mut c2 = cand("otomi", "Tame It");
        c2.rj_code = Some("RJ09999999".into());
        assert_eq!(score(&l2, &c2).1, Confidence::Likely);
    }

    #[test]
    fn thumbnail_code_rules() {
        let l = Local {
            title: "Monster Girl Tavern",
            rj_code: Some("RJ01664771"),
            ..Default::default()
        };
        let mut c = cand("kimochi", "Monster Girl Tavern");
        c.thumb = Some("https://kimochi.info/up/RJ01664771_img_main-300x225.jpg".into());
        assert_eq!(score(&l, &c), (150, Confidence::Sure));
        // Title too different: only Likely.
        c.title = "Zzz Qqq".into();
        assert_eq!(score(&l, &c).1, Confidence::Likely);
        // A code in a folder or an RE code does not count.
        c.title = "Monster Girl Tavern".into();
        c.thumb = Some("https://kimochi.info/RJ01664771/cover.jpg".into());
        let (s, k) = score(&l, &c);
        assert_eq!((s, k), (70, Confidence::Sure));
        c.thumb = Some("https://kimochi.info/RE01664771_a.jpg".into());
        assert_eq!(score(&l, &c).1, Confidence::Sure);
        // Thumbnail with a different code brakes.
        c.thumb = Some("https://kimochi.info/RJ09999999_a.jpg".into());
        assert_eq!(score(&l, &c).1, Confidence::Likely);
    }

    #[test]
    fn developer_rules() {
        let l = Local {
            title: "Tame It Now",
            developer: Some("Ruhut Soft"),
            ..Default::default()
        };
        let mut c = cand("otomi", "Tame It Now");
        c.developer = Some("Other Studio".into());
        assert_eq!(score(&l, &c).1, Confidence::Likely);
        c.developer = Some("ruhut soft".into());
        assert_eq!(score(&l, &c), (85, Confidence::Sure));
        c.developer = None;
        assert_eq!(score(&l, &c), (70, Confidence::Sure));
        // Short name contained in the other: undecided, no bonus, no conflict.
        c.developer = Some("Soft".into());
        assert_eq!(score(&l, &c), (70, Confidence::Sure));
        // Long overlap does count.
        c.developer = Some("Ruhut".into());
        assert_eq!(score(&l, &c), (85, Confidence::Sure));
    }

    #[test]
    fn version_difference_is_no_conflict() {
        let l = Local {
            title: "Tame It Now",
            version: Some("v0.13.0.239"),
            ..Default::default()
        };
        let mut c = cand("ryuu", "Tame It Now");
        c.version = Some("0.14.1".into());
        assert_eq!(score(&l, &c), (70, Confidence::Sure));
        c.version = Some("0.13.0.239".into());
        assert_eq!(score(&l, &c), (80, Confidence::Sure));
    }

    #[test]
    fn two_title_sures_from_one_site_become_likely() {
        let l = local("Tame It Now");
        let ranked = rank(
            &l,
            vec![
                cand("otomi", "Tame It Now"),
                cand("otomi", "Tame It Now v1.0"),
                cand("ryuu", "Tame It Now"),
            ],
        );
        for (c, _, k) in &ranked {
            if c.site == "otomi" {
                assert_eq!(*k, Confidence::Likely);
            } else {
                assert_eq!(*k, Confidence::Sure);
            }
        }
    }

    #[test]
    fn code_sure_survives_duplicates() {
        let l = Local {
            title: "Tame It Now",
            rj_code: Some("RJ01234567"),
            ..Default::default()
        };
        let mut a = cand("otomi", "Tame It Now");
        a.rj_code = Some("RJ01234567".into());
        let b = cand("otomi", "Tame It Now");
        let r = rank(&l, vec![b, a]);
        assert_eq!(r[0].2, Confidence::Sure);
        assert_eq!(r[0].1, 200);
        assert_eq!(r[1].2, Confidence::Likely);
    }

    #[test]
    fn rank_sorts_by_confidence_then_score() {
        let l = local("Tame It 2");
        let mut dev = cand("otomi", "Tame It 2 Deluxe");
        dev.developer = Some("Someone Studio".into());
        let r = rank(
            &l,
            vec![
                cand("otomi", "Tame It"),
                dev,
                cand("otomi", "Tame It 2"),
                cand("kimochi", "Something"),
            ],
        );
        assert_eq!(r[0].0.title, "Tame It 2");
        assert_eq!(r[0].2, Confidence::Sure);
        assert!(r.windows(2).all(|w| w[0].2.rank() >= w[1].2.rank()));
    }

    #[test]
    fn queries_variants() {
        assert_eq!(
            queries("Noel in the Dawnless Labyrinth"),
            ["noel in the dawnless labyrinth", "dawnless labyrinth"]
        );
        assert_eq!(queries("TameIt2"), ["tame it 2", "tameit2", "tame it"]);
        assert_eq!(queries("FarmDystopia"), ["farm dystopia", "farmdystopia"]);
        assert_eq!(queries("HDUN"), ["hdun"]);
        assert_eq!(
            queries("Love and Ledger - Weimar [v1.0]"),
            [
                "love and ledger weimar",
                "Love and Ledger - Weimar",
                "ledger weimar"
            ]
        );
        assert_eq!(queries("Orc X"), ["orc x"]);
        assert!(queries("").is_empty());
        assert!(queries("[ENG]").is_empty());
        assert!(queries("A B C D E F").len() <= 3);
    }

    #[test]
    fn rj_query_first() {
        assert_eq!(queries("[Kimochi] RJ01386981"), ["RJ01386981"]);
        assert_eq!(
            queries("Monster Girl Town [rj01234567]"),
            ["RJ01234567", "monster girl town", "monster girl"]
        );
        // Code only in the folder: it comes first, the title follows.
        assert_eq!(
            queries_with_code("Foo Bar", Some("RJ01234567")),
            ["RJ01234567", "foo bar"]
        );
        assert_eq!(queries_with_code("Foo Bar", None)[0], "foo bar");
    }
}
