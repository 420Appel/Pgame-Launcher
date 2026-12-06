<script module lang="ts">
  // The last opened article is kept when you close the wiki and open it again.
  let remembered: string | null = null;
</script>

<script lang="ts">
  import { tick } from "svelte";
  import { ARTICLES } from "$lib/wiki/content";
  import { parseInline } from "$lib/wiki/markup";
  import { searchWiki } from "$lib/wiki/search";
  import type { Block } from "$lib/wiki/types";
  import { t } from "$lib/i18n/index.svelte";

  let currentId = $state(remembered ?? ARTICLES[0]?.id ?? "");
  let query = $state("");
  let contentEl = $state<HTMLElement | null>(null);

  const article = $derived(ARTICLES.find((a) => a.id === currentId) ?? ARTICLES[0]);
  const index = $derived(ARTICLES.findIndex((a) => a.id === article?.id));
  const prev = $derived(index > 0 ? ARTICLES[index - 1] : null);
  const next = $derived(index >= 0 && index < ARTICLES.length - 1 ? ARTICLES[index + 1] : null);
  const hits = $derived(searchWiki(ARTICLES, query));
  const groups = $derived.by(() => {
    const out: { name: string; items: typeof ARTICLES }[] = [];
    for (const a of ARTICLES) {
      if (out.at(-1)?.name !== a.group) out.push({ name: a.group, items: [] });
      out.at(-1)!.items.push(a);
    }
    return out;
  });

  const titleOf = (id: string) => ARTICLES.find((a) => a.id === id)?.title;

  async function go(id: string, section: string | null = null, clearSearch = true) {
    currentId = id;
    remembered = id;
    if (clearSearch) query = "";
    await tick();
    const target = section ? contentEl?.querySelector(`#wiki-sec-${CSS.escape(section)}`) : null;
    if (target) target.scrollIntoView({ block: "start" });
    else contentEl?.scrollTo({ top: 0 });
  }

  const isButtons = (b: Block): b is { buttons: [string, string][] } => "buttons" in b;
</script>

