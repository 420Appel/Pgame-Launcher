//! ErogameScape (supplementary source): metadata via the site's public SQL form
//! (`POST .../sql_for_erogamer_form.php`, field `sql`; the response is an HTML table). Ported
//! from the MIT plugin minuspiral/playnite-with-erogamescape (see `THIRD_PARTY_LICENSES.md`).
//!
//! Security (SQL injection is the biggest risk here): there are only fixed templates with
//! exactly one placeholder. It is filled exclusively with `sql_literal` / `like_literal`
//! (a safe text literal) or with an integer from a parsed `u32`. Nothing else is
//! ever pasted into a query.

use super::fetch::{Body, MAX_PAGE_BYTES, Request};
use super::matching::Local;
use super::normalize::title_key;
use super::{Candidate, Fetcher, MetaSource, Role, ScrapeError, ScrapedMeta, sel, text_of};
use super::{push_unique, url_on_domain};
use scraper::Html;
use std::collections::BTreeMap;

const DOMAIN: &str = "erogamescape.dyndns.org";
const ENDPOINT: &str =
    "https://erogamescape.dyndns.org/~ap2/ero/toukei_kaiseki/sql_for_erogamer_form.php";
const GAME_URL: &str = "https://erogamescape.dyndns.org/~ap2/ero/toukei_kaiseki/game.php?game=";
const PLACEHOLDER: &str = "{}";
const MAX_QUERIES: usize = 2;
const MAX_TAGS: usize = 25;
const MIN_TAG_COUNT: u32 = 2;
/// Tag groups we adopt: genre, background, tendency.
const TAG_GROUPS: [&str; 3] = ["ジャンル", "背景", "傾向"];

/// Search by name; the placeholder is filled with `like_literal`.
const SEARCH_SQL: &str = "SELECT g.id, g.gamename, g.furigana, g.sellday, g.median, g.count2, b.brandname, g.dlsite_id FROM gamelist g LEFT JOIN brandlist b ON g.brandname = b.id WHERE g.gamename LIKE '%' || {} || '%' ESCAPE '!' ORDER BY g.count2 DESC LIMIT 30";
/// Details by id; the placeholder is filled with an integer.
const DETAIL_SQL: &str = "SELECT g.id, g.gamename, g.furigana, g.sellday, g.median, g.average2, g.count2, g.dmm, g.genre, g.shoukai, g.dlsite_id, g.dlsite_domain, g.erogame, b.brandname, b.url FROM gamelist g LEFT JOIN brandlist b ON g.brandname = b.id WHERE g.id = {}";
/// Tags by game id (only the groups in `TAG_GROUPS`, at least `MIN_TAG_COUNT` votes). The
/// group names and the lower bound are fixed constants (the names go through `sql_literal`); the
/// only placeholder is the id.
const TAGS_SQL: &str = "SELECT pl.name, pg.name AS grp, pt.count AS cnt FROM povgroups_toukei pt JOIN povlist pl ON pt.pov = pl.id JOIN povgroups pg ON pl.povgroup = pg.id WHERE pt.game = {} AND pg.name IN (<GROUPS>) AND pt.count >= <MIN> ORDER BY pt.count DESC";
/// Series by game id.
const SERIES_SQL: &str = "SELECT gg.gamegroupname AS name FROM belong_to_gamegroup_list bl JOIN gamegrouplist gg ON bl.gamegroup = gg.id WHERE bl.game = {}";

pub struct Egs;

/// Safe SQL text literal. Pure ASCII without backslash or control characters: between single
/// quotes, with `'` doubled. Everything else (the server rejects non-ASCII, and a
/// backslash can escape with some server settings):
/// `convert_from(decode('<hex>','hex'),'UTF8')`.
pub fn sql_literal(s: &str) -> String {
    let plain = s
        .chars()
        .all(|c| c.is_ascii() && c != '\\' && !c.is_ascii_control());
    if plain {
        return format!("'{}'", s.replace('\'', "''"));
    }
    let hex: String = s.bytes().map(|b| format!("{b:02x}")).collect();
    format!("convert_from(decode('{hex}','hex'),'UTF8')")
}

