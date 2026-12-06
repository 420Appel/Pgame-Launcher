//! Update status per game: compares the version of the best main source with the newest local version.
//! Only main sources (`Role::Main`) count; supplementary sites never report an update.

use crate::library::newest_folder;
use crate::manifest::{GameManifest, SourceLink};
use crate::naming::compare_versions;
use crate::scrape::apply::parse_latest_version;
use crate::scrape::model::Role;
use crate::scrape::worker::preference;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum UpdateKind {
    /// The site reports a clearly higher version.
    Newer,
    /// The numbering is not comparable, but the site reports a different version than before.
    Different,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub kind: UpdateKind,
    pub version: String,
    pub local: Option<String>,
    /// The main source that reported the version (the "Download page").
    pub site: String,
    pub url: String,
}

fn same_version(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let t = s.trim();
        t.strip_prefix(['v', 'V'])
            .map(str::trim_start)
            .unwrap_or(t)
            .to_lowercase()
    };
    norm(a) == norm(b)
}

fn best_main_link(m: &GameManifest) -> Option<(&SourceLink, &str)> {
    m.sources
        .iter()
        .filter(|s| Role::of_site(&s.site) == Role::Main)
        .filter_map(|s| s.version.as_deref().map(|v| (s, v)))
        .filter(|(_, v)| !v.trim().is_empty())
        .min_by_key(|(s, _)| preference(&s.site))
}

/// Is there an update? Without a local version, without a main source or without a version at the source: no.
pub fn update_status(m: &GameManifest) -> Option<UpdateInfo> {
    let (link, site_v) = best_main_link(m)?;
    let local = newest_folder(m).and_then(|v| v.version.as_deref())?;
    let kind = match (parse_latest_version(site_v), parse_latest_version(local)) {
        (Some(s), Some(l)) => {
            if compare_versions(&s, &l) == Ordering::Greater {
                UpdateKind::Newer
            } else {
                return None;
            }
        }
        _ => {
            // Not comparable: only report if the version changed since the baseline
            // (Ruling R1). Without a baseline never a label.
            let baseline = link.baseline_version.as_deref()?;
            if same_version(site_v, local) || same_version(site_v, baseline) {
                return None;
            }
            UpdateKind::Different
        }
    };
    Some(UpdateInfo {
        kind,
        version: site_v.to_string(),
        local: Some(local.to_string()),
        site: link.site.clone(),
        url: link.url.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ManifestVersion;
    use crate::model::Engine;

    fn ver(v: &str, added: i64) -> ManifestVersion {
        ManifestVersion {
            folder: v.into(),
            version: Some(v.into()),
            label: None,
            engine: Engine::Unknown,
            launch: None,
            user_override: false,
            added_at: added,
            size_bytes: None,
            last_played: None,
            original_name: None,
            source_archive: None,
            file_count: None,
            playtime_secs: 0,
            extra: Default::default(),
        }
    }

    fn link(site: &str, v: Option<&str>, base: Option<&str>) -> SourceLink {
        SourceLink {
            site: site.into(),
            url: format!("https://{site}.example/g"),
            fetched_at: None,
            version: v.map(Into::into),
            baseline_version: base.map(Into::into),
        }
    }

    fn game(local: Option<&str>, sources: Vec<SourceLink>) -> GameManifest {
        let json = crate::fixtures::game_json("g", "G", "G", Engine::Unknown);
        let mut m: GameManifest = serde_json::from_str(&json).unwrap();
        m.versions.clear();
        if let Some(l) = local {
            m.versions.push(ver(l, 1));
        }
        m.sources = sources;
        m
    }

    #[test]
    fn newer_when_site_higher() {
        let m = game(Some("0.5"), vec![link("f95", Some("v0.6"), None)]);
        let u = update_status(&m).unwrap();
        assert_eq!(u.kind, UpdateKind::Newer);
        assert_eq!(u.version, "v0.6");
        assert_eq!(u.local.as_deref(), Some("0.5"));
        assert_eq!(u.site, "f95");
        assert_eq!(u.url, "https://f95.example/g");
    }

    #[test]
    fn none_when_equal_or_lower() {
        for site in ["0.5", "0.4"] {
            let m = game(Some("0.5"), vec![link("f95", Some(site), None)]);
            assert_eq!(update_status(&m), None, "{site}");
        }
    }

    #[test]
    fn only_main_sites_count() {
        let mut m = game(
            Some("0.13.0.239"),
            vec![
                link("f95", Some("v0.13.0.239"), Some("v0.13.0.239")),
                link("otomi", Some("Ver.1.3"), Some("Ver.1.3")),
                link("dlsite", Some("1.0"), None),
            ],
        );
        assert_eq!(update_status(&m), None);
        m.sources[0].version = Some("v0.14".into());
        let u = update_status(&m).unwrap();
        assert_eq!((u.kind, u.site.as_str()), (UpdateKind::Newer, "f95"));
        // A supplementary site alone never counts.
        let m = game(Some("0.5"), vec![link("dlsite", Some("9.0"), None)]);
        assert_eq!(update_status(&m), None);
    }

    #[test]
    fn different_for_incomparable() {
        let m = game(
            Some("Ep.2 P2"),
            vec![link("f95", Some("Ep.2 P3"), Some("Ep.2 P2"))],
        );
        let u = update_status(&m).unwrap();
        assert_eq!(u.kind, UpdateKind::Different);
        assert_eq!(u.version, "Ep.2 P3");
        let m = game(
            Some("Ep.2 P2"),
            vec![link("f95", Some("Ep.2 P3"), Some("Ep.2 P3"))],
        );
        assert_eq!(update_status(&m), None);
        let m = game(
            Some("Ep.2 P3"),
            vec![link("f95", Some("Ep.2 P3"), Some("Ep.2 P2"))],
        );
        assert_eq!(update_status(&m), None);
    }

    #[test]
    fn kimochi_without_version_no_label() {
        let m = game(Some("0.5"), vec![link("kimochi", None, None)]);
        assert_eq!(update_status(&m), None);
    }

    #[test]
    fn no_sources_no_label() {
        assert_eq!(update_status(&game(Some("0.5"), vec![])), None);
    }

    #[test]
    fn no_local_version_no_label() {
        let m = game(None, vec![link("f95", Some("v0.6"), None)]);
        assert_eq!(update_status(&m), None);
    }

    #[test]
    fn label_disappears_after_import() {
        let mut m = game(Some("0.5"), vec![link("f95", Some("v0.6"), None)]);
        assert!(update_status(&m).is_some());
        m.versions.push(ver("0.6", 2));
        assert_eq!(update_status(&m), None);
    }
}
