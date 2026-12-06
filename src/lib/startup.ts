/** On the first start (no path set) there is nothing to load; then no refresh and no error banner. */
export function shouldRefreshOnStart(libraryPath: string | null): boolean {
  return libraryPath !== null && libraryPath !== "";
}

/** Open Settings if there is no path, or if loading a configured path failed. */
export function needsSettingsOnStart(libraryPath: string | null, loadOk: boolean): boolean {
  return !shouldRefreshOnStart(libraryPath) || !loadOk;
}
