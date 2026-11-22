import { afterEach, describe, expect, it } from "vitest";
import { installPolyfills } from "./polyfills";

const saved = {
  objectGroupBy: Object.getOwnPropertyDescriptor(Object, "groupBy"),
  mapGroupBy: Object.getOwnPropertyDescriptor(Map, "groupBy"),
  at: Object.getOwnPropertyDescriptor(Array.prototype, "at"),
  findLastIndex: Object.getOwnPropertyDescriptor(Array.prototype, "findLastIndex"),
};

afterEach(() => {
  if (saved.objectGroupBy) Object.defineProperty(Object, "groupBy", saved.objectGroupBy);
  if (saved.mapGroupBy) Object.defineProperty(Map, "groupBy", saved.mapGroupBy);
  if (saved.at) Object.defineProperty(Array.prototype, "at", saved.at);
  if (saved.findLastIndex) Object.defineProperty(Array.prototype, "findLastIndex", saved.findLastIndex);
});

// F12: foliate-js calls these, which Safari only has from 15.4 / 17.4 (macOS 11 stops at 16.x).
describe("built-ins older Safari lacks", () => {
  it("are added when missing and behave like the real ones", () => {
    const o = Object as unknown as Record<string, unknown>;
    const m = Map as unknown as Record<string, unknown>;
    const a = Array.prototype as unknown as Record<string, unknown>;
    delete o.groupBy;
    delete m.groupBy;
    delete a.at;
    delete a.findLastIndex;
    installPolyfills();
    const groupBy = o.groupBy as (items: number[], f: (n: number) => string) => Record<string, number[]>;
    expect(groupBy([1, 2, 3, 4], (n) => (n % 2 ? "odd" : "even"))).toEqual({ odd: [1, 3], even: [2, 4] });
    const mapGroupBy = m.groupBy as (items: string[], f: (s: string) => string | null) => Map<string | null, string[]>;
    const byRefines = mapGroupBy(["a", "b", "c"], (s) => (s === "b" ? null : "#x"));
    expect(byRefines.get("#x")).toEqual(["a", "c"]);
    expect(byRefines.get(null)).toEqual(["b"]);
    const at = a.at as (this: number[], i: number) => number | undefined;
    expect(at.call([1, 2, 3], -1)).toBe(3);
    expect(at.call([1, 2, 3], 5)).toBeUndefined();
    const fli = a.findLastIndex as (this: number[], f: (n: number) => boolean) => number;
    expect(fli.call([1, 2, 3, 2], (n) => n === 2)).toBe(3);
  });

  it("leave existing ones alone", () => {
    const before = Object.getOwnPropertyDescriptor(Map, "groupBy")?.value;
    installPolyfills();
    expect(Object.getOwnPropertyDescriptor(Map, "groupBy")?.value).toBe(before);
  });
});
