import { describe, expect, it, vi } from "vitest";
import { awaitShot, clampRow, cleanDescription, createRest, createWheelGate, heroMeta, releaseYear, starRating, starText, stepRow, wheelDir } from "./ubiquity";

describe("ubiquity hero helpers", () => {
  it("haalt het jaar uit released", () => {
    expect(releaseYear("2021-03-04")).toBe("2021");
    expect(releaseYear("March 5, 2019")).toBe("2019");
    expect(releaseYear("12345678")).toBeNull();
    expect(releaseYear(null)).toBeNull();
    expect(releaseYear("onbekend")).toBeNull();
  });
  it("rondt sterren af op halve", () => {
    expect(starRating(90)).toBe(4.5);
    expect(starRating(85)).toBe(4.5);
    expect(starRating(100)).toBe(5);
    expect(starRating(0)).toBe(0);
    expect(starRating(73)).toBe(3.5);
    expect(starRating(130)).toBe(5);
    expect(starRating(null)).toBeNull();
    expect(starRating(NaN)).toBeNull();
  });
  it("formatteert sterren", () => {
    expect(starText(4)).toBe("★ 4");
    expect(starText(3.5)).toBe("★ 3.5");
  });
  it("bouwt de metaregel zonder lege delen", () => {
    expect(heroMeta({ developer: "Dev", released: "2020-01-01", rating: 80, engine: "Unity" })).toEqual(["Dev", "2020", "★ 4", "Unity"]);
    expect(heroMeta({ developer: " ", released: null, rating: 0, engine: "" })).toEqual([]);
  });
});

describe("cleanDescription", () => {
  it("drops metadata header lines and bare URLs", () => {
    const raw = "Language : Japanese Developer : sweetspot Released date : 2024-10-26\nhttps://www.dlsite.com/maniax/work/=/product_id/RJ01248810.html\n18+ The protagonist, Luke, runs an inn.";
    expect(cleanDescription(raw)).toBe("18+ The protagonist, Luke, runs an inn.");
  });
  it("keeps normal colons in prose", () => {
    expect(cleanDescription("Warning: this game is hard.\nHave fun")).toBe("Warning: this game is hard.\nHave fun");
  });
  it("returns null when nothing is left", () => {
    expect(cleanDescription("Circle : Foo\nhttps://x.test/a")).toBeNull();
    expect(cleanDescription(null)).toBeNull();
  });
  it("collapses 3+ newlines to 2", () => {
    expect(cleanDescription("a\n\n\n\nb")).toBe("a\n\nb");
  });
});

describe("createRest", () => {
  it("applies only the last id after the delay", () => {
    vi.useFakeTimers();
    const seen: (number | null)[] = [];
    const r = createRest(150, (id) => seen.push(id));
    r.set(1); vi.advanceTimersByTime(100); r.set(2); vi.advanceTimersByTime(149);
    expect(seen).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(seen).toEqual([2]);
    r.set(2); vi.advanceTimersByTime(200);
    expect(seen).toEqual([2]);
    vi.useRealTimers();
  });
  it("cancel drops a pending id", () => {
    vi.useFakeTimers();
    const seen: (number | null)[] = [];
    const r = createRest(50, (id) => seen.push(id));
    r.set(3); r.cancel(); vi.advanceTimersByTime(100);
    expect(seen).toEqual([]);
    vi.useRealTimers();
  });
  it("cancel forgets the applied id so the same id applies again", () => {
    vi.useFakeTimers();
    const seen: (number | null)[] = [];
    const r = createRest(50, (id) => seen.push(id));
    r.set(1); vi.advanceTimersByTime(60);
    r.cancel();
    r.set(1); vi.advanceTimersByTime(60);
    expect(seen).toEqual([1, 1]);
    vi.useRealTimers();
  });
});

describe("awaitShot", () => {
  const setup = (waitMs = 300) => {
    vi.useFakeTimers();
    let resolve!: (s: string | null) => void;
    const p = new Promise<string | null>((r) => { resolve = r; });
    const calls: string[] = [];
    const cancel = awaitShot(p, waitMs, (s) => calls.push(`show:${s}`), (s) => calls.push(`late:${s}`));
    return { resolve, calls, cancel };
  };
  it("shows the screenshot when it arrives in time", async () => {
    const { resolve, calls } = setup();
    resolve("s"); await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(500);
    expect(calls).toEqual(["show:s"]);
    vi.useRealTimers();
  });
  it("shows null at the deadline, then the late screenshot once", async () => {
    const { resolve, calls } = setup();
    await vi.advanceTimersByTimeAsync(300);
    expect(calls).toEqual(["show:null"]);
    resolve("s"); await vi.advanceTimersByTimeAsync(0);
    expect(calls).toEqual(["show:null", "late:s"]);
    vi.useRealTimers();
  });
  it("cancel silences everything", async () => {
    const { resolve, calls, cancel } = setup();
    cancel(); resolve("s"); await vi.advanceTimersByTimeAsync(500);
    expect(calls).toEqual([]);
    vi.useRealTimers();
  });
});

describe("row switching helpers", () => {
  it("stepRow does not wrap", () => {
    expect(stepRow(0, -1, 3)).toBeNull();
    expect(stepRow(0, 1, 3)).toBe(1);
    expect(stepRow(2, 1, 3)).toBeNull();
    expect(stepRow(2, -1, 3)).toBe(1);
  });
  it("clampRow keeps the index in range", () => {
    expect(clampRow(5, 3)).toBe(2);
    expect(clampRow(-1, 3)).toBe(0);
    expect(clampRow(1, 0)).toBe(0);
  });
  it("wheelDir only reacts to vertical deltas", () => {
    expect(wheelDir(0, 100)).toBe(1);
    expect(wheelDir(0, -100)).toBe(-1);
    expect(wheelDir(120, 10)).toBeNull();
    expect(wheelDir(0, 0)).toBeNull();
  });
  it("wheel gate passes once per flick", () => {
    let t = 0;
    const gate = createWheelGate(150, () => t);
    expect(gate.pass()).toBe(true);
    t = 50; expect(gate.pass()).toBe(false);
    t = 120; expect(gate.pass()).toBe(false);
    t = 300; expect(gate.pass()).toBe(true);
  });
});
