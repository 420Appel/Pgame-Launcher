use crate::model::ParsedName;
use std::collections::HashSet;

const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];
const MAX_CHARS: usize = 100;

/// Makes a name suitable as a Windows path component.
pub fn sanitize_component(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if (c as u32) < 32 || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    if s.chars().count() > MAX_CHARS {
        s = s.chars().take(MAX_CHARS).collect();
    }
    let mut s = s.trim().trim_end_matches(['.', ' ']).to_string();
    let stem = s.split('.').next().unwrap_or("").to_ascii_lowercase();
    if RESERVED.contains(&stem.as_str()) {
        s.push('_');
    }
    if s.is_empty() {
        s.push('_');
    }
    s
}

/// Folder name for a version: `"{v} {l}"`, `v`, `l` or the original name.
pub fn version_folder_name(parsed: &ParsedName, original: &str) -> String {
    let raw = match (&parsed.version, &parsed.label) {
        (Some(v), Some(l)) => format!("{v} {l}"),
        (Some(v), None) => v.clone(),
        (None, Some(l)) => l.clone(),
        (None, None) => original.to_string(),
    };
    sanitize_component(&raw)
}

/// Picks a still-free name (case-insensitive) and records it in `taken`.
pub fn unique_name(base: &str, taken: &mut HashSet<String>) -> (String, bool) {
    if taken.insert(base.to_lowercase()) {
        return (base.to_string(), false);
    }
    (2..)
        .map(|n| format!("{base} ({n})"))
        .find(|c| taken.insert(c.to_lowercase()))
        .map(|c| (c, true))
        .expect("oneindige reeks")
}

/// Like `unique_name`, but the sequence number comes before the extensions: `Foo (2).part1.rar`.
pub fn unique_file_name(
    stem: &str,
    ext_chain: &str,
    taken: &mut HashSet<String>,
) -> (String, bool) {
    let first = format!("{stem}{ext_chain}");
    if taken.insert(first.to_lowercase()) {
        return (first, false);
    }
    (2..)
        .map(|n| format!("{stem} ({n}){ext_chain}"))
        .find(|c| taken.insert(c.to_lowercase()))
        .map(|c| (c, true))
        .expect("oneindige reeks")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pn(v: Option<&str>, l: Option<&str>) -> ParsedName {
        ParsedName {
            title: "T".into(),
            version: v.map(String::from),
            label: l.map(String::from),
        }
    }

    #[test]
    fn sanitize_cases() {
        let cases = [
            ("a<b>c:d", "a_b_c_d"),
            ("x/y\\z|?*", "x_y_z___"),
            ("CON", "CON_"),
            ("lpt1.txt", "lpt1.txt_"),
            ("name. ", "name"),
            ("", "_"),
            ("ふしだら幻想郷", "ふしだら幻想郷"),
            ("FarmDystopia[0.0.3]", "FarmDystopia[0.0.3]"),
            ("Case Files ~The Wife~", "Case Files ~The Wife~"),
        ];
        for (i, o) in cases {
            assert_eq!(sanitize_component(i), o, "{i:?}");
        }
        assert_eq!(sanitize_component(&"a".repeat(150)).chars().count(), 100);
    }

    #[test]
    fn version_folder_names() {
        assert_eq!(version_folder_name(&pn(Some("0.0.3"), None), "x"), "0.0.3");
        assert_eq!(
            version_folder_name(&pn(Some("0.4"), Some("Demo")), "x"),
            "0.4 Demo"
        );
        assert_eq!(version_folder_name(&pn(None, Some("Alpha")), "x"), "Alpha");
        assert_eq!(
            version_folder_name(&pn(None, None), "Nursey_Clicker_Final"),
            "Nursey_Clicker_Final"
        );
    }

    #[test]
    fn unique_name_cases() {
        let mut t: HashSet<String> = ["2".to_string()].into();
        assert_eq!(unique_name("2", &mut t), ("2 (2)".to_string(), true));
        assert_eq!(unique_name("2", &mut t), ("2 (3)".to_string(), true));
        let mut t: HashSet<String> = ["demo".to_string()].into();
        assert_eq!(unique_name("Demo", &mut t), ("Demo (2)".to_string(), true));
        let mut t = HashSet::new();
        assert_eq!(unique_name("1.0", &mut t), ("1.0".to_string(), false));
    }

    #[test]
    fn unique_file_name_cases() {
        let mut t: HashSet<String> = ["mamatomo.zip".to_string()].into();
        assert_eq!(
            unique_file_name("Mamatomo", ".zip", &mut t),
            ("Mamatomo (2).zip".to_string(), true)
        );
        let mut t: HashSet<String> = ["foo.part1.rar".to_string()].into();
        assert_eq!(
            unique_file_name("Foo", ".part1.rar", &mut t),
            ("Foo (2).part1.rar".to_string(), true)
        );
    }
}