/// Like `sql_literal`, but the LIKE wildcards (`%`, `_`) and the escape character `!`
/// itself are first escaped with `!` (matches `ESCAPE '!'` in `SEARCH_SQL`).
pub fn like_literal(s: &str) -> String {
    let mut esc = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '!') {
            esc.push('!');
        }
        esc.push(c);
    }
    sql_literal(&esc)
}

/// Fills the (only) placeholder of a template. `replacen` does not rescan the inserted text,
/// so a `{}` in the input just stays text.
fn fill(template: &str, value: &str) -> String {
    debug_assert_eq!(template.matches(PLACEHOLDER).count(), 1);
    template.replacen(PLACEHOLDER, value, 1)
}

fn search_sql(keyword: &str) -> String {
    fill(SEARCH_SQL, &like_literal(keyword))
}

fn detail_sql(id: u32) -> String {
    fill(DETAIL_SQL, &id.to_string())
}

fn tags_sql(id: u32) -> String {
    let groups: Vec<String> = TAG_GROUPS.iter().map(|g| sql_literal(g)).collect();
    fill(TAGS_SQL, &id.to_string())
        .replacen("<GROUPS>", &groups.join(", "), 1)
        .replacen("<MIN>", &MIN_TAG_COUNT.to_string(), 1)
}

fn series_sql(id: u32) -> String {
    fill(SERIES_SQL, &id.to_string())
}

/// An EGS id: ASCII digits only, fits in a `u32`.
fn parse_id(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() || s.len() > 9 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn game_url(id: u32) -> String {
    format!("{GAME_URL}{id}")
}

fn id_of_url(url: &str) -> Option<u32> {
    if !url_on_domain(url, DOMAIN) {
        return None;
    }
    let u = reqwest::Url::parse(url).ok()?;
    let (_, v) = u.query_pairs().find(|(k, _)| k == "game")?;
    parse_id(&v)
}

type Row = BTreeMap<String, String>;

/// Reads the first table of the response: first row = column names (without `g.` prefix,
/// lowercase), each following row a map column -> text. Tolerant: no table = no rows.
fn parse_table(html: &str) -> Vec<Row> {
    let doc = Html::parse_document(html);
    let (tr, cell) = (sel("tr"), sel("th, td"));
    let Some(table) = doc.select(&sel("table")).next() else {
        return Vec::new();
    };
    let mut rows = table.select(&tr);
    let Some(head) = rows.next() else {
        return Vec::new();
    };
    let names: Vec<String> = head
        .select(&cell)
        .map(|c| {
            let t = text_of(c).to_lowercase();
            t.rsplit('.').next().unwrap_or("").to_string()
        })
        .collect();
    rows.map(|r| {
        names
            .iter()
            .cloned()
            .zip(r.select(&cell).map(text_of))
            .collect::<Row>()
    })
    .collect()
}

fn col<'a>(r: &'a Row, name: &str) -> Option<&'a str> {
    r.get(name).map(|s| s.trim()).filter(|s| !s.is_empty())
}

/// RJ/VJ/BJ code from `dlsite_id`.
fn dlsite_code(r: &Row) -> Option<String> {
    let c = col(r, "dlsite_id")?.to_uppercase();
    let digits = c.get(2..)?;
    (matches!(c.get(..2)?, "RJ" | "VJ" | "BJ")
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit()))
    .then_some(c)
}

fn alnum_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Only a full date (YYYY-MM-DD) counts.
fn date_of(r: &Row) -> Option<String> {
    let s = col(r, "sellday")?;
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    Some(s.to_string())
}

