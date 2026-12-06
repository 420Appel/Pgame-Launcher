<script lang="ts">
  import { gradientFor, initial } from "$lib/format";
  import { assetUrl } from "$lib/media";

  /** Cover (absolute path) or null: then the letter placeholder stays. */
  let { path, title, letterSize = "2.2em" }: { path: string | null; title: string; letterSize?: string } = $props();

  // Remember per path whether it loaded or failed. An effect that resets on a new path
  // ran after a `load` from the cache (e.g. the same cover already in the grid) and left the image
  // invisible for good; this way the status always belongs to the path that is shown now.
  let loadedFor = $state<string | null>(null);
  let failedFor = $state<string | null>(null);
  const loaded = $derived(path !== null && loadedFor === path);
  const failed = $derived(path !== null && failedFor === path);

  /** Image that was already complete before the `load` handler existed (from the cache). */
  function ready(img: HTMLImageElement) {
    const p = path;
    if (img.complete && img.naturalWidth > 0) loadedFor = p;
  }
</script>

<span class="cover" style:background={gradientFor(title)}>
  {#if !loaded}<span class="letter" style:font-size={letterSize}>{initial(title)}</span>{/if}
  {#if path && !failed}
    {#key path}
      <img src={assetUrl(path)} alt="" loading="lazy" decoding="async" class:loaded use:ready
        onload={() => (loadedFor = path)} onerror={() => (failedFor = path)} />
    {/key}
  {/if}
</span>

<style>
  .cover { position: absolute; inset: 0; display: grid; place-items: center; overflow: hidden; border-radius: inherit; }
  .letter { font-weight: 700; color: #fff; opacity: 0.35; filter: blur(1.5px); }
  img { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: cover; opacity: 0; transition: opacity 0.2s; }
  img.loaded { opacity: 1; }
</style>
