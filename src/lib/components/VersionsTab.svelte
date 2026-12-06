<script lang="ts">
  import type { GameDetails, GameSummary, VersionInfo } from "$lib/api";
  import { engineName, relativeTime, versionName } from "$lib/format";
  import { formatBytes } from "$lib/importer";
  import { formatPlaytime } from "$lib/play";
  import { locale, t } from "$lib/i18n/index.svelte";

  let {
    game,
    details,
    busy = false,
    readOnly = false,
    onplay,
    onfolder,
    onpickexe,
    onsetdefault,
  }: {
    game: GameSummary;
    details: GameDetails | null;
    busy?: boolean;
    readOnly?: boolean;
    onplay: (v: VersionInfo) => void;
    onfolder: (v: VersionInfo) => void;
    onpickexe: (v: VersionInfo) => void;
    onsetdefault: (gameId: number, versionId: number | null) => void;
  } = $props();

  const extra = (id: number) => details?.versions.find((d) => d.versionId === id);
  const date = (s: number) => new Date(s * 1000).toLocaleDateString(locale());
</script>

<div class="tab">
  <table>
    <thead>
      <tr><th>{t("versions.col.version")}</th><th>{t("versions.col.engine")}</th><th>{t("versions.col.size")}</th><th>{t("versions.col.added")}</th><th>{t("versions.col.lastPlayed")}</th><th>{t("versions.col.playtime")}</th><th></th></tr>
    </thead>
    <tbody>
      {#each game.versions as v (v.id)}
        {@const d = extra(v.id)}
        {@const isPinned = game.defaultPinned && v.id === game.defaultVersionId}
        <tr>
          <td>{versionName(v)}</td>
          <td>{engineName(v.engine)}</td>
          <td>{d?.sizeBytes != null ? formatBytes(d.sizeBytes) : "—"}</td>
          <td>{date(v.addedAt)}</td>
          <td>{relativeTime(v.lastPlayed)}</td>
          <td>{formatPlaytime(v.playtimeSecs)}</td>
          <td class="btns">
            <button disabled={busy || v.target === null} title={t("play.playTitle")} onclick={() => onplay(v)}>{t("play.play")}</button>
            <button title={t("versions.openFolder")} onclick={() => onfolder(v)}>📁</button>
            <button disabled={readOnly} title={t("detail.pickOtherExe")} onclick={() => onpickexe(v)}>{t("versions.exe")}</button>
            <button disabled={busy || readOnly}
              title={isPinned ? t("play.defaultNewest") : t("play.setDefault")}
              onclick={() => onsetdefault(game.id, isPinned ? null : v.id)}>{isPinned ? "★" : "☆"}</button>
          </td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .tab { padding: 16px 32px 32px; overflow-x: auto; }
  table { border-collapse: collapse; width: 100%; }
  th { text-align: left; color: var(--text-dim); font-size: 12px; text-transform: uppercase; padding: 4px 10px; }
  td { padding: 6px 10px; border-top: 1px solid #0e1218; }
  .btns { display: flex; gap: 4px; white-space: nowrap; }
</style>
