import { describe, expect, it } from "vitest";
import { HistorySession, type HistorySessionApi } from "./session.svelte";
import type { ClipDetail, ClipSummary, HistoryPage } from "./types";

const item = (id: string): ClipSummary => ({
  id,
  content_type: "text",
  preview: id,
  source_app: null,
  created_at: "2026-01-01T00:00:00Z",
  last_used_at: "2026-01-01T00:00:00Z",
  byte_size: 1,
  metadata: {},
});
const detail = (id: string): ClipDetail => ({ ...item(id), plain_text: id, flavors: [] });
const page = (ids: string[], current = 1, totalPages = 1): HistoryPage => ({
  items: ids.map(item),
  page: current,
  page_size: 10,
  total: ids.length,
  total_pages: totalPages,
});

function api(overrides: Partial<HistorySessionApi> = {}): HistorySessionApi {
  return {
    queryHistory: async () => page(["a", "b"]),
    getClip: async (id) => detail(id),
    deleteClip: async () => {},
    ...overrides,
  };
}

describe("HistorySession", () => {
  it("preserves a selection that exists after refresh", async () => {
    const session = new HistorySession(api());
    await session.refresh();
    await session.select("b");
    await session.refresh();
    expect(session.selectedId).toBe("b");
  });

  it("passes active filters to the paged backend query", async () => {
    let received;
    const session = new HistorySession(api({
      queryHistory: async (_query, _page, filters) => { received = filters; return page(["a"]); },
    }));
    session.filters.content_type = "image";
    session.filters.time_range = "week";
    await session.refresh();
    expect(received).toEqual({ content_type: "image", source_id: null, time_range: "week" });
  });

  it("reloads cached detail when its last-used timestamp changes", async () => {
    let lastUsed = "2026-01-01T00:00:00Z";
    let detailRequests = 0;
    const session = new HistorySession(api({
      queryHistory: async () => ({ ...page(["a"]), items: [{ ...item("a"), last_used_at: lastUsed }] }),
      getClip: async (id) => ({ ...detail(id), last_used_at: lastUsed, plain_text: `${++detailRequests}` }),
    }));
    await session.refresh();
    lastUsed = "2026-01-02T00:00:00Z";
    await session.refresh();
    expect(session.detail?.last_used_at).toBe(lastUsed);
    expect(detailRequests).toBe(2);
  });

  it("ignores stale detail responses", async () => {
    const resolvers = new Map<string, (value: ClipDetail) => void>();
    const session = new HistorySession(api({
      getClip: (id) => new Promise((resolve) => resolvers.set(id, resolve)),
    }));
    const first = session.select("a");
    const second = session.select("b");
    resolvers.get("b")?.(detail("b"));
    await second;
    resolvers.get("a")?.(detail("a"));
    await first;
    expect(session.detail?.id).toBe("b");
  });

  it("reports stale refreshes so callers do not restore obsolete focus", async () => {
    const resolvers: Array<(value: HistoryPage) => void> = [];
    const session = new HistorySession(api({
      queryHistory: () => new Promise((resolve) => resolvers.push(resolve)),
    }));
    const first = session.refresh(1);
    const second = session.refresh(2);
    resolvers[1]?.(page(["new"], 2, 2));
    await expect(second).resolves.toBe(true);
    resolvers[0]?.(page(["old"], 1, 2));
    await expect(first).resolves.toBe(false);
    expect(session.page.page).toBe(2);
  });

  it("selects the next row after deletion", async () => {
    const session = new HistorySession(api());
    await session.refresh();
    await session.deleteSelected();
    expect(session.selectedId).toBe("b");
  });

  it("clamps deletion of the final row to the previous page", async () => {
    const requested: number[] = [];
    const session = new HistorySession(api({
      queryHistory: async (_query, current) => {
        requested.push(current);
        return current === 2 ? page(["a"], 2, 2) : page(["z"], 1, 1);
      },
    }));
    await session.refresh(2);
    await session.deleteSelected();
    expect(requested).toEqual([2, 1]);
    expect(session.page.page).toBe(1);
  });

  it("clamps a page invalidated by concurrent retention or deletion", async () => {
    const requested: number[] = [];
    const session = new HistorySession(api({
      queryHistory: async (_query, current) => {
        requested.push(current);
        return current === 3 ? page([], 3, 2) : page(["last"], 2, 2);
      },
    }));
    await session.refresh(3);
    expect(requested).toEqual([3, 2]);
    expect(session.page.page).toBe(2);
    expect(session.selectedId).toBe("last");
  });

  it("bounds cached details to the 2 MiB / 50-item budget and evicts LRU entries", async () => {
    let fetches = 0;
    const largeText = "x".repeat(600 * 1024); // ~1.2 MiB UTF-16 estimate
    const session = new HistorySession(api({
      getClip: async (id) => {
        fetches += 1;
        return { ...detail(id), plain_text: largeText };
      },
    }));
    await session.select("a");
    expect(fetches).toBe(1);
    await session.select("b");
    expect(fetches).toBe(2);
    await session.select("b"); // hits cache
    expect(fetches).toBe(2);
    await session.select("a"); // evicted when b pushed total over 2 MiB
    expect(fetches).toBe(3);
  });

  it("does not populate cache from an in-flight getClip after clearCaches", async () => {
    let resolveClip!: (value: ClipDetail) => void;
    let calls = 0;
    const session = new HistorySession(api({
      getClip: (id) => {
        calls += 1;
        if (calls === 1) {
          return new Promise((resolve) => { resolveClip = resolve; });
        }
        return Promise.resolve({ ...detail(id), plain_text: "fresh" });
      },
    }));

    const pending = session.select("a");
    session.clearCaches();
    resolveClip({ ...detail("a"), plain_text: "stale" });
    await pending;

    await session.select("a");
    expect(calls).toBe(2);
    expect(session.detail?.plain_text).toBe("fresh");
  });

  it("releases active detail on releaseDetail and ignores late arrivals", async () => {
    let resolveClip!: (value: ClipDetail) => void;
    const session = new HistorySession(api({
      getClip: () => new Promise((resolve) => { resolveClip = resolve; }),
    }));
    const pending = session.select("a");
    session.releaseDetail();
    expect(session.detail).toBeNull();
    expect(session.detailPending).toBe(false);
    resolveClip(detail("a"));
    await pending;
    expect(session.detail).toBeNull();
  });

});
