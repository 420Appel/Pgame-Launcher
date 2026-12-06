<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import type { VersionInfo } from "$lib/api";
  import { t } from "$lib/i18n/index.svelte";

  let {
    version,
    onchoose,
    onerror,
    onclose,
  }: {
    onerror: (e: unknown) => void;
    version: VersionInfo;
    onchoose: (path: string) => void;
    onclose: () => void;
  } = $props();

  function rel(p: string): string {
    const base = version.path.replace(/[\\/]+$/, "");
    return p.startsWith(base) ? p.slice(base.length).replace(/^[\\/]+/, "") : p;
  }

  async function browse() {
    try {
      const picked = await open({
        multiple: false,
        directory: false,
        defaultPath: version.path,
        filters: [{ name: t("exe.filter"), extensions: ["exe", "html", "htm"] }],
      });
      if (typeof picked === "string") onchoose(picked);
    } catch (e) {
      onerror(e);
    }
  }
</script>

<div class="backdrop" role="presentation" onclick={onclose}>
  <div class="dialog" role="dialog" aria-modal="true" aria-label={t("exe.aria")} tabindex="-1"
    onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && onclose()}>
    <h3>{t("exe.title")}</h3>
    {#if version.candidates.length > 0}
      <ul>
        {#each version.candidates as c (c)}
          <li><button onclick={() => onchoose(c)} title={c}>{rel(c)}</button></li>
        {/each}
      </ul>
    {:else}
      <p class="dim">{t("exe.none")}</p>
    {/if}
    <div class="actions">
      <button onclick={browse}>{t("exe.browse")}</button>
      <button onclick={onclose}>{t("common.cancel")}</button>
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.6); display: grid; place-items: center; z-index: 50; }
  .dialog { background: var(--bg-2); border: 1px solid #3a4f66; border-radius: 4px; padding: 20px; width: min(560px, 90vw); max-height: 80vh; display: flex; flex-direction: column; }
  h3 { margin: 0 0 12px; }
  ul { list-style: none; margin: 0 0 12px; padding: 0; overflow-y: auto; }
  li button { width: 100%; text-align: left; background: transparent; overflow-wrap: anywhere; }
  .actions { display: flex; gap: 8px; justify-content: flex-end; }
  .dim { color: var(--text-dim); }
</style>
