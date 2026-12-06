//! Merging scraped metadata into `game.json` (phase 6, spec §5.1-5.3): roles
//! (primary source, supplementary, images), provenance per field (`fieldSources`) and per tag
//! (`tagSources`), and removing what one source contributed (`unlink_site`).
//!
//! Rules in brief:
//! - `userEdited` always wins; if `tags` is in it, the tag list is frozen for every source.
//! - The primary source of a game is the linked site with role `Main` with the best preference; if
//!   there is none, the supplementary source with the best preference counts as primary source.
//! - A primary source overwrites a field as soon as it has a value for it. A supplementary
//!   source fills empty fields, may replace its own earlier value and that of a supplementary
//!   source with worse preference, but never a field of a primary source or a better source.
//! - A field with a value but without a `fieldSources` line (phase 5) counts as from the primary source.
//! - Tags: stored per source in `tagSources`; `tags` is the union, deduplicated.

use super::apply::{ApplyReport, DownloadedMedia, normalize_site_version, recompute_latest};
use super::model::{Role, ScrapedMeta};
use super::normalize::{is_placeholder_title, usable_source_title};
use super::worker::preference;
use crate::library::update_available;
use crate::manifest::{GameManifest, Media, MetaState, MetaStatus, SourceLink};

/// Outcome of `merge`: the report and the own media files that were replaced
/// or left unused by the change (the caller deletes them after writing).
pub struct Outcome {
    pub report: ApplyReport,
    pub superseded: Vec<String>,
}

fn user_edited(m: &GameManifest, field: &str) -> bool {
    m.user_edited.iter().any(|f| f.eq_ignore_ascii_case(field))
}

/// Manifest key (in `extra`, unknown-tolerant) with the title from before the source replaced the
/// placeholder; `unlink_site` and "Clear metadata" put it back.
pub const TITLE_BEFORE: &str = "titleBefore";

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| c as u32 >= 0x2E80)
}

/// Adds `t` to `altTitles` if it is a (Japanese) title that is not in it yet and
/// is not the current title. Does nothing if the user edited `altTitles`.
fn add_alt_title(m: &mut GameManifest, t: &str) {
    let t = t.trim();
    if t.is_empty()
        || !has_cjk(t)
        || user_edited(m, "altTitles")
        || m.title.eq_ignore_ascii_case(t)
        || m.alt_titles.iter().any(|a| a.eq_ignore_ascii_case(t))
    {
        return;
    }
    m.alt_titles.push(t.to_string());
}

/// `extra` key with per site the last read usable title (site -> title), so that
/// unlinking the source that set the title lets another linked source's title be used.
pub const SOURCE_TITLES: &str = "sourceTitles";

fn record_source_title(m: &mut GameManifest, site: &str, title: &str) {
    let entry = m
        .extra
        .entry(SOURCE_TITLES.to_string())
        .or_insert_with(|| serde_json::Value::Object(Default::default()));
    if let Some(map) = entry.as_object_mut() {
        map.insert(
            site.to_string(),
            serde_json::Value::String(title.to_string()),
        );
    }
}

/// The best title of the remaining linked sources (primary source first, then preference order).
fn best_remaining_title(m: &GameManifest) -> Option<(String, String)> {
    let map = m.extra.get(SOURCE_TITLES)?.as_object()?;
    m.sources
        .iter()
        .filter_map(|s| {
            let t = map.get(&s.site)?.as_str()?.trim();
            (!t.is_empty() && !is_placeholder_title(t)).then(|| (s.site.clone(), t.to_string()))
        })
        .min_by_key(|(site, _)| {
            (
                Role::of_site(site) != Role::Main,
                crate::scrape::worker::preference(site),
            )
        })
}

/// Sets the source's title in place of a placeholder (folder name with only an RJ code) or
/// of a title set by a lesser source. A title typed by the user
/// (`userEdited`) always stays.
fn merge_title(m: &mut GameManifest, report: &mut ApplyReport, ctx: &Ctx, meta: &ScrapedMeta) {
    if user_edited(m, "title") {
        // We keep the source's title anyway (for unlinking another source).
        if let Some(new) = usable_source_title(&meta.title) {
            record_source_title(m, ctx.site, &new);
        }
        return;
    }
    let Some(new) = usable_source_title(&meta.title) else {
        return;
    };
    record_source_title(m, ctx.site, &new);
    let placeholder = is_placeholder_title(&m.title);
    let owned = m
        .field_sources
        .get("title")
        .is_some_and(|owner| may_replace(ctx, owner));
    if placeholder {
        let old = std::mem::replace(&mut m.title, new);
        if !old.trim().is_empty() && !m.extra.contains_key(TITLE_BEFORE) {
            m.extra
                .insert(TITLE_BEFORE.into(), serde_json::Value::String(old));
        }
        mark(m, report, ctx, "title");
    } else if owned {
        if m.title != new {
            let old = std::mem::replace(&mut m.title, new);
            add_alt_title(m, &old);
        }
        mark(m, report, ctx, "title");
    } else if ctx.role == Role::Supplementary {
        // The title comes from elsewhere: DLsite's Japanese original title becomes an alternative title.
        add_alt_title(m, &new);
    }
}

fn non_empty(s: &Option<String>) -> Option<String> {
    s.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn blank(s: &Option<String>) -> bool {
    non_empty(s).is_none()
}

fn clean_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.trim();
        if !t.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(t)) {
            out.push(t.to_string());
        }
    }
    out
}

/// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`; anything else (e.g. "12 Sep, 2025") is not kept.
fn valid_released(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    match b.len() {
        4 => digits(0..4),
        7 => digits(0..4) && b[4] == b'-' && digits(5..7),
        10 => digits(0..4) && b[4] == b'-' && digits(5..7) && b[7] == b'-' && digits(8..10),
        _ => false,
    }
}

