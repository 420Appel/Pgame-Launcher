import { afterEach, describe, expect, it } from "vitest";
import { setLang } from "./i18n/index.svelte";
import type { PlaySessionView, SaveCandidate, SaveInfo } from "./api";
import { bestSaveDir, formatPlaytime, saveSourceText, sessionFor, sessionLabel } from "./play";

const sess = (o: Partial<PlaySessionView>): PlaySessionView => ({
  id: "a", library: "L", gameFolder: "G", versionFolder: "V", startedAt: 0, secs: 720, state: "running",
  note: null, gameId: 1, versionId: 5, ...o,
});
const cand = (o: Partial<SaveCandidate>): SaveCandidate => ({
  path: "C:\\x", location: "userData", source: "Ren'Py", exists: true, newest: null, filePattern: null, ...o,
});
const info = (o: Partial<SaveInfo>): SaveInfo => ({
  overridePath: null, overrideRaw: null, overrideMissing: false, found: [], registry: null, proposals: null, hint: null, ...o,
});

describe("formatPlaytime", () => {
  it.each([
    [0, "Nog niet gespeeld"], [30, "< 1 min"], [59, "< 1 min"], [60, "1 min"], [720, "12 min"],
    [3600, "1 uur"], [12600, "3,5 uur"], [36000, "10 uur"], [151200, "42 uur"],
  ])("%i -> %s", (s, t) => expect(formatPlaytime(s)).toBe(t));
});

describe("sessions", () => {
  it("pending telt niet als draait", () => {
    expect(sessionFor([sess({ state: "pending" })], 5)).toBeNull();
    expect(sessionFor([sess({ state: "grace" })], 5)?.state).toBe("grace");
    expect(sessionFor([sess({})], 6)).toBeNull();
  });
  it("labels", () => {
    expect(sessionLabel(sess({}))).toBe("Speelt nu · 12 min");
    expect(sessionLabel(sess({ state: "grace" }))).not.toBe("");
    expect(sessionLabel(sess({ state: "pending", note: "map bestaat niet" }))).toContain("map bestaat niet");
  });
});

describe("MTool", () => {
  it("wachtende sessie telt als bezig en heeft een label", () => {
    expect(sessionFor([sess({ state: "waiting" })], 5)?.state).toBe("waiting");
    expect(sessionLabel(sess({ state: "waiting" }))).toContain("MTool");
  });
});

describe("bestSaveDir", () => {
  it("override wint", () => expect(bestSaveDir(info({ overridePath: "O", found: [cand({})] }))).toBe("O"));
  it("override ontbreekt -> found", () =>
    expect(bestSaveDir(info({ overridePath: "O", overrideMissing: true, found: [cand({ path: "U" })] }))).toBe("U"));
  it("alleen inGame", () =>
    expect(bestSaveDir(info({ found: [cand({ path: "N", exists: false }), cand({ path: "I", location: "inGame" })] }))).toBe("I"));
  it("niets", () => expect(bestSaveDir(info({ found: [cand({ exists: false })] }))).toBeNull());
  it("userData boven inGame", () =>
    expect(bestSaveDir(info({ found: [cand({ path: "I", location: "inGame" }), cand({ path: "U" })] }))).toBe("U"));
});

describe("saveSourceText", () => {
  it("tekst", () => {
    expect(saveSourceText(cand({ location: "inGame" }))).toBe("Ren'Py · in de gamemap");
    expect(saveSourceText(cand({ exists: false }))).toBe("Ren'Py · gebruikersmap · nog niet aangemaakt");
  });
});

describe("play texts (en)", () => {
  afterEach(() => setLang("nl"));
  it.each([
    [0, "Not played yet"], [30, "< 1 min"], [720, "12 min"], [3600, "1 hour"], [12600, "3.5 hours"], [151200, "42 hours"],
  ])("formatPlaytime %i -> %s", (s, text) => {
    setLang("en");
    expect(formatPlaytime(s)).toBe(text);
  });
  it("session label and save source", () => {
    setLang("en");
    expect(sessionLabel(sess({}))).toBe("Playing now · 12 min");
    expect(saveSourceText(cand({ exists: false }))).toBe("Ren'Py · user folder · not created yet");
  });
});