/// Converts the detail row, with the tags/series from the separate queries.
fn parse_game(r: &Row, tags: &[Row], series: &[Row]) -> Result<ScrapedMeta, ScrapeError> {
    let title = col(r, "gamename")
        .ok_or_else(|| ScrapeError::Layout("title".into()))?
        .to_string();
    let id = col(r, "id")
        .and_then(parse_id)
        .ok_or_else(|| ScrapeError::Layout("title".into()))?;
    let mut external_ids = BTreeMap::new();
    external_ids.insert("egs".to_string(), id.to_string());
    if let Some(rj) = dlsite_code(r) {
        external_ids.insert("rj".to_string(), rj);
    }
    let mut counted: Vec<(u32, &str)> = tags
        .iter()
        .filter_map(|t| {
            let n = col(t, "name")?;
            let c: u32 = col(t, "cnt")?.parse().ok()?;
            let g = col(t, "grp")?;
            (c >= MIN_TAG_COUNT && TAG_GROUPS.contains(&g)).then_some((c, n))
        })
        .collect();
    counted.sort_by_key(|&(c, _)| std::cmp::Reverse(c));
    let mut out_tags: Vec<String> = Vec::new();
    for (_, n) in counted {
        push_unique(&mut out_tags, n.to_string());
    }
    for s in series {
        if let Some(n) = col(s, "name") {
            push_unique(&mut out_tags, n.to_string());
        }
    }
    out_tags.truncate(MAX_TAGS);
    let brand = col(r, "brandname").map(str::to_string);
    let alt_titles = col(r, "furigana")
        .filter(|f| *f != title)
        .map(|f| vec![f.to_string()])
        .unwrap_or_default();
    Ok(ScrapedMeta {
        site: "egs".into(),
        url: game_url(id),
        title,
        developer: brand.clone(),
        publisher: brand,
        description: col(r, "shoukai").map(str::to_string),
        tags: out_tags,
        released: date_of(r),
        alt_titles,
        role: Role::Supplementary,
        rating: col(r, "median")
            .and_then(|m| m.parse::<f64>().ok())
            .map(|m| m.round().clamp(0.0, 100.0) as u8),
        external_ids,
        ..ScrapedMeta::default()
    })
}

/// Candidates from the search rows. Only a row with a normalized equal title (name or
/// furigana) and an equal brand (= developer) gets a `raw_title` and can thus become `Sure`;
/// a `dlsite_id` equal to the game's RJ code does so via `rj_code`.
fn candidates_of(local: &Local, rows: &[Row]) -> Vec<Candidate> {
    let local_key = title_key(local.title);
    let local_dev = local.developer.map(alnum_key).filter(|d| !d.is_empty());
    let mut out = Vec::new();
    for r in rows {
        let (Some(id), Some(name)) = (col(r, "id").and_then(parse_id), col(r, "gamename")) else {
            continue;
        };
        let brand = col(r, "brandname");
        let title_match = !local_key.is_empty()
            && std::iter::once(name)
                .chain(col(r, "furigana"))
                .any(|t| title_key(t) == local_key);
        let dev_match = matches!((&local_dev, brand), (Some(ld), Some(b)) if alnum_key(b) == *ld);
        out.push(Candidate {
            site: "egs".into(),
            title: name.to_string(),
            url: game_url(id),
            thumb: None,
            developer: brand.map(str::to_string),
            version: None,
            rj_code: dlsite_code(r),
            raw_title: (title_match && dev_match).then(|| name.to_string()),
        });
    }
    out
}

impl Egs {
    fn query(&self, sql: String, f: &dyn Fetcher) -> Result<Vec<Row>, ScrapeError> {
        let req = Request {
            method: "POST",
            body: Body::Form(vec![("sql".to_string(), sql)]),
            ..Request::get(ENDPOINT)
        };
        let (html, _) = f.send(&req, MAX_PAGE_BYTES)?;
        // No table = no SQL response (form changed or error page).
        if !html.to_lowercase().contains("<table") {
            return Err(ScrapeError::Layout("title".into()));
        }
        Ok(parse_table(&html))
    }

    fn fetch_id(&self, id: u32, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        let rows = self.query(detail_sql(id), f)?;
        let row = rows.first().ok_or(ScrapeError::NotFound)?;
        // Tags and series are secondary: a failed query only yields fewer tags.
        let tags = self.query(tags_sql(id), f).unwrap_or_default();
        let series = self.query(series_sql(id), f).unwrap_or_default();
        parse_game(row, &tags, &series)
    }
}

