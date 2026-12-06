<script lang="ts">
  import { autofocus } from "$lib/focus";
  import { t } from "$lib/i18n/index.svelte";

  let {
    text,
    confirmLabel,
    altLabel,
    onalt,
    onconfirm,
    oncancel,
  }: {
    text: string;
    confirmLabel?: string;
    /** Optional second choice next to confirm/cancel. */
    altLabel?: string;
    onalt?: () => void;
    onconfirm: () => void;
    oncancel: () => void;
  } = $props();
</script>

<div class="backdrop" role="presentation" onclick={oncancel}>
  <div class="dialog" role="alertdialog" aria-modal="true" tabindex="-1" use:autofocus
    onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && oncancel()}>
    <p>{text}</p>
    <div class="actions">
      <button onclick={oncancel}>{t("common.cancel")}</button>
      {#if altLabel && onalt}<button onclick={onalt}>{altLabel}</button>{/if}
      <button class="ok" onclick={onconfirm}>{confirmLabel ?? t("common.continue")}</button>
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.6); display: grid; place-items: center; z-index: 60; }
  .dialog { background: var(--bg-2); border: 1px solid #3a4f66; border-radius: 4px; padding: 20px; width: min(460px, 90vw); }
  p { margin: 0 0 16px; overflow-wrap: anywhere; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; }
  .ok { background: var(--play-to); color: #fff; }
</style>
