<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import * as api from "$lib/api";
  import type { GameSummary, LooseAttachment } from "$lib/api";
  import { ATTACHMENT_EXTS, addReportText, dragLost, gameIdAt, kindIcon, pastDragThreshold } from "$lib/attachments";
  import { formatBytes } from "$lib/importer";
  import { t } from "$lib/i18n/index.svelte";

  let {
    items,
    games,
    readOnly = false,
    dropTarget = $bindable(null),
    onchanged,
    onerror,
    ontoast,
  }: {
    items: LooseAttachment[];
    games: GameSummary[];
    readOnly?: boolean;
    dropTarget: number | null;
    onchanged: () => void;
    onerror: (e: unknown) => void;
    ontoast: (t: string) => void;
  } = $props();

  const titleOf = (id: number) => games.find((g) => g.id === id)?.title ?? t("common.gameN", { id });

  async function guard(f: () => Promise<void>) {
    try { await f(); } catch (e) { onerror(e); }
  }
  const link = (rel: string, gameId: number) => guard(async () => {
    if (readOnly) return;
    await api.linkAttachment(rel, gameId);
    ontoast(t("loose.linked", { title: titleOf(gameId) }));
    onchanged();
  });
  const openFile = (a: LooseAttachment) => guard(() => api.openAttachment(a.path));

  const addFiles = () => guard(async () => {
    const picked = await open({ multiple: true, directory: false, filters: [{ name: t("att.filter"), extensions: ATTACHMENT_EXTS }] });
    const paths = Array.isArray(picked) ? picked : typeof picked === "string" ? [picked] : [];
    if (paths.length === 0) return;
    ontoast(addReportText(await api.addAttachments(paths, null), titleOf));
    onchanged();
  });
  const fromFolder = () => guard(async () => {
    const picked = await open({ multiple: false, directory: true });
    if (typeof picked !== "string") return;
    ontoast(addReportText(await api.addAttachmentsFromFolder(picked), titleOf));
    onchanged();
  });

  // ---- dragging with pointer events (HTML5 drag does not work alongside Tauri's file drop) ----
  let drag = $state<{ rel: string; name: string; x: number; y: number; started: boolean } | null>(null);
  let start = { x: 0, y: 0 };

  function down(e: PointerEvent, a: LooseAttachment) {
    if (readOnly || e.button !== 0) return;
    e.preventDefault();
    end();
    try { (e.currentTarget as Element).setPointerCapture(e.pointerId); } catch { /* no capture: window listeners suffice */ }
    start = { x: e.clientX, y: e.clientY };
    drag = { rel: a.rel, name: a.name, x: e.clientX, y: e.clientY, started: false };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", end);
    window.addEventListener("blur", end);
    window.addEventListener("keydown", key);
    window.addEventListener("scroll", recompute, true);
  }
  function recompute() {
    if (drag?.started) dropTarget = gameIdAt(document.elementFromPoint(drag.x, drag.y));
  }
  function move(e: PointerEvent) {
    if (!drag) return;
    if (dragLost(e.buttons)) { end(); return; } // pointerup missed: never link
    const started = drag.started || pastDragThreshold(start, { x: e.clientX, y: e.clientY });
    drag = { ...drag, x: e.clientX, y: e.clientY, started };
    recompute();
    if (!started) dropTarget = null;
  }
  function end() {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("pointercancel", end);
    window.removeEventListener("blur", end);
    window.removeEventListener("keydown", key);
    window.removeEventListener("scroll", recompute, true);
    drag = null;
    dropTarget = null;
  }
  function up() {
    const d = drag;
    const target = dropTarget;
    end();
    if (d?.started && target !== null) link(d.rel, target);
  }
  function key(e: KeyboardEvent) {
    if (e.key === "Escape") end();
  }
  $effect(() => () => end());
</script>

<div class="page">
  <h2>{t("loose.title")}</h2>
  <p class="dim">{t("loose.hintPre")}<code>{t("loose.hintPath")}</code>{t("loose.hintPost")}</p>
  <div class="actions">
    <button disabled={readOnly} onclick={fromFolder}>{t("loose.fromFolder")}</button>
    <button disabled={readOnly} onclick={addFiles}>{t("att.add")}</button>
    <button onclick={() => guard(() => api.openAttachmentsFolder(null))}>{t("common.openFolder")}</button>
  </div>

  {#if items.length === 0}
    <p class="dim">{t("loose.none")}</p>
  {/if}
  <ul>
    {#each items as a (a.rel)}
      {@const sorted = [...a.suggestions].sort((x, y) => Number(y.sure) - Number(x.sure) || y.score - x.score)}
      <li class:dragging={drag?.rel === a.rel && drag.started}>
        <span class="grip" role="button" tabindex="-1" aria-label={t("loose.dragAria")} title={t("loose.dragTitle")}
          onpointerdown={(e) => down(e, a)}>⠿</span>
        <span class="ico">{kindIcon(a.kind)}</span>
        <div class="main">
          <div class="line">
            {#if a.kind === "other"}<span class="name">{a.name}</span>
            {:else}<button class="name link" onclick={() => openFile(a)}>{a.name}</button>{/if}
            <span class="meta">{formatBytes(a.size)}</span>
          </div>
          <div class="line">
            {#each sorted as s (s.gameId)}
              <button class="sug" class:sure={s.sure} disabled={readOnly} onclick={() => link(a.rel, s.gameId)}>{t("loose.linkTo", { title: s.title })}</button>
            {/each}
            <select disabled={readOnly} aria-label={t("loose.linkSelect")}
              onchange={(e) => { const id = Number(e.currentTarget.value); e.currentTarget.value = ""; if (id) link(a.rel, id); }}>
              <option value="">{t("loose.linkSelect")}</option>
              {#each games as g (g.id)}<option value={g.id}>{g.title}</option>{/each}
            </select>
          </div>
        </div>
      </li>
    {/each}
  </ul>
</div>

{#if drag?.started}
  <div class="ghost" style:left="{drag.x + 12}px" style:top="{drag.y + 12}px">📎 {drag.name}</div>
{/if}

<style>
  .page { padding: 20px 32px; }
  h2 { margin: 0 0 6px; }
  .dim { color: var(--text-dim); }
  .actions { display: flex; gap: 8px; margin: 12px 0; }
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: flex; gap: 10px; align-items: flex-start; padding: 8px 0; border-top: 1px solid #0e1218; }
  li.dragging { opacity: 0.4; }
  .grip { cursor: grab; user-select: none; touch-action: none; padding: 2px 6px; color: var(--text-dim); font-size: 18px; }
  .ico { font-size: 18px; }
  .main { flex: 1; display: flex; flex-direction: column; gap: 6px; min-width: 0; }
  .line { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .name { overflow-wrap: anywhere; text-align: left; }
  .link { background: transparent; color: var(--accent); padding: 0; }
  .meta { color: var(--text-dim); font-size: 12px; }
  .sug.sure { background: var(--play-to); color: #fff; }
  .ghost { position: fixed; z-index: 200; pointer-events: none; background: var(--panel); border: 1px solid var(--accent);
    border-radius: 3px; padding: 4px 10px; max-width: 320px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
