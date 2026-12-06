//! Known archive passwords (public site passwords), which the import tries itself before
//! asking the user for a password. They live only in memory; only the user's
//! own list is stored in `settings.json`.

use serde::Serialize;

/// Bundled passwords in trial order, with the site they belong to.
pub const BUILTIN: &[(&str, Option<&str>)] = &[
    ("kimochi.info", Some("kimochi")),
    ("ryuugames.com", Some("ryuugames")),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownPassword {
    pub password: String,
    /// Site label for the built-in passwords; `None` for custom passwords.
    pub site: Option<String>,
}

/// Built-in + custom list, without duplicates, empty lines or invalid characters, in trial order.
pub fn candidates(user: &[String]) -> Vec<KnownPassword> {
    let mut out: Vec<KnownPassword> = Vec::new();
    let all = BUILTIN
        .iter()
        .map(|(p, s)| (p.to_string(), s.map(str::to_string)))
        .chain(user.iter().map(|p| (p.trim().to_string(), None)));
    for (password, site) in all {
        if password.is_empty()
            || !crate::sevenzip::password_valid(&password)
            || out.iter().any(|k| k.password == password)
        {
            continue;
        }
        out.push(KnownPassword { password, site });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_first_then_user_deduped() {
        let user = vec![
            " eigen ".to_string(),
            "kimochi.info".to_string(),
            "".to_string(),
            "bad\"pw".to_string(),
            "eigen".to_string(),
        ];
        let c: Vec<String> = candidates(&user).into_iter().map(|k| k.password).collect();
        assert_eq!(c, vec!["kimochi.info", "ryuugames.com", "eigen"]);
    }

    #[test]
    fn sites_only_on_builtin() {
        let c = candidates(&["x".to_string()]);
        assert_eq!(c[0].site.as_deref(), Some("kimochi"));
        assert_eq!(c.last().unwrap().site, None);
    }
}