/// The primary source: best preference among the `Main` links, otherwise among the supplementary ones.
/// `incoming` is the site that is just arriving (it may not have a link yet). The role always follows
/// from the site id (`Role::of_site`), never from `ScrapedMeta.role`.
fn main_site(m: &GameManifest, incoming: Option<&str>) -> Option<String> {
    let role = Role::of_site;
    let mut sites: Vec<&str> = m.sources.iter().map(|s| s.site.as_str()).collect();
    if let Some(s) = incoming
        && !sites.contains(&s)
    {
        sites.push(s);
    }
    for want in [Role::Main, Role::Supplementary] {
        if let Some(best) = sites
            .iter()
            .filter(|s| role(s) == want)
            .min_by_key(|s| preference(s))
        {
            return Some((*best).to_string());
        }
    }
    None
}

struct Ctx<'a> {
    site: &'a str,
    role: Role,
    /// Is the incoming site the game's primary source?
    is_main: bool,
    /// Who set a value without a `fieldSources` line.
    legacy_owner: Option<String>,
}

/// May the incoming source replace an existing value of `owner`?
fn may_replace(ctx: &Ctx, owner: &str) -> bool {
    if owner == ctx.site || ctx.role == Role::Main || ctx.is_main {
        return true;
    }
    let owner_role = Role::of_site(owner);
    if owner_role == Role::Artwork {
        return ctx.role != Role::Artwork;
    }
    owner_role == Role::Supplementary && preference(owner) > preference(ctx.site)
}

/// May the field be set given the provenance? (User edit and empty input
/// are already handled.)
fn allowed(m: &GameManifest, ctx: &Ctx, field: &str, has_current: bool) -> bool {
    if !has_current {
        return true;
    }
    match m
        .field_sources
        .get(field)
        .cloned()
        .or_else(|| ctx.legacy_owner.clone())
    {
        None => true,
        Some(owner) => may_replace(ctx, &owner),
    }
}

/// Text-field gate: `true` if the field must be set now. `legacy` = the three phase 5 fields,
/// which are always reported as "kept" if the user edited them.
fn gate(
    m: &GameManifest,
    ctx: &Ctx,
    report: &mut ApplyReport,
    field: &str,
    has_new: bool,
    has_current: bool,
    legacy: bool,
) -> bool {
    if user_edited(m, field) {
        if legacy || has_new {
            report.kept_user_edited.push(field.to_string());
        }
        return false;
    }
    has_new && allowed(m, ctx, field, has_current)
}

fn mark(m: &mut GameManifest, report: &mut ApplyReport, ctx: &Ctx, field: &str) {
    m.field_sources
        .insert(field.to_string(), ctx.site.to_string());
    report.fields_set.push(field.to_string());
}

/// `tags` = union of `tagSources`, best source first, deduplicated.
fn rebuild_tags(m: &mut GameManifest) {
    let mut sites: Vec<&String> = m.tag_sources.keys().collect();
    sites.sort_by_key(|s| (preference(s), s.to_string()));
    let mut out: Vec<String> = Vec::new();
    for s in sites {
        for t in &m.tag_sources[s] {
            if !out.iter().any(|o| o.eq_ignore_ascii_case(t)) {
                out.push(t.clone());
            }
        }
    }
    m.tags = out;
}