{#snippet inline(src: string)}
  {#each parseInline(src, titleOf) as s, i (i)}
    {#if s.kind === "bold"}<strong>{s.text}</strong>
    {:else if s.kind === "code"}<code>{s.text}</code>
    {:else if s.kind === "button"}<span class="chip">{s.text}</span>
    {:else if s.kind === "link"}<button class="xref" onclick={() => go(s.article, s.section)}>{s.text}</button>
    {:else}{s.text}{/if}
  {/each}
{/snippet}

{#snippet block(b: Block)}
  {#if "p" in b}
    <p>{@render inline(b.p)}</p>
  {:else if "tip" in b}
    <div class="callout tip"><span class="ci">💡</span><div>{@render inline(b.tip)}</div></div>
  {:else if "warn" in b}
    <div class="callout warn"><span class="ci">⚠️</span><div>{@render inline(b.warn)}</div></div>
  {:else if "tree" in b}
    <pre class="tree">{b.tree}</pre>
  {:else if "steps" in b}
    <ol class="steps">{#each b.steps as s, i (i)}<li>{@render inline(s)}</li>{/each}</ol>
  {:else if "list" in b}
    <ul>{#each b.list as s, i (i)}<li>{@render inline(s)}</li>{/each}</ul>
  {:else if isButtons(b)}
    <table class="buttons">
      <tbody>
        {#each b.buttons as [label, what], i (i)}
          <tr><td class="lbl">{@render inline(label.includes("{{") ? label : `{{${label}}}`)}</td><td>{@render inline(what)}</td></tr>
        {/each}
      </tbody>
    </table>
  {:else}
    <table class="data">
      <thead><tr>{#each b.table.head as h, i (i)}<th>{h}</th>{/each}</tr></thead>
      <tbody>
        {#each b.table.rows as r, i (i)}<tr>{#each r as c, j (j)}<td>{@render inline(c)}</td>{/each}</tr>{/each}
      </tbody>
    </table>
  {/if}
{/snippet}

<div class="wiki">
  <nav>
    <input type="search" placeholder={t("wiki.search")} bind:value={query} aria-label={t("wiki.search")} />
    {#each groups as g (g.name)}
      <div class="group">{g.name}</div>
      {#each g.items as a (a.id)}
        <button class="nav" class:active={a.id === article?.id && !query.trim()} onclick={() => go(a.id)}>
          <span class="ico">{a.icon}</span>{a.title}
        </button>
      {/each}
    {/each}
  </nav>

  <div class="content" bind:this={contentEl}>
    {#if query.trim()}
      <h2>{t("wiki.results")}</h2>
      {#each hits as h, i (i)}
        <button class="hit" onclick={() => go(h.article.id, h.section?.id ?? null)}>
          <span class="where">{h.article.icon} {h.article.title}{#if h.section} › {h.section.heading}{/if}</span>
          <span class="snip">{h.snippet}</span>
        </button>
      {:else}
        <p class="dim">{t("wiki.noResults")}</p>
      {/each}
    {:else if article}
      <article>
        <header>
          <div class="crumb">{article.group}</div>
          <h1><span class="ico">{article.icon}</span>{article.title}</h1>
          <p class="summary">{@render inline(article.summary)}</p>
          {#if index === 0}<p class="note">{t("wiki.englishOnly")}</p>{/if}
        </header>

        {#if article.sections.length > 2}
          <div class="toc">
            <div class="toc-h">{t("wiki.onThisPage")}</div>
            {#each article.sections as s (s.id)}
              <button class="xref" onclick={() => go(article.id, s.id, false)}>{s.heading}</button>
            {/each}
          </div>
        {/if}

        {#each article.sections as s (s.id)}
          <section id="wiki-sec-{s.id}">
            <h2>{s.heading}</h2>
            {#each s.blocks as b, i (i)}{@render block(b)}{/each}
          </section>
        {/each}

        <footer>
          {#if prev}<button onclick={() => go(prev.id)}>{t("wiki.prev")} <span class="dim">{prev.title}</span></button>{:else}<span></span>{/if}
          {#if next}<button onclick={() => go(next.id)}><span class="dim">{next.title}</span> {t("wiki.next")}</button>{/if}
        </footer>
      </article>
    {/if}
  </div>
</div>

<style>
  .wiki { display: flex; height: 100%; min-height: 0; }
  nav { width: 250px; flex-shrink: 0; overflow-y: auto; padding: 12px 8px 24px; background: #1e2329; border-right: 1px solid #0e1218; }
  nav input { width: 100%; margin-bottom: 10px; }
  .group { margin: 14px 8px 4px; font-size: 11px; font-weight: 700; letter-spacing: 0.08em; text-transform: uppercase; color: var(--text-dim); }
  .nav { display: flex; gap: 8px; align-items: center; width: 100%; text-align: left; background: transparent; padding: 5px 8px; border-radius: 3px; }
  .nav:hover { background: var(--panel); }
  .nav.active { background: var(--panel-hover); color: #fff; }
  .ico { width: 1.4em; text-align: center; flex-shrink: 0; }

  .content { flex: 1; overflow-y: auto; padding: 24px 40px 48px; }
  article, .content > h2, .hit, .content > p { max-width: 860px; }
  .crumb { color: var(--text-dim); font-size: 12px; text-transform: uppercase; letter-spacing: 0.08em; }
  h1 { display: flex; gap: 10px; align-items: center; margin: 4px 0 6px; font-size: 28px; color: #fff; }
  .summary { font-size: 16px; color: var(--text); margin: 0 0 8px; }
  .note { color: var(--text-dim); font-size: 12px; font-style: italic; }
  section { margin-top: 28px; scroll-margin-top: 12px; }
  section h2 { font-size: 19px; color: #fff; border-bottom: 1px solid #2f3b4a; padding-bottom: 6px; margin: 0 0 12px; }
  p, li { line-height: 1.6; }
  ul, ol { padding-left: 22px; }
  .steps li { margin-bottom: 6px; }
  .steps li::marker { color: var(--accent); font-weight: 700; }

  .toc { margin: 18px 0 0; padding: 12px 16px; background: rgba(42, 63, 90, 0.35); border-left: 3px solid var(--accent); border-radius: 3px;
    display: flex; flex-wrap: wrap; gap: 4px 16px; align-items: baseline; }
  .toc-h { width: 100%; font-size: 11px; font-weight: 700; letter-spacing: 0.08em; text-transform: uppercase; color: var(--text-dim); margin-bottom: 2px; }

  code { background: #0e1218; padding: 1px 5px; border-radius: 3px; font-family: Consolas, "Cascadia Mono", monospace; font-size: 0.92em; color: #e6c07b; }
  .chip { display: inline-block; background: var(--panel); border: 1px solid #3a4f66; border-radius: 3px; padding: 0 6px; font-size: 0.92em; color: #fff; white-space: nowrap; }
  .xref { background: none; border: none; padding: 0; color: var(--accent); cursor: pointer; font: inherit; }
  .xref:hover { text-decoration: underline; background: none; }

  .callout { display: flex; gap: 10px; padding: 10px 14px; border-radius: 4px; margin: 12px 0; line-height: 1.55; }
  .callout.tip { background: rgba(102, 192, 244, 0.1); border-left: 3px solid var(--accent); }
  .callout.warn { background: rgba(184, 150, 46, 0.14); border-left: 3px solid var(--warn); }
  .ci { flex-shrink: 0; }
  .tree { background: #0e1218; padding: 12px 16px; border-radius: 4px; overflow-x: auto; font-family: Consolas, "Cascadia Mono", monospace; font-size: 13px; line-height: 1.5; }

  table { border-collapse: collapse; width: 100%; margin: 10px 0; }
  td, th { padding: 7px 10px; vertical-align: top; text-align: left; border-bottom: 1px solid #2a3542; line-height: 1.5; }
  th { font-size: 12px; text-transform: uppercase; letter-spacing: 0.05em; color: var(--text-dim); }
  .buttons td.lbl { width: 1%; white-space: nowrap; }
  .buttons tr:nth-child(odd), .data tbody tr:nth-child(odd) { background: rgba(255, 255, 255, 0.02); }

  footer { display: flex; justify-content: space-between; gap: 12px; margin-top: 40px; padding-top: 16px; border-top: 1px solid #2f3b4a; }
  .hit { display: flex; flex-direction: column; gap: 3px; width: 100%; text-align: left; padding: 10px 12px; margin-bottom: 6px; background: rgba(42, 63, 90, 0.35); }
  .hit:hover { background: var(--panel); }
  .where { color: #fff; font-weight: 600; }
  .snip, .dim { color: var(--text-dim); }
</style>
