<script lang="ts">
  import { onMount } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";
  import { localeEmuDefaultInstallDir, localeEmuInstall, localeEmuStatus, mtoolDefaultInstallDir, mtoolInstall, mtoolStatus } from "$lib/api";
  import { installParent, trimLocation } from "$lib/mtoolInstall";
  import { autofocus } from "$lib/focus";
  import { t } from "$lib/i18n/index.svelte";

  let {
    tool = "mtool",
    zip,
    oninstalled,
    oncancel,
  }: {
    /** Which tool from the zip is being installed. */
    tool?: "mtool" | "le";
    zip: string;
    oninstalled: (dir: string) => void;
    oncancel: () => void;
  } = $props();

  const isLe = $derived(tool === "le");
  let location = $state("");
  let busy = $state(false);
  let error = $state<string | null>(null);
  let touched = false;

  onMount(async () => {
    try {
      const [def, st] = await Promise.all(tool === "le" ? [localeEmuDefaultInstallDir(), localeEmuStatus()] : [mtoolDefaultInstallDir(), mtoolStatus()]);
      if (!touched) location = installParent(st.path, st.valid, def, tool === "le" ? "localeemulator" : "mtool");
    } catch (e) {
      error = String(e);
    }
  });

  async function pick() {
    try {
      const picked = await open({ directory: true, multiple: false, defaultPath: location || undefined });
      if (typeof picked === "string") {
        touched = true;
        location = picked;
      }
    } catch (e) {
      error = String(e);
    }
  }

  async function install() {
    busy = true;
    error = null;
    try {
      oninstalled(await (tool === "le" ? localeEmuInstall : mtoolInstall)(zip, trimLocation(location)));
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="backdrop" role="presentation" onclick={oncancel}>
  <div class="dialog" role="dialog" aria-modal="true" tabindex="-1" use:autofocus
    onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && oncancel()}>
    <p>{isLe ? t("app.leInstallConfirm") : t("app.mtoolInstallConfirm")}</p>
    <div class="label">{t("mtoolDlg.where")}</div>
    <div class="row">
      <input type="text" bind:value={location} oninput={() => (touched = true)} spellcheck="false" disabled={busy} />
      <button onclick={pick} disabled={busy}>{t("mtoolDlg.pick")}</button>
    </div>
    <small class="hint">{isLe ? t("leDlg.hint", { loc: trimLocation(location) }) : t("mtoolDlg.hint", { loc: trimLocation(location) })}</small>
    <small class="hint">{t("mtoolDlg.notInApp")}</small>
    {#if error}<small class="err">{error}</small>{/if}
    <div class="actions">
      <button onclick={oncancel} disabled={busy}>{t("common.cancel")}</button>
      <button class="ok" onclick={install} disabled={busy || !location.trim()}>{t("app.mtoolInstall")}</button>
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.6); display: grid; place-items: center; z-index: 60; }
  .dialog { background: var(--bg-2); border: 1px solid #3a4f66; border-radius: 4px; padding: 20px; width: min(560px, 90vw); display: flex; flex-direction: column; gap: 8px; }
  p { margin: 0; overflow-wrap: anywhere; }
  .label { font-weight: 600; }
  .row { display: flex; gap: 8px; }
  input { flex: 1; min-width: 0; }
  .hint { color: var(--text-dim); overflow-wrap: anywhere; }
  .err { color: #e06c6c; overflow-wrap: anywhere; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 8px; }
  .ok { background: var(--play-to); color: #fff; }
</style>