/// Writes `meta` and the downloaded media in `m` according to the roles and provenance rules.
pub fn merge(
    m: &mut GameManifest,
    meta: &ScrapedMeta,
    dl: &DownloadedMedia,
    checked_at: i64,
) -> Outcome {
    let mut report = ApplyReport::default();
    let site = meta.site.as_str();
    let legacy_owner = main_site(m, None).or_else(|| main_site(m, Some(site)));
    // Sources: one per site.
    // A neatly comparable version, otherwise the raw text (at most 64 characters): the update check
    // reports an "other version" for non-comparable numbering and needs the raw text for that.
    let version = meta.version.as_deref().and_then(normalize_site_version);
    // The baseline stays; an empty one is filled with the site's version.
    let baseline_version = m
        .sources
        .iter()
        .find(|s| s.site == meta.site)
        .and_then(|s| s.baseline_version.clone())
        .or_else(|| version.clone());
    let link = SourceLink {
        site: meta.site.clone(),
        url: meta.url.clone(),
        fetched_at: Some(checked_at),
        version,
        baseline_version,
    };
    match m.sources.iter_mut().find(|s| s.site == meta.site) {
        Some(s) => *s = link,
        None => m.sources.push(link),
    }
    // One source of truth: a forgotten `meta.role` (default = Main) grants no extra rights.
    let role = Role::of_site(site);
    let ctx = Ctx {
        site,
        role,
        is_main: main_site(m, Some(site)).as_deref() == Some(site),
        legacy_owner,
    };
    let artwork = role == Role::Artwork;

    if !artwork {
        let desc = non_empty(&meta.description);
        let has = !blank(&m.description);
        if gate(
            m,
            &ctx,
            &mut report,
            "description",
            desc.is_some(),
            has,
            true,
        ) {
            m.description = desc;
            mark(m, &mut report, &ctx, "description");
        }
        // Tags: frozen if the user edited them; otherwise the source only replaces its own set.
        let tags = clean_tags(&meta.tags);
        if user_edited(m, "tags") {
            report.kept_user_edited.push("tags".into());
        } else if !tags.is_empty() {
            if m.tag_sources.is_empty() && !m.tags.is_empty() {
                // Phase 5 had no provenance: existing tags belong to the then primary source.
                let owner = ctx.legacy_owner.clone().unwrap_or_else(|| site.to_string());
                m.tag_sources.insert(owner, m.tags.clone());
            }
            m.tag_sources.insert(site.to_string(), tags);
            rebuild_tags(m);
            report.fields_set.push("tags".into());
        }
        let dev = non_empty(&meta.developer);
        let has = !blank(&m.developer);
        if gate(m, &ctx, &mut report, "developer", dev.is_some(), has, true) {
            m.developer = dev;
            mark(m, &mut report, &ctx, "developer");
        }
        let publisher = non_empty(&meta.publisher);
        let has = !blank(&m.publisher);
        if gate(
            m,
            &ctx,
            &mut report,
            "publisher",
            publisher.is_some(),
            has,
            false,
        ) {
            m.publisher = publisher;
            mark(m, &mut report, &ctx, "publisher");
        }
        let released = non_empty(&meta.released).filter(|r| valid_released(r));
        let has = !blank(&m.released);
        if gate(
            m,
            &ctx,
            &mut report,
            "released",
            released.is_some(),
            has,
            false,
        ) {
            m.released = released;
            mark(m, &mut report, &ctx, "released");
        }
        let rating = meta.rating.map(|r| r.min(100));
        let has = m.rating.is_some();
        if gate(m, &ctx, &mut report, "rating", rating.is_some(), has, false) {
            m.rating = rating;
            mark(m, &mut report, &ctx, "rating");
        }
        let age = non_empty(&meta.age_rating);
        let has = !blank(&m.age_rating);
        if gate(m, &ctx, &mut report, "ageRating", age.is_some(), has, false) {
            m.age_rating = age;
            mark(m, &mut report, &ctx, "ageRating");
        }
        let alts = clean_tags(&meta.alt_titles);
        let has = !m.alt_titles.is_empty();
        if gate(
            m,
            &ctx,
            &mut report,
            "altTitles",
            !alts.is_empty(),
            has,
            false,
        ) {
            m.alt_titles = alts;
            mark(m, &mut report, &ctx, "altTitles");
        }
    }
    if !artwork {
        merge_title(m, &mut report, &ctx, meta);
    }
    // External IDs have provenance (`fieldSources["externalIds.<key>"]`) and follow the same
    // replacement rules. An id without provenance (e.g. an RJ code from the folder name) belongs to nobody and
    // stays.
    for (k, v) in &meta.external_ids {
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        let key = format!("externalIds.{k}");
        let set = match (m.external_ids.contains_key(k), m.field_sources.get(&key)) {
            (false, _) => true,
            (true, None) => false,
            (true, Some(owner)) => may_replace(&ctx, owner),
        };
        if set {
            m.external_ids.insert(k.clone(), v.to_string());
            m.field_sources.insert(key, site.to_string());
        }
    }

    // Media: a successful download only replaces if the rules allow it, otherwise
    // the old one stays and the fresh file is removed again.
    let old = m.media.clone().unwrap_or_default();
    let mut new = old.clone();
    let media_ok = |m: &GameManifest, field: &str, has_current: bool, only_if_missing: bool| {
        if user_edited(m, field) {
            return false;
        }
        if only_if_missing {
            return !has_current;
        }
        allowed(m, &ctx, field, has_current)
    };
    let mut cover_applied = false;
    // A fallback cover is a copy of the first screenshot (same source URL): it counts as empty,
    // so that a supplementary source or image source with a real cover replaces it.
    let is_fallback = |cover: &Option<String>, url: &Option<String>, shots: &[String]| {
        cover.is_some() && url.is_some() && url.as_ref() == shots.first()
    };
    let old_real_cover =
        old.cover.is_some() && !is_fallback(&old.cover, &old.cover_url, &old.screenshot_urls);
    // A fresh fallback cover may never replace a real cover (not even for a primary source).
    let fresh_fallback = is_fallback(&dl.cover, &dl.cover_url, &dl.screenshot_urls);
    if let Some(f) = &dl.cover
        && !(fresh_fallback && old_real_cover)
        && media_ok(m, "cover", old_real_cover, artwork)
    {
        new.cover = Some(f.clone());
        new.cover_url = dl.cover_url.clone();
        m.field_sources.insert("cover".into(), site.to_string());
        cover_applied = true;
    }
    if let Some(f) = &dl.logo
        && media_ok(m, "logo", old.logo.is_some(), false)
    {
        new.logo = Some(f.clone());
        new.logo_url = dl.logo_url.clone();
        m.field_sources.insert("logo".into(), site.to_string());
    }
    if let Some(f) = &dl.hero
        && media_ok(m, "hero", old.hero.is_some(), false)
    {
        new.hero = Some(f.clone());
        new.hero_url = dl.hero_url.clone();
        m.field_sources.insert("hero".into(), site.to_string());
    }
    // Only replace if the new set is at least as large (or there was nothing yet).
    let replace_shots = !artwork
        && !dl.screenshots.is_empty()
        && (old.screenshots.is_empty() || dl.screenshots.len() >= old.screenshots.len())
        && media_ok(m, "screenshots", !old.screenshots.is_empty(), false);
    if replace_shots {
        new.screenshots = dl.screenshots.clone();
        new.screenshot_urls = dl.screenshot_urls.clone();
        m.field_sources
            .insert("screenshots".into(), site.to_string());
    }
    let names = |md: &Media| -> Vec<String> {
        md.cover
            .iter()
            .chain(&md.logo)
            .chain(&md.hero)
            .chain(&md.screenshots)
            .cloned()
            .collect()
    };
    let fresh: Vec<String> = dl
        .cover
        .iter()
        .chain(&dl.logo)
        .chain(&dl.hero)
        .chain(&dl.screenshots)
        .cloned()
        .collect();
    let kept = names(&new);
    let mut superseded: Vec<String> = Vec::new();
    for f in fresh.iter().chain(&names(&old)) {
        if !kept.contains(f) && !superseded.contains(f) {
            superseded.push(f.clone());
        }
    }
    let used_shots = dl
        .screenshots
        .iter()
        .filter(|f| new.screenshots.contains(f))
        .count();
    if m.media.is_some() || !kept.is_empty() {
        m.media = Some(new);
    }

    recompute_latest(m);
    // A site removed by the user is linked again; the others stay remembered.
    let prev = m.meta_status.take();
    let mut unlinked_sites = prev
        .as_ref()
        .map(|s| s.unlinked_sites.clone())
        .unwrap_or_default();
    unlinked_sites.retain(|s| s != site);
    m.meta_status = Some(match prev {
        // Image sources do not link the game.
        Some(p) if artwork => MetaStatus {
            unlinked_sites,
            ..p
        },
        _ => MetaStatus {
            state: MetaState::Linked,
            checked_at,
            message: None,
            unlinked: false,
            unlinked_sites,
            enrich_message: None,
        },
    });
    report.cover_saved = cover_applied;
    report.screenshots_saved = used_shots;
    report.images_failed = dl.failed;
    report.images_skipped = dl.skipped;
    report.latest_version = m.latest_version.clone();
    report.update_available = update_available(m);
    Outcome { report, superseded }
}

