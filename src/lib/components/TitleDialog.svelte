<script lang="ts">
  import { t } from "$lib/i18n/index.svelte";
  let {
    title,
    onsave,
    onclose,
  }: { title: string; onsave: (title: string) => void; onclose: () => void } = $props();

  // svelte-ignore state_referenced_locally
  let value = $state(title);
  const trimmed = $derived(value.trim());
</script>

<div class="backdrop" role="presentation" onclick={onclose}>
  <div class="dialog" role="dialog" aria-modal="true" aria-label={t("title.edit")} tabindex="-1"
    onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && onclose()}>
    <h3>{t("title.edit")}</h3>
    <!-- svelte-ignore a11y_autofocus -->
    <input type="text" bind:value autofocus
      onkeydown={(e) => e.key === "Enter" && trimmed && trimmed !== title && onsave(trimmed)} />
    <p class="hint">{t("title.hint")}</p>
    <div class="actions">
      <button onclick={onclose}>{t("common.cancel")}</button>
      <button class="ok" disabled={!trimmed || trimmed === title} onclick={() => onsave(trimmed)}>{t("common.save")}</button>
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.6); display: grid; place-items: center; z-index: 60; }
  .dialog { background: var(--bg-2); border: 1px solid #3a4f66; border-radius: 4px; padding: 20px; width: min(460px, 90vw); }
  h3 { margin: 0 0 12px; }
  input { width: 100%; }
  .hint { color: var(--text-dim); font-size: 12px; margin: 8px 0 16px; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
  .ok { background: var(--play-to); color: #fff; }
</style>
