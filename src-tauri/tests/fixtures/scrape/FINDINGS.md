# Scrape findings (2026-12-01). Plain GET via curl w/ Chrome UA, >=4s between requests, <=6 per site.

## f95zone.to  -> BLOCKED for anonymous plain HTTP
- Home `/` -> 200 (forum list, XenForo 2.3). Thread pages -> 403 Cloudflare "Just a moment..." (not bypassed).
- `/sam/latest_alpha/latest_data.php?cmd=list&cat=games&search=Farm%20Dystopia&page=1&rows=5` -> 403 JSON
  `{"status":"error","msg":"You have to be logged in to see Latest Updates."}` (search.json). Login required.
- `/search/?q=...` -> 403, login page.
- Thread URL pattern (from home.html): `/threads/<slug>.<id>/`, slug = "title-version-developer", e.g. `aphrodisiac-apartment-tenant-domination-by-lewd-house-rules-v1-04-deta-mita-katta.325710`.
  Title format "Game [v0.5] [Developer]" could not be verified (page blocked). Tags/cover/screens not observable anonymously.
- Samples: f95zone/search.json, f95zone/home.html, f95zone/thread.html (CF challenge), f95zone/search_page.html (login).
- Verdict: unusable without login; skip (or use user's own browser session only with consent).

## otomi-games.com (WordPress, theme clean-grid-pro) -> works
- Search: `/?s=<q>` (search.html = no-results for "Farm Dystopia"; search2.html = results for "Monster Girl"). Fuzzy: full title may return nothing; shorter query works.
- Result item: `h3.clean-grid-grid-post-title > a[href]` text "Title [RJcode] [Developer]" (or "[EA]/[Final]"). Body class `search-results` vs `search-no-results`. Thumbnail in same article (img).
- Game page: title `h1.post-title.entry-title a`; date `.clean-grid-entry-meta-single-date`; content `.entry-content`; cats `a[rel="category tag"]`; text lines "Developer: X", "Release date: ..", "Version: .."; description in og:description (mixed JP/EN); cover `meta[property="og:image"]` (wp-content/uploads/.../RJxxxx_img_main.webp); screenshots inside entry-content img (dlsite smp1.. , imgur).
- Hosts: otomi-games.com, img.dlsite.jp, i.imgur.com.
- Samples: otomi/search.html, search2.html, game.html (monster-girl-town).

## kimochi.info (WordPress, theme "mochii", Tailwind) -> works
- Search: `/?s=<q>`; result cards `article > a[href][aria-label=Title]` with `img[src]` thumbnail (wp-content/uploads/YYYY/MM/*-1024x335.png). Pages are large (650-780KB). Not-found = body class `search-no-results`.
- Game page `/<slug>` (no trailing slash): `h1` title; categories as links `/category/<x>` (18, android, animated, combat, english, uncen, wip...); cover `og:image` (wp-content/uploads/...); screenshots via blogger.googleusercontent.com imgs; og:description is generic boilerplate. No version/developer fields seen; title may contain them.
- Hosts: kimochi.info, blogger.googleusercontent.com.
- Samples: kimochi/search.html (no result), search2.html, game.html (hornies-from-the-deep).

## ryuugames.com (WordPress, Newspaper/tagDiv) -> works (redirects to www.)
- Search: `/?s=<q>` -> custom catalog: `a.card.catalog-card[href][data-post]` containing `.card-art img[src]` (640x360 thumb) and `h3.card-title`. Note "Farm Dystopia" returned no hits.
- Age-gate overlay (`age-gate__heading-title` h1) is just in HTML; content still present. Real title `h1.entry-title` e.g. "[ENG] Monster Girl Survivor! Uncensored" (prefix "[ENG]" to strip).
- Game page: "Developer : X", "Released date : YYYY-MM-DD", "Version: ..", tags `a[href*="/tag/"]`, categories `/category/...`; date `time.entry-date[datetime]`; cover `og:image`; screenshots hotlinked from shared.fastly.steamstatic.com (Steam) when present.
- Hosts: ryuugames.com, shared.fastly.steamstatic.com.
- Samples: ryuu/search.html (no result), search2.html, game.html.

## Gotchas
- None of the 6 example titles were searched beyond Farm Dystopia/"Monster Girl"; fuzzy matching must be done client-side (search several tokens, compare normalized titles).
- Strip "[tags]", "[ENG]", RJ codes when matching. Be polite: rate limit, cache.

## f95zone.to — logged in (2026-12-02, fetched by the user's own session in the app's browser pane)
- Search JSON: `GET /sam/latest_alpha/latest_data.php?cmd=list&cat=games&search=<q>&page=1` (rows param ignored, ~30 results). Logged out → 403 JSON `{"status":"error","msg":"You have to be logged in..."}`. Fields per item: `thread_id, title, creator, version, prefixes[], tags[] (numeric ids), rating, cover, screens[], date, ts` (+ per-user flags watched/ignored/new — reset to false in the fixture). Thread URL = `https://f95zone.to/threads/<thread_id>/` (redirects to slug URL). Images on `preview.f95zone.to`.
- Note: the same title can have several threads (e.g. "Tame It Too!" 223966 = current game, 141777 = old public build). Local "TameIt2" ↔ remote "Tame It Too!" — titles differ, version matches exactly (0.13.0.239).
- Thread page (fixture `thread.html` is a reduced copy, structure verbatim): `<title>`/og:title = "<Engine> - Title [vX] [Developer]"; `h1.p-title-value` = prefix label spans + "Title [vX] [Developer]"; tags `.js-tagList a.tagItem` (text); first post `article.message-threadStarterPost .bbWrapper`: cover = first `.bbImageWrapper[data-src]` / `img[data-src]` on attachments.f95zone.to; "Overview:" text after `<b>Overview</b>:` up to `<b>Thread Updated</b>`; label lines `<b>Thread Updated</b>: date`, `<b>Release Date</b>`, `<b>Developer</b>: name <a>…`, `<b>Version</b>: x`, `<b>OS</b>`, `<b>Language</b>`; screenshots = `a[href^="https://attachments.f95zone.to/"] > img` (full size in the `a href`, `/thumb/` in img); ignore smilies (`img.smilie`, cdn.jsdelivr.net). og:image = `https://f95zone.to/data/covers/thread/o/<x>/<id>.jpg?<ts>`.
- In a logged-in WebView on origin https://f95zone.to, `fetch(url, {credentials:'include'})` of both the JSON endpoint and thread pages returns 200 — the launcher can fetch from a hidden window already on f95zone.to instead of navigating per page.
- Privacy: the page HTML contains the visitor's account in the header (not in these fixtures). Never cache raw F95 HTML.

## dlsite.com (recorded 2026-12-02, <=12 requests, >=4 s apart) -> work page works, JSON API gone
- Work used: **RJ104685** (home site, SFW action game "バトルテール", circle キャットワークス). Cookie locale=ja_JP; loginchecked=1, Chrome UA.
- GET /{site}/api/product/{site}/fetchProduct/{id}?product_id=..&product_type=work&locale=ja_JP -> **HTTP 404 HTML ("404 | DLsite")** for every id/site tried (also with Accept/Referer). The Playnite plugin documents it as JSON ({meta,data}); apparently removed or gated from here. The source tries it once and then falls back (and remembers).
- Work page /{site}/work/=/product_id/{id}.html?locale=ja_JP -> 200 (~650 KB). <script id="__NUXT_DATA__"> holds a devalue-serialised pool; data["dlsite-product-<id>"] is exactly the API's {meta,data}. A wrong site (maniax for a home work) still returns 200 with the product, so the meta.code 400 redirect never occurs on the page route.
- Fields: work_name, maker.maker_name, genres[].genre_name, introductions[].body[].intro (HTML with <br />), image_main/image_samples[].original_url (//img.dlsite.jp/...), release_date (unix, day start JST), age_category 1/2/3, rating {count,average 1-5}.
- Search /{site}/fsr/=/language/jp/keyword/{q}/per_page/30/show_type/1/from/fs.header/ -> 200; rows .work_1col_table.n_worklist tr[data-list_item_product_id], .work_name a, .maker_name a, thumb in 	humb-with-ng-filter-block[:thumb-candidates]. No hits: no table, text 見つかりませんでした.
- Fixtures (dlsite/): work_page.html (only the NUXT_DATA script), product.json (that payload, API shape), search.html (RPG, first 4 rows), search_exact.html, search_empty.html. product_wrongsite.json, product_404.json (from the plugin's documented shapes) and product_hidden.json (product.json plus meta.restriction.hiddenByCountry) are synthetic, not recorded.

- UNVERIFIED (from plugin docs/fixtures, not seen in our recording): the shapes of `rating` ({count, average 1-5}, null for RJ104685) and `label` (null for RJ104685); fixtures product_wrongsite.json, product_404.json and product_hidden.json are synthetic. The recording has no `rate_average_2dp`/`rate_count`, so they are not read.

## vndb.org (Kana API, recorded 2026-12-02, 3 requests, >=4 s apart) -> works, no token
- `POST https://api.vndb.org/kana/vn`, JSON body `{"filters":[...],"fields":"<comma list>","results":10}` -> 200 `{"more":bool,"results":[...]}`. Filters used: `["id","=","v17"]` (vn.json), `["search","=","Ever17"]` (search.json, 4 hits: v17, v248, v3794, v19373), `["search","=","zzqxjkwv nonexistent"]` (empty.json: no results). Limit 200 req / 5 min.
- Recorded VN: **v17 "Ever17 -the out of infinity-"** (developers KID, SDR Project). `title` is the romanised title; `alttitle` is the Japanese original when it differs (null for v17); `titles[]` lang+title; `aliases` plain strings; `released` "YYYY-MM-DD" (may also be "YYYY-MM", "YYYY", "TBA"); `rating` 0-100 float; `image {url,sexual,violence}` (t.vndb.org); `screenshots[] {url,sexual}`; `tags[] {name,rating,spoiler 0-2,category cont|tech|ero}`; `developers[] {id,name}`; `extlinks[] {label,url}`.
- Description is BBCode: `[url=..]x[/url]` seen in the fixture (inside literal "[From ...]" text).
- UNVERIFIED: `[spoiler]` and the other tags come from API docs, not a recording; `alttitle` is null in the recording, so Japanese-original handling is tested on a synthetic object. `extlinks` is requested but not used (labels do not map reliably to our external id keys). Image sexual/violence levels are not filtered.

## erogamescape.dyndns.org (2026-12-02) -> ONBEREIKBAAR vanaf de ontwikkelmachine, niets opgenomen
- `POST https://erogamescape.dyndns.org/~ap2/ero/toukei_kaiseki/sql_for_erogamer_form.php` (veld `sql`): TCP-verbinding naar 162.43.79.37 poort 443 en 80 loopt op een time-out (3 pogingen, >=4 s uit elkaar; DNS lost wel op). Dus geen echte opname.
- De fixtures in `egs/` (search.html, detail.html, tags.html, empty.html) zijn SYNTHETISCH, opgebouwd uit wat de plugin-broncode beschrijft: HTML-tabel, eerste rij = kolomnamen, daarna één rij per record. Ids (99001...) zijn verzonnen.
- ONGEVERIFIEERD: kolomnamen van de tags- en reeksvraag (`povgroups_toukei`, `povlist`, `povgroups`, `belong_to_gamegroup_list`, `gamegrouplist` en kolommen `pov`, `povgroup`, `game`, `count`, `gamegroupname`, `gamegroup`), de aanwezigheid van `g.dlsite_id` in de zoekvraag, en het HTML-formaat van de kolomkoppen (`th` of `td`, met of zonder `g.`-voorvoegsel; de parser houdt alleen het deel na de laatste punt). De tests die op de fixtures steunen staan op `#[ignore]`; de bron staat standaard UIT (`default_sources`).
- Serverkant (uit de plugin): weigert niet-ASCII in de SQL; daarom gaat elke niet-ASCII invoer als `convert_from(decode('<hex>','hex'),'UTF8')`.


## steamgriddb.com (API v2) -> NIET OPGENOMEN, fixtures met de hand geschreven
- Er was geen API-sleutel beschikbaar, dus geen enkel verzoek gedaan. De fixtures in `sgdb/` (search.json, grids.json, heroes.json, logos.json, empty.json) zijn HANDGESCHREVEN NAAR DE API-DOCS (https://www.steamgriddb.com/api/v2), NIET OPGENOMEN. Ids, namen en hashes zijn verzonnen.
- Vorm volgens de docs: `Authorization: Bearer <sleutel>`; `GET /search/autocomplete/{naam}` -> `{success, data:[{id,name,types,verified}]}`; `GET /grids/game/{id}?dimensions=600x900&nsfw=any`, `/heroes/game/{id}?dimensions=1920x620&nsfw=any`, `/logos/game/{id}?nsfw=any` -> `{success,page,total,limit,data:[{id,score,style,width,height,nsfw,humor,mime,url,thumb,...}]}`; afbeeldingen op `cdn2.steamgriddb.com`.
- ONGEVERIFIEERD: alle veldnamen en de volgorde (beste eerst) komen uit de docs; of `cdn2` de enige afbeeldingshost is; de exacte foutvorm (`{success:false,errors:[..]}` bij 401/404; hier als HTTP-fout of lege data behandeld); de limieten van de API.

## f95zone.to version checker (2026-12-02, plain curl, no cookies, no login)
- `GET https://f95zone.to/sam/checker.php?threads=<id>,<id>,...` works anonymously over plain HTTP (no WebView needed); HTTP 200, `{"status":"ok","msg":{"<id>":"<version>",...}}`. Recorded: `f95zone/checker_ok.json` (ids 223966, 141777, 1 -> "v0.13.0.239", "v0.2.1 Public", "Final"). The reply holds no user data.
- Single unknown/deleted thread: HTTP 404 `{"status":"error","msg":"Thread not found"}` (`f95zone/checker_not_found.json`, id 99999999). Inside a batch an unknown id is simply absent from `msg` (batch `99999999,223966` -> only 223966, HTTP 200).
- More than 100 ids or a malformed id: HTTP 400 `{"status":"error","msg":"Invalid threads data or >100"}`.
- The documented "Unknown" value (thread without version) was not seen in these samples; the parser treats it as "no version".
- Versions are free text ("Final", "v0.2.1 Public", "Ep.2 P3"), so the launcher stores them raw.

## fanza (dlsoft.dmm.co.jp / www.dmm.co.jp, 2026-12-02) -> GEBLOKKEERD vanuit NL

- 4 verzoeken met curl (UA PgameLauncher, cookies `age_check_done=1`, doujin ook `dc_doujin_age_check_done=1`, >=3 s tussen): zowel de pc-zoekpagina als de doujin-zoekpagina geven `302` naar `https://accounts.dmm.co.jp/service/login/password?path=...` (inlogpagina, HTTP 200). `blocked.html` is die echte inlogpagina.
- Daarom is de bron een `ScrapeError::Blocked` (bericht `scrape.fanza_blocked` in de testknop); detectie: uiteindelijke host `accounts.dmm.co.jp`, of `name="loginForm"`, `お住まいの地域` of `/age_check/` in de pagina. Standaard UIT.
- `pc_search.html`, `doujin_search.html`, `pc_product.html`, `doujin_product.html` zijn SYNTHETISCH, opgebouwd uit de selectors van de plugin (yuuta0331/FanzaMetadata). De tests erop staan op `#[ignore = "FANZA geo-blocked from NL"]`; draai ze met `cargo test -- --ignored`. ONGEVERIFIEERD: alle selectors tegen echte pagina's, de zoek-url's, het datumformaat `JJJJ/MM/DD`, het cid-formaat (`d_` = doujin) en het sterren-/review-formaat. De iframe met 'werkinformatie' (extra beschrijving van pc-games) wordt niet opgehaald.
- Een gebruiker in Japan (of met een geldige sessie) kan de bron wel gebruiken; de launcher stuurt geen inloggegevens mee.

## bgm.tv (Bangumi API, 2026-12-02) -> werkt, geen token nodig

- 5 verzoeken, >=3 s tussen: `GET https://api.bgm.tv/search/subject/Clannad?type=4&responseGroup=medium` (HTTP 200; zoekrijen hebben `id,name,name_cn,air_date,images`, GEEN ontwikkelaar of tags), `GET /v0/subjects/13` (CLANNAD; velden `name,name_cn,summary,date,images,tags[{name,count}],infobox[{key,value}],rating.score,nsfw,type`), een zoekopdracht zonder treffers (HTTP 200 met body `{"code":404,...}`) en `GET /v0/subjects/99999999` (HTTP 404 met `title`/`description`).
- Infobox-sleutels zijn Chinees: `开发` (ontwikkelaar, waarde `Key、VISUAL ARTS`), `发行`, `别名` (lijst `[{v}]`). De ontwikkelaar voor `Sure` komt daarom uit een aparte detailvraag voor de (max 2) rijen met gelijke naam. Afbeeldingen komen van `lain.bgm.tv`.
