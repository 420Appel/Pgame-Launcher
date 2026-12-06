import { describe, it, expect } from "vitest";
import { createRunner } from "./runner";

function setup() {
  const state = { error: null as string | null };
  const r = createRunner((m) => (state.error = m));
  return { state, r };
}

describe("createRunner", () => {
  it("action error survives a subsequent successful quiet refresh", async () => {
    const { state, r } = setup();
    await r.action(async () => { throw "launch mislukt"; });
    expect(state.error).toBe("launch mislukt");
    await r.quiet(async () => [1]);
    expect(state.error).toBe("launch mislukt");
  });
  it("a new user action clears the old error", async () => {
    const { state, r } = setup();
    await r.action(async () => { throw "oud"; });
    await r.action(async () => 1);
    expect(state.error).toBeNull();
  });
  it("quiet failure sets the error", async () => {
    const { state, r } = setup();
    await r.quiet(async () => { throw new Error("db weg"); });
    expect(state.error).toBe("Error: db weg");
  });
});
