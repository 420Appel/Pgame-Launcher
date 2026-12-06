import { errorText } from "./errors";

/** Error handling for commands: user actions reset the error, background refreshes never do. */
export function createRunner(setError: (message: string | null) => void) {
  async function exec<T>(fn: () => Promise<T>): Promise<T | undefined> {
    try {
      return await fn();
    } catch (e) {
      setError(errorText(e));
      return undefined;
    }
  }
  return {
    /** User-initiated: clears the previous error first. */
    action<T>(fn: () => Promise<T>): Promise<T | undefined> {
      setError(null);
      return exec(fn);
    },
    /** Internal refresh: may set an error on failure, never clears one. */
    quiet<T>(fn: () => Promise<T>): Promise<T | undefined> {
      return exec(fn);
    },
  };
}
