<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import * as api from "$lib/api";
  import type { Attachment, GameAttachments } from "$lib/api";
  import { ATTACHMENT_EXTS, addReportText, kindIcon } from "$lib/attachments";
  import { formatBytes } from "$lib/importer";
  import { locale, t } from "$lib/i18n/index.svelte";

  let {
    gameId,
    data,
    readOnly = false,
    titleOf,
    onchanged,
    onerror,
    ontoast,
  }: {
    gameId: number;
    data: GameAttachments | null;
    readOnly?: boolean;
    titleOf: (id: number) => string;
    onchanged: () => void;
    onerror: (e: unknown) => void;
    ontoast: (t: string) => void;
  } = $props();

  async function guard(f: () => Promise<void>) {
    try { await f(); } catch (e) { onerror(e); }
  }

  const openFile = (a: Attachment) => guard(() => api.openAttachment(a.path));
  const unlink = (a: Attachment) => guard(async () => { await api.unlinkAttachment(gameId, a.rel); onchanged(); });

  const add = () => guard(async () => {
    const picked = await open({ multiple: true, directory: false, filters: [{ name: t("att.filter"), extensions: ATTACHMENT_EXTS }] });
    const paths = Array.isArray(picked) ? picked : typeof picked === "string" ? [picked] : [];
    if (paths.length === 0) return;
    const r = await api.addAttachments(paths, gameId);
    ontoast(addReportText(r, titleOf));
    onchanged();
  });

  const date = (s: number) => new Date(s * 1000).toLocaleDateString(locale());
</script>

<div class="tab">
  <div class="actions">
    <button disabled={readOnly} onclick={add}>{t("att.add")}</button>
    <button onclick={() => guard(() => api.openAttachmentsFolder(gameId))}>{t("common.openFolder")}</button>
  </div>
  {#if !data}
    <p class="dim">{t("common.loading")}</p>
  {:else}
    {#if data.files.length === 0}
      <p class="dim">{t("att.empty")}</p>
    {:else}
      <ul>
        {#each data.files as a (a.rel)}
          <li>
            <span class="ico">{kindIcon(a.kind)}</span>
            {#if a.kind === "other"}
              <span class="name">{a.name}</span>
            {:else}
              <button class="name link" onclick={() => openFile(a)}>{a.name}</button>
            {/if}
            <span class="meta">{formatBytes(a.size)} · {date(a.modified)}</span>
            {#if a.kind === "other"}<button onclick={() => guard(() => api.openAttachmentsFolder(gameId))}>{t("att.showInFolder")}</button>{/if}
            <button disabled={readOnly} onclick={() => unlink(a)}>{t("att.unlink")}</button>
          </li>
        {/each}
      </ul>
    {/if}
    {#if data.inGame.length > 0}
      <h4>{t("att.inGameFolder")}</h4>
      <ul>
        {#each data.inGame as a (a.rel)}
          <li>
            <span class="ico">{kindIcon(a.kind)}</span>
            {#if a.kind === "other"}
              <span class="name">{a.name}</span>
              <span class="meta">{formatBytes(a.size)}</span>
            {:else}
              <button class="name link" onclick={() => openFile(a)}>{a.name}</button>
              <span class="meta">{formatBytes(a.size)} · {date(a.modified)}</span>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  {/if}
</div>

<style>
  .tab { padding: 16px 32px 32px; }
  .actions { display: flex; gap: 8px; margin-bottom: 12px; }
  .dim { color: var(--text-dim); }
  ul { list-style: none; margin: 0 0 12px; padding: 0; }
  li { display: flex; align-items: center; gap: 10px; padding: 5px 0; border-top: 1px solid #0e1218; }
  .name { flex: 1; text-align: left; overflow-wrap: anywhere; }
  .link { background: transparent; color: var(--accent); padding: 0; }
  .meta { color: var(--text-dim); font-size: 12px; white-space: nowrap; }
  h4 { margin: 16px 0 6px; color: var(--text-dim); text-transform: uppercase; font-size: 12px; }
</style>
