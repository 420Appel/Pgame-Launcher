import { convertFileSrc } from "@tauri-apps/api/core";

/** URL for a local media file via the asset protocol (only paths the backend returned). */
export const assetUrl = (path: string): string => convertFileSrc(path);
