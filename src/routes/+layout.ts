// Tauri doesn't have a Node.js server to do proper SSR
// so we use adapter-static with a fallback to index.html to put the site in SPA mode
// See: https://svelte.dev/docs/kit/single-page-apps
// See: https://v2.tauri.app/start/frontend/sveltekit/ for more info
import { getSettings } from "$lib/api";
import { isLang, setLang } from "$lib/i18n/index.svelte";

export const ssr = false;

// Load the language before the first render, so there is no flash of another language.
export const load = async () => {
  try {
    const s = await getSettings();
    if (isLang(s.language)) setLang(s.language);
  } catch {
    // Without a backend (e.g. a bare browser) the default language stays.
  }
};
