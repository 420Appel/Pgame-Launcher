<script lang="ts">
  import type { PlaySessionView, VersionInfo } from "$lib/api";
  import { engineName, versionName } from "$lib/format";
  import { sessionLabel } from "$lib/play";
  import { playLabel } from "$lib/startMethod";
  import type { PlayWith } from "$lib/api";
  import { t } from "$lib/i18n/index.svelte";

  let {
    versions,
    defaultVersion,
    disabled = false,
    readOnly = false,
    onplay,
    onpick,
    gameId,
    pinned = false,
    onsetdefault,
    session = null,
    method = null,
    mtool = false,
    jpLocale = false,
    ononce = () => {},
  }: {
    /** Active start method (only if it is available now); `null` is Normal. */
    method?: PlayWith | null;
    /** MTool is available now (supported engine, valid MTool folder, exe as target). */
    mtool?: boolean;
    /** Locale Emulator is available now. */
    jpLocale?: boolean;
    /** One-off start with a different method; does not change the saved choice. */
    ononce?: (v: VersionInfo, method: PlayWith | "normal") => void;
    /** Running session of the default version (running/grace). */
    session?: PlaySessionView | null;
    gameId: number;
    /** Has the user pinned the default version? */
    pinned?: boolean;
    onsetdefault: (gameId: number, versionId: number | null) => void;
    versions: VersionInfo[];
    defaultVersion: VersionInfo;
    disabled?: boolean;
    readOnly?: boolean;
    onplay: (v: VersionInfo) => void;
    onpick: (v: VersionInfo) => void;
  } = $props();

  let open = $state(false);
  const needsExe = $derived(defaultVersion.target === null);

  function choose(v: VersionInfo) {
    open = false;
    if (v.target === null) onpick(v);
    else onplay(v);
  }
</script>

<div class="wrap">
  <div class="split">
    <button
      class="play"
      class:running={session !== null}
      disabled={disabled || session !== null || (needsExe && readOnly)}
      title={needsExe && readOnly ? t("common.readOnly") : undefined}
      onclick={() => (needsExe ? onpick(defaultVersion) : onplay(defaultVersion))}
    >
      {session ? sessionLabel(session) : needsExe ? t("play.chooseExe") : playLabel(method)}
    </button>
    <button class="arrow" aria-label={t("play.versions")} {disabled} onclick={() => (open = !open)}>▾</button>
  </div>
  {#if open}
    <ul class="menu">
      {#if method !== null}
        <li>
          <button class="item" disabled={disabled || session !== null} onclick={() => { open = false; ononce(defaultVersion, "normal"); }}>
            <span>{method === "mtool" ? t("play.onceWithoutMtool") : t("play.onceWithoutJp")}</span>
          </button>
        </li>
      {/if}
      {#if mtool && method !== "mtool"}
        <li>
          <button class="item" disabled={disabled || session !== null} onclick={() => { open = false; ononce(defaultVersion, "mtool"); }}>
            <span>{t("play.onceMtool")}</span>
          </button>
        </li>
      {/if}
      {#if jpLocale && method !== "jpLocale"}
        <li>
          <button class="item" disabled={disabled || session !== null} onclick={() => { open = false; ononce(defaultVersion, "jpLocale"); }}>
            <span>{t("play.onceJp")}</span>
          </button>
        </li>
      {/if}
      {#each versions as v (v.id)}
        {@const isPinned = pinned && v.id === defaultVersion.id}
        <li>
          <button
            class="item"
            disabled={disabled || (v.target === null && readOnly)}
            title={v.target === null && readOnly ? t("common.readOnly") : undefined}
            onclick={() => choose(v)}>
            <span>{versionName(v)}</span>
            <small>{engineName(v.engine)}{v.target === null ? ` · ${t("play.pickExeSuffix")}` : ""}</small>
          </button>
          <button
            class="star"
            disabled={disabled || readOnly}
            aria-label={isPinned ? t("play.defaultNewest") : t("play.setDefault")}
            title={isPinned ? t("play.defaultNewest") : t("play.setDefault")}
            onclick={() => { open = false; onsetdefault(gameId, isPinned ? null : v.id); }}>
            {isPinned ? "★" : "☆"}
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .wrap { position: relative; display: inline-block; }
  .split { display: flex; }
  .play {
    background: linear-gradient(to right, var(--play-from), var(--play-to));
    color: #fff; font-size: 18px; font-weight: 700; padding: 12px 36px;
    border-radius: 3px 0 0 3px;
  }
  .play.running { background: #4a5563; font-size: 15px; }
  .play:hover:not(:disabled) { background: linear-gradient(to right, #6a9114, #86c428); }
  .arrow {
    background: var(--play-to); color: #fff; padding: 0 12px; border-radius: 0 3px 3px 0;
    border-left: 1px solid #3d5a0a;
  }
  .arrow:hover:not(:disabled) { background: #86c428; }
  .menu {
    position: absolute; z-index: 10; left: 0; top: 100%; margin: 4px 0 0; padding: 4px; list-style: none;
    min-width: 260px; background: #1b2838; border: 1px solid #3a4f66; border-radius: 3px;
    box-shadow: 0 4px 16px rgba(0, 0, 0, 0.6);
  }
  .menu li { display: flex; align-items: center; }
  .menu button {
    background: transparent; text-align: left;
  }
  .menu .item { flex: 1; display: flex; flex-direction: column; align-items: flex-start; }
  .menu .star { padding: 6px 10px; font-size: 16px; }
  small { color: var(--text-dim); }
</style>
