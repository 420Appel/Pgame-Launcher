/** Parent folder for an installation of MTool (`leaf` "mtool") or Locale Emulator ("localeemulator"): that of the current valid folder, otherwise the default. */
export function installParent(path: string | null, valid: boolean, fallback: string, leaf = "mtool"): string {
  if (!path || !valid) return fallback;
  const trimmed = path.replace(/[\\/]+$/, "");
  const cut = Math.max(trimmed.lastIndexOf("\\"), trimmed.lastIndexOf("/"));
  if (cut <= 0) return fallback;
  if (trimmed.slice(cut + 1).toLowerCase() !== leaf) return fallback;
  const parent = trimmed.slice(0, cut);
  return /^[A-Za-z]:$/.test(parent) ? parent + "\\" : parent;
}

/** Location without trailing separator, so `<location>\MTool` is composed neatly. */
export function trimLocation(loc: string): string {
  const t = loc.trim();
  return /^[A-Za-z]:[\\/]+$/.test(t) ? t.slice(0, 2) : t.replace(/[\\/]+$/, "");
}