/// Restores the title to what it was before `site` replaced it (the placeholder), unless the
/// user edited the title in the meantime. Also for primary sources.
pub fn restore_title(m: &mut GameManifest, site: &str) {
    if let Some(map) = m
        .extra
        .get_mut(SOURCE_TITLES)
        .and_then(|v| v.as_object_mut())
    {
        map.remove(site);
    }
    if m.field_sources.get("title").is_none_or(|s| s != site) {
        return;
    }
    m.field_sources.remove("title");
    if user_edited(m, "title") {
        m.extra.remove(TITLE_BEFORE);
        return;
    }
    // If another linked source can supply a real title, that becomes the title (with that source
    // as provenance); the placeholder stays in `titleBefore` in case that source is unlinked too.
    if let Some((other, title)) = best_remaining_title(m) {
        if m.title != title {
            let old = std::mem::replace(&mut m.title, title);
            add_alt_title(m, &old);
        }
        m.field_sources.insert("title".into(), other);
        return;
    }
    let before = m.extra.remove(TITLE_BEFORE);
    if let Some(serde_json::Value::String(t)) = before
        && !t.trim().is_empty()
    {
        m.title = t;
    }
}

/// Removes the link with `site`, together with the fields, tags and images whose provenance is that
/// site and which the user did not edit themselves. Returns the own media files
/// that the caller must delete. Only for supplementary and image sources; for
/// a primary source everything stays (phase 5). Fields without provenance always stay.
pub fn unlink_site(m: &mut GameManifest, site: &str) -> Vec<String> {
    m.sources.retain(|s| s.site != site);
    restore_title(m, site);
    // The version belongs to the site that named it: without that source no update notice.
    recompute_latest(m);
    // Unlinking a primary source leaves fields, tags and images in place, as in phase 5.
    if Role::of_site(site) == Role::Main {
        return Vec::new();
    }
    // `true` = the field came from `site` and may go (the provenance line always disappears).
    let take = |m: &mut GameManifest, f: &str| -> bool {
        if m.field_sources.get(f).is_none_or(|s| s != site) {
            return false;
        }
        m.field_sources.remove(f);
        !user_edited(m, f)
    };
    if take(m, "description") {
        m.description = None;
    }
    if take(m, "developer") {
        m.developer = None;
    }
    if take(m, "publisher") {
        m.publisher = None;
    }
    if take(m, "released") {
        m.released = None;
    }
    if take(m, "rating") {
        m.rating = None;
    }
    if take(m, "ageRating") {
        m.age_rating = None;
    }
    if take(m, "altTitles") {
        m.alt_titles.clear();
    }
    if m.tag_sources.remove(site).is_some() && !user_edited(m, "tags") {
        rebuild_tags(m);
    }
    // Only the ids with this site as provenance; ids without provenance stay.
    let owned: Vec<String> = m
        .field_sources
        .iter()
        .filter(|(f, s)| *s == site && f.starts_with("externalIds."))
        .map(|(f, _)| f.clone())
        .collect();
    for f in owned {
        m.field_sources.remove(&f);
        m.external_ids.remove(&f["externalIds.".len()..]);
    }
    let mut remove: Vec<String> = Vec::new();
    let mut md = m.media.take();
    if let Some(media) = md.as_mut() {
        if take(m, "cover") {
            remove.extend(media.cover.take());
            media.cover_url = None;
        }
        if take(m, "logo") {
            remove.extend(media.logo.take());
            media.logo_url = None;
        }
        if take(m, "hero") {
            remove.extend(media.hero.take());
            media.hero_url = None;
        }
        if take(m, "screenshots") {
            remove.append(&mut media.screenshots);
            media.screenshot_urls.clear();
        }
    }
    m.media = md.filter(|x| *x != Media::default());
    remove
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::game_json;
    use crate::model::Engine;

    fn base() -> GameManifest {
        serde_json::from_str(&game_json("g", "Game", "1.0", Engine::Unknown)).unwrap()
    }

    fn meta(site: &str) -> ScrapedMeta {
        ScrapedMeta {
            site: site.into(),
            url: format!("https://{site}.test/x"),
            title: "Game".into(),
            role: Role::of_site(site),
            ..Default::default()
        }
    }

    fn tags(site: &str, t: &[&str]) -> ScrapedMeta {
        ScrapedMeta {
            tags: t.iter().map(|s| s.to_string()).collect(),
            ..meta(site)
        }
    }

    fn run(m: &mut GameManifest, x: &ScrapedMeta) -> Outcome {
        merge(m, x, &DownloadedMedia::default(), 1)
    }

    fn src(m: &GameManifest, f: &str) -> Option<String> {
        m.field_sources.get(f).cloned()
    }

    fn titled(site: &str, title: &str) -> ScrapedMeta {
        ScrapedMeta {
            title: title.into(),
            ..meta(site)
        }
    }

    fn placeholder() -> GameManifest {
        let mut m = base();
        m.title = "[Kimochi] RJ01386981".into();
        m
    }

    #[test]
    fn source_title_replaces_placeholder() {
        let mut m = placeholder();
        run(&mut m, &titled("otomi", "Ojisan Escape! (RJ01386981)"));
        assert_eq!(m.title, "Ojisan Escape!");
        assert_eq!(src(&m, "title").as_deref(), Some("otomi"));
        assert_eq!(m.extra["titleBefore"], "[Kimochi] RJ01386981");
        // A real title is not "improved" by a next source with equal rights.
        run(&mut m, &titled("dlsite", "おじさんえすけーぷ"));
        assert_eq!(m.title, "Ojisan Escape!");
        assert_eq!(m.alt_titles, ["おじさんえすけーぷ"]);
        // A title that is only a code is never used.
        let mut m = placeholder();
        run(&mut m, &titled("otomi", "[Kimochi] RJ01386981"));
        assert_eq!(m.title, "[Kimochi] RJ01386981");
        assert_eq!(src(&m, "title"), None);
        // A normal title also stays with a good source.
        let mut m = base();
        run(&mut m, &titled("otomi", "Iets Anders"));
        assert_eq!(m.title, "Game");
    }

    #[test]
    fn main_source_title_beats_supplementary_title() {
        let mut m = placeholder();
        run(&mut m, &titled("dlsite", "おじさんえすけーぷ"));
        assert_eq!(m.title, "おじさんえすけーぷ");
        run(&mut m, &titled("otomi", "Ojisan Escape"));
        assert_eq!(m.title, "Ojisan Escape");
        assert_eq!(src(&m, "title").as_deref(), Some("otomi"));
        assert_eq!(m.alt_titles, ["おじさんえすけーぷ"]);
        assert_eq!(m.extra["titleBefore"], "[Kimochi] RJ01386981");
    }

    #[test]
    fn user_edited_title_never_replaced() {
        let mut m = placeholder();
        m.user_edited = vec!["title".into()];
        run(&mut m, &titled("otomi", "Ojisan Escape"));
        assert_eq!(m.title, "[Kimochi] RJ01386981");
        assert_eq!(src(&m, "title"), None);
    }

    #[test]
    fn unlink_takes_the_best_remaining_source_title_before_the_placeholder() {
        let mut m = placeholder();
        run(&mut m, &titled("dlsite", "おじさんえすけーぷ"));
        run(&mut m, &titled("otomi", "Ojisan Escape"));
        assert_eq!(m.title, "Ojisan Escape");
        assert_eq!(m.sources.len(), 2);
        unlink_site(&mut m, "otomi");
        assert_eq!(m.title, "おじさんえすけーぷ");
        assert_eq!(src(&m, "title").as_deref(), Some("dlsite"));
        // If the last source is also unlinked, the placeholder comes back.
        unlink_site(&mut m, "dlsite");
        assert_eq!(m.title, "[Kimochi] RJ01386981");
        assert_eq!(src(&m, "title"), None);
        assert!(!m.extra.contains_key("titleBefore"));
    }

    #[test]
    fn unlink_restores_placeholder_title() {
        for site in ["otomi", "dlsite"] {
            let mut m = placeholder();
            run(&mut m, &titled(site, "Ojisan Escape"));
            assert_eq!(m.title, "Ojisan Escape");
            unlink_site(&mut m, site);
            assert_eq!(m.title, "[Kimochi] RJ01386981", "{site}");
            assert_eq!(src(&m, "title"), None);
            assert!(!m.extra.contains_key("titleBefore"));
        }
        // After a user edit the new title stays.
        let mut m = placeholder();
        run(&mut m, &titled("otomi", "Ojisan Escape"));
        m.title = "Mijn titel".into();
        m.user_edited.push("title".into());
        unlink_site(&mut m, "otomi");
        assert_eq!(m.title, "Mijn titel");
    }

    #[test]
    fn supplementary_fills_only_empty() {
        let mut m = base();
        run(
            &mut m,
            &ScrapedMeta {
                developer: Some("F95Dev".into()),
                ..meta("f95")
            },
        );
        run(
            &mut m,
            &ScrapedMeta {
                developer: Some("DlDev".into()),
                description: Some("Uit DLsite".into()),
                ..meta("dlsite")
            },
        );
        assert_eq!(m.developer.as_deref(), Some("F95Dev"));
        assert_eq!(m.description.as_deref(), Some("Uit DLsite"));
        assert_eq!(src(&m, "description").as_deref(), Some("dlsite"));
        assert_eq!(src(&m, "developer").as_deref(), Some("f95"));
    }

    #[test]
    fn main_refresh_overrides_supplementary_only_with_value() {
        let desc = |site: &str, d: Option<&str>| ScrapedMeta {
            description: d.map(str::to_string),
            ..meta(site)
        };
        let mut m = base();
        run(&mut m, &desc("f95", None));
        run(&mut m, &desc("dlsite", Some("dl")));
        assert_eq!(m.description.as_deref(), Some("dl"));
        // Primary source without value: the supplement stays.
        run(&mut m, &desc("f95", None));
        assert_eq!(m.description.as_deref(), Some("dl"));
        assert_eq!(src(&m, "description").as_deref(), Some("dlsite"));
        // Primary source with value wins.
        run(&mut m, &desc("f95", Some("f95 tekst")));
        assert_eq!(m.description.as_deref(), Some("f95 tekst"));
        assert_eq!(src(&m, "description").as_deref(), Some("f95"));
        // A supplementary source no longer overwrites the primary source's field.
        run(&mut m, &desc("dlsite", Some("dl2")));
        assert_eq!(m.description.as_deref(), Some("f95 tekst"));
    }

    #[test]
    fn tags_union_and_per_source_replace() {
        let mut m = base();
        run(&mut m, &tags("f95", &["A", "B"]));
        run(&mut m, &tags("vndb", &["b", "C"]));
        assert_eq!(m.tags, ["A", "B", "C"]);
        run(&mut m, &tags("vndb", &["D"]));
        assert_eq!(m.tags, ["A", "B", "D"]);
        assert_eq!(m.tag_sources["f95"], ["A", "B"]);
        assert_eq!(m.tag_sources["vndb"], ["D"]);
        // A primary source only replaces its own set.
        run(&mut m, &tags("f95", &["A", "E"]));
        assert_eq!(m.tags, ["A", "E", "D"]);
    }

    #[test]
    fn user_edited_tags_frozen() {
        let mut m = base();
        m.tags = vec!["mijn".into()];
        m.user_edited = vec!["tags".into()];
        let o = run(&mut m, &tags("f95", &["A"]));
        run(&mut m, &tags("vndb", &["B"]));
        assert_eq!(m.tags, ["mijn"]);
        assert!(m.tag_sources.is_empty());
        assert_eq!(o.report.kept_user_edited, ["tags"]);
        // Removing also leaves the list untouched.
        unlink_site(&mut m, "vndb");
        assert_eq!(m.tags, ["mijn"]);
    }

    #[test]
    fn better_supplementary_wins_regardless_of_order() {
        for order in [["vndb", "dlsite"], ["dlsite", "vndb"]] {
            let mut m = base();
            for s in order {
                run(
                    &mut m,
                    &ScrapedMeta {
                        released: Some(format!("2020-01-0{}", if s == "vndb" { 1 } else { 2 })),
                        ..meta(s)
                    },
                );
            }
            assert_eq!(m.released.as_deref(), Some("2020-01-02"), "{order:?}");
            assert_eq!(src(&m, "released").as_deref(), Some("dlsite"));
        }
    }

    #[test]
    fn promoted_supplementary_demoted_by_main() {
        let mut m = base();
        run(
            &mut m,
            &ScrapedMeta {
                description: Some("dl desc".into()),
                developer: Some("dl dev".into()),
                ..meta("dlsite")
            },
        );
        // Without a primary source dlsite fills as primary source.
        assert_eq!(src(&m, "developer").as_deref(), Some("dlsite"));
        run(
            &mut m,
            &ScrapedMeta {
                description: Some("f95 desc".into()),
                ..meta("f95")
            },
        );
        assert_eq!(m.description.as_deref(), Some("f95 desc"));
        assert_eq!(
            m.developer.as_deref(),
            Some("dl dev"),
            "f95 had geen waarde"
        );
        // dlsite is now supplementary and no longer overwrites the f95 text.
        run(
            &mut m,
            &ScrapedMeta {
                description: Some("dl nieuw".into()),
                developer: Some("dl dev 2".into()),
                ..meta("dlsite")
            },
        );
        assert_eq!(m.description.as_deref(), Some("f95 desc"));
        assert_eq!(
            m.developer.as_deref(),
            Some("dl dev 2"),
            "eigen veld mag vervangen"
        );
    }

    #[test]
    fn baseline_set_on_link_and_kept_on_refresh() {
        let mut m = base();
        let with_version = |v: &str| ScrapedMeta {
            version: Some(v.into()),
            ..meta("f95")
        };
        run(&mut m, &with_version("v1"));
        let link = &m.sources[0];
        assert_eq!(link.version.as_deref(), Some("1"));
        assert_eq!(link.baseline_version, link.version);
        // A next refresh leaves the baseline in place.
        run(&mut m, &with_version("v2"));
        assert_eq!(m.sources[0].version.as_deref(), Some("2"));
        assert_eq!(m.sources[0].baseline_version.as_deref(), Some("1"));
    }

    #[test]
    fn legacy_values_without_provenance_belong_to_main() {
        let mut m = base();
        m.sources.push(SourceLink {
            site: "otomi".into(),
            url: "https://otomi.test".into(),
            fetched_at: Some(1),
            version: None,
            baseline_version: None,
        });
        m.description = Some("oud".into());
        m.tags = vec!["x".into()];
        run(
            &mut m,
            &ScrapedMeta {
                description: Some("dl".into()),
                tags: vec!["y".into()],
                ..meta("dlsite")
            },
        );
        assert_eq!(m.description.as_deref(), Some("oud"));
        assert_eq!(m.tags, ["x", "y"]);
        assert_eq!(m.tag_sources["otomi"], ["x"]);
        assert_eq!(m.tag_sources["dlsite"], ["y"]);
    }

    #[test]
    fn unlink_supplementary_keeps_user_edited() {
        let mut m = base();
        run(
            &mut m,
            &ScrapedMeta {
                developer: Some("Dev".into()),
                tags: vec!["A".into()],
                ..meta("f95")
            },
        );
        run(
            &mut m,
            &ScrapedMeta {
                description: Some("dl".into()),
                publisher: Some("Pub".into()),
                released: Some("2021".into()),
                tags: vec!["B".into()],
                external_ids: [("rj".to_string(), "RJ1".to_string())].into(),
                ..meta("dlsite")
            },
        );
        m.user_edited = vec!["description".into()];
        let rm = unlink_site(&mut m, "dlsite");
        assert!(rm.is_empty());
        assert_eq!(
            m.description.as_deref(),
            Some("dl"),
            "gebruikersveld blijft"
        );
        assert_eq!(m.publisher, None);
        assert_eq!(m.released, None);
        assert_eq!(m.tags, ["A"]);
        assert_eq!(m.developer.as_deref(), Some("Dev"));
        assert!(m.external_ids.is_empty());
        assert!(m.sources.iter().all(|s| s.site != "dlsite"));
        assert!(!m.field_sources.values().any(|s| s == "dlsite"));
    }

    #[test]
    fn unlink_returns_own_media_of_that_site() {
        let mut m = base();
        let dl = DownloadedMedia {
            cover: Some("cover-1.png".into()),
            cover_url: Some("https://i/c".into()),
            screenshots: vec!["shot-01-1.png".into()],
            screenshot_urls: vec!["https://i/s".into()],
            ..Default::default()
        };
        merge(&mut m, &meta("dlsite"), &dl, 1);
        let art = DownloadedMedia {
            logo: Some("logo-1.png".into()),
            logo_url: Some("https://i/l".into()),
            ..Default::default()
        };
        merge(&mut m, &meta("sgdb"), &art, 2);
        let mut rm = unlink_site(&mut m, "dlsite");
        rm.sort();
        assert_eq!(rm, ["cover-1.png", "shot-01-1.png"]);
        let md = m.media.as_ref().unwrap();
        assert_eq!(md.logo.as_deref(), Some("logo-1.png"));
        assert_eq!(md.cover, None);
        assert!(md.screenshots.is_empty() && md.screenshot_urls.is_empty());
        assert_eq!(unlink_site(&mut m, "sgdb"), ["logo-1.png"]);
        assert_eq!(m.media, None);
    }

    #[test]
    fn artwork_sets_logo_hero_and_cover_only_if_missing() {
        let mut m = base();
        let art = DownloadedMedia {
            cover: Some("cover-a.png".into()),
            cover_url: Some("https://i/a".into()),
            logo: Some("logo-1.png".into()),
            hero: Some("hero-1.png".into()),
            ..Default::default()
        };
        // Without a cover: sgdb sets cover, logo and hero; text fields stay untouched.
        let o = merge(
            &mut m,
            &ScrapedMeta {
                description: Some("hoort niet".into()),
                tags: vec!["t".into()],
                ..meta("sgdb")
            },
            &art,
            1,
        );
        let md = m.media.clone().unwrap();
        assert_eq!(md.cover.as_deref(), Some("cover-a.png"));
        assert_eq!(md.logo.as_deref(), Some("logo-1.png"));
        assert_eq!(md.hero.as_deref(), Some("hero-1.png"));
        assert!(o.superseded.is_empty());
        assert_eq!(m.description, None);
        assert!(m.tags.is_empty());
        // An existing cover stays; the fresh sgdb cover goes away, logo is replaced.
        let art2 = DownloadedMedia {
            cover: Some("cover-b.png".into()),
            logo: Some("logo-2.png".into()),
            ..Default::default()
        };
        let o = merge(&mut m, &meta("sgdb"), &art2, 2);
        let md = m.media.clone().unwrap();
        assert_eq!(md.cover.as_deref(), Some("cover-a.png"));
        assert_eq!(md.logo.as_deref(), Some("logo-2.png"));
        let mut s = o.superseded;
        s.sort();
        assert_eq!(s, ["cover-b.png", "logo-1.png"]);
        // A real source does replace the sgdb cover.
        let real = DownloadedMedia {
            cover: Some("cover-c.png".into()),
            ..Default::default()
        };
        let o = merge(&mut m, &meta("f95"), &real, 3);
        assert_eq!(m.media.unwrap().cover.as_deref(), Some("cover-c.png"));
        assert_eq!(o.superseded, ["cover-a.png"]);
    }

    fn fallback_media() -> DownloadedMedia {
        DownloadedMedia {
            cover: Some("cover-fb.png".into()),
            cover_url: Some("https://i/s1".into()),
            screenshots: vec!["shot-01.png".into()],
            screenshot_urls: vec!["https://i/s1".into()],
            ..Default::default()
        }
    }

    #[test]
    fn real_supplementary_cover_replaces_fallback_cover() {
        let mut m = base();
        merge(&mut m, &meta("ryuu"), &fallback_media(), 1);
        let dl = DownloadedMedia {
            cover: Some("cover-dl.png".into()),
            cover_url: Some("https://img.dlsite.jp/c".into()),
            ..Default::default()
        };
        let o = merge(&mut m, &meta("dlsite"), &dl, 2);
        let md = m.media.clone().unwrap();
        assert_eq!(md.cover.as_deref(), Some("cover-dl.png"));
        assert_eq!(md.screenshots, ["shot-01.png"]);
        assert_eq!(src(&m, "cover").as_deref(), Some("dlsite"));
        assert_eq!(o.superseded, ["cover-fb.png"]);
        assert!(o.report.cover_saved);
        // A primary source without a cover (refresh) leaves the real dlsite cover in place.
        let o = merge(&mut m, &meta("ryuu"), &DownloadedMedia::default(), 3);
        assert_eq!(
            m.media.clone().unwrap().cover.as_deref(),
            Some("cover-dl.png")
        );
        assert!(o.superseded.is_empty());
        // ... and a fresh fallback cover from the primary source does not replace it.
        let fb = DownloadedMedia {
            cover: Some("cover-fb2.png".into()),
            ..fallback_media()
        };
        let o = merge(&mut m, &meta("ryuu"), &fb, 4);
        assert_eq!(m.media.unwrap().cover.as_deref(), Some("cover-dl.png"));
        assert!(o.superseded.contains(&"cover-fb2.png".to_string()));
    }

    #[test]
    fn real_main_cover_is_kept_over_supplementary() {
        let mut m = base();
        let f95 = DownloadedMedia {
            cover: Some("cover-f95.png".into()),
            cover_url: Some("https://i/f95".into()),
            screenshots: vec!["shot-01.png".into()],
            screenshot_urls: vec!["https://i/s1".into()],
            ..Default::default()
        };
        merge(&mut m, &meta("f95"), &f95, 1);
        let dl = DownloadedMedia {
            cover: Some("cover-dl.png".into()),
            cover_url: Some("https://img.dlsite.jp/c".into()),
            ..Default::default()
        };
        let o = merge(&mut m, &meta("dlsite"), &dl, 2);
        assert_eq!(
            m.media.clone().unwrap().cover.as_deref(),
            Some("cover-f95.png")
        );
        assert_eq!(src(&m, "cover").as_deref(), Some("f95"));
        assert_eq!(o.superseded, ["cover-dl.png"]);
    }

    #[test]
    fn supplementary_cover_does_not_replace_main_cover() {
        let mut m = base();
        let dl = |c: &str| DownloadedMedia {
            cover: Some(c.into()),
            ..Default::default()
        };
        merge(&mut m, &meta("f95"), &dl("a.png"), 1);
        let o = merge(&mut m, &meta("dlsite"), &dl("b.png"), 2);
        assert_eq!(m.media.unwrap().cover.as_deref(), Some("a.png"));
        assert_eq!(o.superseded, ["b.png"]);
        assert!(!o.report.cover_saved);
    }

    #[test]
    fn old_manifest_round_trips_unchanged() {
        let src = r#"{"schema":1,"id":"i","title":"T","addedAt":1,"versions":[
            {"folder":"1","version":"1","label":null,"engine":"unknown","addedAt":2}],
            "tags":["a"],"description":"d","developer":"x"}"#;
        let m: GameManifest = serde_json::from_str(src).unwrap();
        let json = crate::manifest::to_json(&m);
        for k in [
            "altTitles",
            "publisher",
            "released",
            "rating",
            "ageRating",
            "externalIds",
            "fieldSources",
            "tagSources",
        ] {
            assert!(!json.contains(&format!("\"{k}\"")), "{k}");
        }
        assert_eq!(serde_json::from_str::<GameManifest>(&json).unwrap(), m);
    }

    #[test]
    fn new_fields_and_validation() {
        let mut m = base();
        run(
            &mut m,
            &ScrapedMeta {
                released: Some("12 Sep, 2025".into()),
                rating: Some(250),
                alt_titles: vec!["日本語".into(), "日本語".into()],
                age_rating: Some("R18".into()),
                ..meta("vndb")
            },
        );
        assert_eq!(m.released, None, "ongeldige datum niet bewaard");
        assert_eq!(m.rating, Some(100));
        assert_eq!(m.alt_titles, ["日本語"]);
        assert_eq!(m.age_rating.as_deref(), Some("R18"));
        assert_eq!(src(&m, "altTitles").as_deref(), Some("vndb"));
        let json = crate::manifest::to_json(&m);
        assert_eq!(serde_json::from_str::<GameManifest>(&json).unwrap(), m);
        assert!(
            valid_released("2024") && valid_released("2024-05") && valid_released("2024-05-06")
        );
        assert!(!valid_released("24-05") && !valid_released("2024/05/06"));
    }

    #[test]
    fn missing_role_gives_no_main_rights() {
        let mut m = base();
        run(
            &mut m,
            &ScrapedMeta {
                description: Some("f95".into()),
                ..meta("f95")
            },
        );
        run(
            &mut m,
            &ScrapedMeta {
                site: "dlsite".into(),
                url: "https://dlsite.test".into(),
                description: Some("dl".into()),
                ..Default::default()
            },
        );
        assert_eq!(m.description.as_deref(), Some("f95"));
    }

    #[test]
    fn unlink_main_keeps_everything() {
        let mut m = base();
        let dl = DownloadedMedia {
            cover: Some("cover-1.png".into()),
            ..Default::default()
        };
        merge(
            &mut m,
            &ScrapedMeta {
                description: Some("d".into()),
                tags: vec!["A".into()],
                ..meta("f95")
            },
            &dl,
            1,
        );
        run(
            &mut m,
            &ScrapedMeta {
                publisher: Some("P".into()),
                tags: vec!["B".into()],
                ..meta("dlsite")
            },
        );
        assert!(unlink_site(&mut m, "f95").is_empty());
        assert_eq!(m.description.as_deref(), Some("d"));
        assert_eq!(m.tags, ["A", "B"]);
        assert_eq!(
            m.media.as_ref().unwrap().cover.as_deref(),
            Some("cover-1.png")
        );
        assert!(m.sources.iter().all(|s| s.site != "f95"));
        // Unlinking a supplementary source only removes its own stuff.
        assert!(unlink_site(&mut m, "dlsite").is_empty());
        assert_eq!(m.publisher, None);
        assert_eq!(m.tags, ["A"]);
        assert_eq!(m.description.as_deref(), Some("d"));
    }

    #[test]
    fn external_ids_have_provenance() {
        let ids = |site: &str, kv: &[(&str, &str)]| ScrapedMeta {
            external_ids: kv
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..meta(site)
        };
        let mut m = base();
        // Id from the folder name: no provenance.
        m.external_ids.insert("rj".into(), "RJ1".into());
        run(&mut m, &ids("f95", &[("vndb", "v1")]));
        run(&mut m, &ids("dlsite", &[("rj", "RJ9"), ("egs", "7")]));
        assert_eq!(m.external_ids["rj"], "RJ1", "id zonder herkomst blijft");
        assert_eq!(m.external_ids["egs"], "7");
        // A supplementary source does not overwrite an id of the primary source; the primary source does its own.
        run(&mut m, &ids("vndb", &[("vndb", "v2"), ("egs", "8")]));
        assert_eq!(m.external_ids["vndb"], "v1");
        assert_eq!(m.external_ids["egs"], "7", "dlsite is beter dan vndb");
        run(&mut m, &ids("f95", &[("egs", "9")]));
        assert_eq!(m.external_ids["egs"], "9");
        // Unlinking removes exactly the own ids.
        run(&mut m, &ids("vndb", &[("fanza", "f1")]));
        unlink_site(&mut m, "vndb");
        assert!(!m.external_ids.contains_key("fanza"));
        assert_eq!(m.external_ids["vndb"], "v1");
        assert_eq!(m.external_ids["rj"], "RJ1");
        unlink_site(&mut m, "dlsite");
        assert_eq!(m.external_ids["rj"], "RJ1", "mapnaam-id blijft");
    }
}
