import { describe, expect, it } from "vitest";
import { createRunner } from "./runner";
import { errorText } from "./errors";

describe("errorText", () => {
  it("strips the error code prefix", () => {
    expect(errorText("[NOT_ORGANIZED] Organize the library first")).toBe("Organize the library first");
    expect(errorText("Plain message")).toBe("Plain message");
  });
  it("runner shows the stripped text", async () => {
    let shown: string | null = null;
    await createRunner((m) => (shown = m)).action(() => Promise.reject("[NOT_ORGANIZED] Organize first"));
    expect(shown).toBe("Organize first");
  });
});
