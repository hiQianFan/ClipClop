import { describe, expect, it } from "vitest";
import { BoundedCache, estimateBytes } from "./bounded-cache";

describe("BoundedCache", () => {
  it("evicts least-recently-used entries when exceeding entry or byte limits", () => {
    const cache = new BoundedCache<string>(3, 16, (value) => estimateBytes(value));
    cache.set("a", "111"); // 6 bytes
    cache.set("b", "222"); // 6 bytes -> total 12
    expect(cache.get("a")).toBe("111"); // b is now oldest

    cache.set("c", "333"); // 6 bytes -> total 18 > 16, evicts b
    expect(cache.has("b")).toBe(false);
    expect(cache.has("a")).toBe(true);
    expect(cache.has("c")).toBe(true);
    expect(cache.totalBytes).toBe(12);

    cache.set("d", "4"); // 2 bytes -> total 14
    cache.set("e", "5"); // 2 bytes -> 4 entries > 3, evicts a
    expect(cache.has("a")).toBe(false);
    expect(cache.size).toBe(3);
  });

  it("drops oversized single entries without corrupting byte accounting", () => {
    const cache = new BoundedCache<string>(4, 8, (value) => estimateBytes(value));
    cache.set("small", "ab"); // 4 bytes
    cache.set("huge", "12345"); // 10 bytes > 8
    expect(cache.has("huge")).toBe(false);
    expect(cache.totalBytes).toBe(4);
    cache.clear();
    expect(cache.totalBytes).toBe(0);
    expect(cache.size).toBe(0);
  });
});