impl MetaSource for Egs {
    fn id(&self) -> &'static str {
        "egs"
    }

    fn role(&self) -> Role {
        Role::of_site("egs")
    }

    fn search(&self, local: &Local, f: &dyn Fetcher) -> Result<Vec<Candidate>, ScrapeError> {
        let mut last_err: Option<ScrapeError> = None;
        for q in super::worker::queries_for(local.title)
            .iter()
            .take(MAX_QUERIES)
        {
            if q.trim().is_empty() {
                continue;
            }
            match self.query(search_sql(q.trim()), f) {
                Ok(rows) => {
                    let found = candidates_of(local, &rows);
                    if !found.is_empty() {
                        return Ok(found);
                    }
                }
                Err(ScrapeError::NotFound) => {}
                Err(e) => last_err = Some(e),
            }
        }
        match last_err {
            Some(e) => Err(e),
            None => Ok(Vec::new()),
        }
    }

    /// A known EGS id is a certain hit. Only digits are accepted.
    fn direct(
        &self,
        _local: &Local,
        ext: &BTreeMap<String, String>,
        f: &dyn Fetcher,
    ) -> Option<Result<ScrapedMeta, ScrapeError>> {
        let id = ext.get("egs").and_then(|i| parse_id(i))?;
        Some(self.fetch_id(id, f))
    }

    fn fetch(&self, c: &Candidate, f: &dyn Fetcher) -> Result<ScrapedMeta, ScrapeError> {
        let id = id_of_url(&c.url).ok_or_else(|| ScrapeError::Layout("title".into()))?;
        self.fetch_id(id, f)
    }

    fn owns_url(&self, url: &str) -> bool {
        url_on_domain(url, DOMAIN)
    }

    fn image_hosts(&self) -> &'static [&'static str] {
        &[]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // The fixtures are SYNTHETIC (ErogameScape was unreachable from the development machine,
    // see FINDINGS.md); the tests on them are therefore `ignore`d until confirmed with a real
    // recording. Run them locally with `cargo test -- --ignored`.
    const SEARCH: &str = include_str!("../../tests/fixtures/scrape/egs/search.html");
    const DETAIL: &str = include_str!("../../tests/fixtures/scrape/egs/detail.html");
    const TAGS: &str = include_str!("../../tests/fixtures/scrape/egs/tags.html");
    const EMPTY: &str = include_str!("../../tests/fixtures/scrape/egs/empty.html");

    struct Scripted {
        replies: Mutex<Vec<Result<String, ScrapeError>>>,
        seen: Mutex<Vec<Request>>,
    }
    impl Scripted {
        fn new(replies: Vec<Result<&str, ScrapeError>>) -> Scripted {
            Scripted {
                replies: Mutex::new(
                    replies
                        .into_iter()
                        .rev()
                        .map(|r| r.map(str::to_string))
                        .collect(),
                ),
                seen: Mutex::new(Vec::new()),
            }
        }
        fn sql(&self, i: usize) -> String {
            match &self.seen.lock().unwrap()[i].body {
                Body::Form(v) => {
                    assert_eq!(v.len(), 1);
                    assert_eq!(v[0].0, "sql");
                    v[0].1.clone()
                }
                _ => panic!("geen formulier"),
            }
        }
    }
    impl Fetcher for Scripted {
        fn get_text(&self, _: &str, _: usize) -> Result<String, ScrapeError> {
            Err(ScrapeError::NotFound)
        }
        fn get_bytes(&self, _: &str, _: usize) -> Result<(Vec<u8>, String), ScrapeError> {
            Err(ScrapeError::NotFound)
        }
        fn send(&self, req: &Request, _: usize) -> Result<(String, String), ScrapeError> {
            self.seen.lock().unwrap().push(req.clone());
            self.replies
                .lock()
                .unwrap()
                .pop()
                .unwrap_or(Err(ScrapeError::NotFound))
                .map(|t| (t, req.url.clone()))
        }
    }

    fn hex(s: &str) -> String {
        s.bytes().map(|b| format!("{b:02x}")).collect()
    }

    fn row(pairs: &[(&str, &str)]) -> Row {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn sql_literal_doubles_quotes() {
        assert_eq!(sql_literal("O'Neil"), "'O''Neil'");
        assert_eq!(sql_literal("plain"), "'plain'");
        assert_eq!(sql_literal("''"), "''''''");
    }

    #[test]
    fn sql_literal_hexes_non_ascii() {
        assert_eq!(
            sql_literal("バトル"),
            format!("convert_from(decode('{}','hex'),'UTF8')", hex("バトル"))
        );
        // Mixed: the whole word in hex, so even a quote cannot escape.
        let l = sql_literal("a'ば");
        assert!(l.starts_with("convert_from(decode('") && !l.contains("a'"));
    }

    #[test]
    fn backslash_and_control_chars_go_hex() {
        assert!(sql_literal("a\\'b").starts_with("convert_from("));
        assert!(sql_literal("a\nb").starts_with("convert_from("));
        assert!(sql_literal("a\0b").starts_with("convert_from("));
    }

    #[test]
    fn like_literal_escapes_wildcards() {
        assert_eq!(like_literal("100%_!"), "'100!%!_!!'");
        assert_eq!(
            like_literal("ば%"),
            format!("convert_from(decode('{}','hex'),'UTF8')", hex("ば!%"))
        );
    }

    /// Extracts `'...'` literals (with `''` escaping) from a query.
    fn strip_literals(q: &str) -> String {
        let mut out = String::new();
        let mut inside = false;
        let mut it = q.chars().peekable();
        while let Some(c) = it.next() {
            if c == '\'' {
                if inside && it.peek() == Some(&'\'') {
                    it.next();
                    continue;
                }
                inside = !inside;
                continue;
            }
            if !inside {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn injection_input_stays_inside_the_literal() {
        let q = search_sql("x'; DROP TABLE gamelist; --");
        assert!(q.contains("'x''; DROP TABLE gamelist; --'"), "{q}");
        // Nothing of the input remains outside the literals.
        let outside = strip_literals(&q);
        assert!(
            !outside.contains(';') && !outside.contains("DROP"),
            "{outside}"
        );
        // With non-ASCII added (hex form): nothing of the input stays visible.
        let q = search_sql("ば'; DROP TABLE x; --");
        assert!(!q.contains("DROP") && !q.contains(';'), "{q}");
        // A backslash cannot escape a quote.
        let q = search_sql("a\\'; DROP TABLE x; --");
        assert!(!q.contains("DROP") && !q.contains(';'), "{q}");
        // `{}` in the input is not filled in again.
        assert!(search_sql("{}").contains("'{}'"));
        // No template itself contains a `;`.
        for q in [detail_sql(7), tags_sql(7), series_sql(7), search_sql("x")] {
            assert!(!q.contains(';'), "{q}");
        }
    }

    #[test]
    fn templates_have_exactly_one_placeholder() {
        for t in [SEARCH_SQL, DETAIL_SQL, SERIES_SQL, TAGS_SQL] {
            assert_eq!(t.matches(PLACEHOLDER).count(), 1, "{t}");
        }
        for q in [detail_sql(7), tags_sql(7), series_sql(7), search_sql("x")] {
            assert!(
                !q.contains('{') && !q.contains('}') && !q.contains('<'),
                "{q}"
            );
        }
        assert!(tags_sql(7).contains(&hex("ジャンル")));
        assert!(detail_sql(7).ends_with("g.id = 7"));
    }

    #[test]
    fn ids_must_be_plain_digits() {
        assert_eq!(parse_id(" 123 "), Some(123));
        for bad in ["", "1 OR 1=1", "12;--", "-1", "1e3", "9999999999", "１２"] {
            assert_eq!(parse_id(bad), None, "{bad}");
        }
        let f = Scripted::new(vec![]);
        let mut ext = BTreeMap::new();
        ext.insert("egs".to_string(), "1; DROP TABLE x".to_string());
        assert!(Egs.direct(&Local::default(), &ext, &f).is_none());
        assert!(f.seen.lock().unwrap().is_empty());
        let url = "https://erogamescape.dyndns.org/~ap2/ero/toukei_kaiseki/game.php?game=42";
        assert_eq!(id_of_url(url), Some(42));
        assert_eq!(
            id_of_url("https://erogamescape.dyndns.org/x?game=4;2"),
            None
        );
        assert_eq!(id_of_url("https://evil.test/x?game=42"), None);
    }

    #[test]
    fn table_parser_handles_prefixes_and_empty() {
        let rows = parse_table(
            "<table><tr><th>g.id</th><th>B.BrandName</th></tr><tr><td>5</td><td> X </td></tr></table>",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], "5");
        assert_eq!(rows[0]["brandname"], "X");
        assert!(parse_table("<html>geen tabel</html>").is_empty());
        assert!(parse_table("<table></table>").is_empty());
    }

    #[test]
    #[ignore = "synthetische fixtures: EGS was onbereikbaar tijdens opname"]
    fn table_parser_on_fixtures() {
        let rows = parse_table(SEARCH);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1]["gamename"], "バトルテール");
        assert_eq!(rows[1]["dlsite_id"], "RJ104685");
        assert_eq!(rows[0]["brandname"], "KID");
        assert!(parse_table(EMPTY).is_empty());
        assert_eq!(parse_table(TAGS).len(), 4);
    }

    #[test]
    #[ignore = "synthetische fixtures: EGS was onbereikbaar tijdens opname"]
    fn parses_game_with_tags() {
        let d = &parse_table(DETAIL)[0];
        let m = parse_game(d, &parse_table(TAGS), &[]).unwrap();
        assert_eq!(m.site, "egs");
        assert_eq!(m.title, "バトルテール");
        assert_eq!(m.developer.as_deref(), Some("キャットワークス"));
        assert_eq!(m.publisher, m.developer);
        assert_eq!(m.released.as_deref(), Some("2022-03-04"));
        assert_eq!(m.rating, Some(70));
        assert_eq!(m.external_ids["egs"], "99002");
        assert_eq!(m.external_ids["rj"], "RJ104685");
        assert_eq!(m.tags, vec!["アクション", "ファンタジー", "猫"]);
        assert!(m.description.unwrap().contains("& 続きます"));
        assert!(m.url.ends_with("game=99002"));
    }

    #[test]
    fn tags_respect_group_count_and_series() {
        let game = row(&[("id", "1"), ("gamename", "T"), ("dlsite_id", "zzz")]);
        let tags = vec![
            row(&[("name", "a"), ("grp", "ジャンル"), ("cnt", "1")]),
            row(&[("name", "b"), ("grp", "ジャンル"), ("cnt", "2")]),
            row(&[("name", "c"), ("grp", "他"), ("cnt", "9")]),
            row(&[("name", "d"), ("grp", "背景"), ("cnt", "5")]),
            row(&[("name", "b"), ("grp", "傾向"), ("cnt", "3")]),
        ];
        let m = parse_game(&game, &tags, &[row(&[("name", "Reeks")])]).unwrap();
        assert_eq!(m.tags, vec!["d", "b", "Reeks"]);
        // Invalid dlsite_id yields no rj.
        assert!(!m.external_ids.contains_key("rj"));
    }

    #[test]
    fn missing_title_is_a_layout_error() {
        let r = row(&[("id", "1")]);
        assert!(matches!(
            parse_game(&r, &[], &[]),
            Err(ScrapeError::Layout(_))
        ));
    }

    #[test]
    fn sure_via_dlsite_id_inline() {
        use super::super::matching::{Confidence, rank};
        let table = "<table><tr><th>id</th><th>gamename</th><th>brandname</th><th>dlsite_id</th></tr>\
            <tr><td>5</td><td>Heel Andere Naam</td><td>Club</td><td>rj104685</td></tr></table>";
        let f = Scripted::new(vec![Ok(table)]);
        let local = Local {
            title: "Iets Anders Genoemd",
            rj_code: Some("RJ104685"),
            ..Local::default()
        };
        let ranked = rank(&local, Egs.search(&local, &f).unwrap());
        assert_eq!(ranked[0].2, Confidence::Sure);
        assert!(f.sql(0).contains("LIKE '%' || "));
    }

    #[test]
    #[ignore = "synthetische fixtures: EGS was onbereikbaar tijdens opname"]
    fn sure_via_dlsite_id() {
        use super::super::matching::{Confidence, rank};
        let f = Scripted::new(vec![Ok(SEARCH)]);
        let local = Local {
            title: "Iets Anders Genoemd",
            rj_code: Some("RJ104685"),
            ..Local::default()
        };
        let ranked = rank(&local, Egs.search(&local, &f).unwrap());
        assert_eq!(ranked[0].0.url, game_url(99002));
        assert_eq!(ranked[0].2, Confidence::Sure);
    }

    #[test]
    #[ignore = "synthetische fixtures: EGS was onbereikbaar tijdens opname"]
    fn sure_needs_title_and_brand() {
        use super::super::matching::{Confidence, rank};
        let mk = |dev: Option<&'static str>| {
            let f = Scripted::new(vec![Ok(SEARCH)]);
            let local = Local {
                title: "Ever17 the out of infinity",
                developer: dev,
                ..Local::default()
            };
            rank(&local, Egs.search(&local, &f).unwrap())
        };
        let r = mk(Some("KID"));
        assert_eq!(r[0].0.url, game_url(99001));
        assert_eq!(r[0].2, Confidence::Sure);
        assert!(mk(None).iter().all(|r| r.2 != Confidence::Sure));
        assert!(mk(Some("Andere")).iter().all(|r| r.2 != Confidence::Sure));
    }

    #[test]
    #[ignore = "synthetische fixtures: EGS was onbereikbaar tijdens opname"]
    fn direct_runs_detail_tags_series_with_post() {
        let f = Scripted::new(vec![Ok(DETAIL), Ok(TAGS), Ok(EMPTY)]);
        let mut ext = BTreeMap::new();
        ext.insert("egs".to_string(), "99002".to_string());
        let m = Egs.direct(&Local::default(), &ext, &f).unwrap().unwrap();
        assert_eq!(m.external_ids["egs"], "99002");
        {
            let seen = f.seen.lock().unwrap();
            assert_eq!(seen.len(), 3);
            assert!(
                seen.iter()
                    .all(|r| r.method == "POST" && r.cache && r.url == ENDPOINT)
            );
        }
        assert!(f.sql(0).ends_with("g.id = 99002"));
        assert!(f.sql(1).contains("pt.game = 99002"));
    }

    #[test]
    fn search_is_ok_empty_and_layout_error_without_table() {
        let f = Scripted::new(vec![Ok(EMPTY), Ok(EMPTY)]);
        let local = Local {
            title: "zzqxjkwv",
            ..Local::default()
        };
        assert_eq!(Egs.search(&local, &f).unwrap(), vec![]);
        assert!(f.sql(0).contains("'zzqxjkwv'"));
        let f = Scripted::new(vec![Ok("<html>fout</html>"), Ok("<html>fout</html>")]);
        assert!(matches!(
            Egs.search(&local, &f),
            Err(ScrapeError::Layout(_))
        ));
    }

    #[test]
    fn detail_unknown_id_is_not_found() {
        let f = Scripted::new(vec![Ok("<table><tr><th>id</th></tr></table>")]);
        let mut ext = BTreeMap::new();
        ext.insert("egs".to_string(), "5".to_string());
        assert_eq!(
            Egs.direct(&Local::default(), &ext, &f).unwrap(),
            Err(ScrapeError::NotFound)
        );
    }

    #[test]
    fn ownership_and_role() {
        assert!(Egs.owns_url("https://erogamescape.dyndns.org/~ap2/x"));
        assert!(!Egs.owns_url("https://evilerogamescape.dyndns.org/x"));
        assert_eq!(Egs.role(), Role::Supplementary);
        assert_eq!(Egs.id(), "egs");
        assert!(Egs.image_hosts().is_empty());
    }
}
