import { randomUUID } from "node:crypto";
import { performance } from "node:perf_hooks";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { redisCooldowns } from "./linearcooldown.ts";
import { connectRedis, type RedisLink, spendReadBudget, withReadBudget } from "./redis.ts";
import { localRedis, startLocalRedis, startTestRedis, testRedis } from "./testing/redis.ts";

describe.skipIf(!testRedis)("shared Linear cooldowns", () => {
  let server: Awaited<ReturnType<typeof startTestRedis>>;
  let first: RedisLink, second: RedisLink;
  beforeAll(async () => {
    server = await startTestRedis();
    first = connectRedis(server.url);
    second = connectRedis(server.url);
    await Promise.all([first.waitReady(), second.waitReady()]);
  });
  afterAll(async () => { first?.close(); second?.close(); await server?.close(); });

  it("keeps the later deadline until it ends, with no credential or query in a key", async () => {
    const prefix = `test:${randomUUID()}:`;
    const now = Date.now();
    const a = redisCooldowns(first, prefix, () => now), b = redisCooldowns(second, prefix, () => now);
    await a.hold(["secret-scope", "secret-scopequery{viewer}"], now + 60_000);
    await b.hold(["secret-scope"], now + 10_000);
    expect(await b.read(["secret-scope", "secret-scopequery{viewer}", "other"])).toEqual([now + 60_000, now + 60_000, 0]);
    await b.hold(["secret-scope"], now + 90_000);
    expect(await a.read(["secret-scope"])).toEqual([now + 90_000]);
    const keys = await first.run((client) => client.keys(prefix + "*"));
    expect(keys).toHaveLength(2);
    for (const key of keys) {
      expect(key.slice(prefix.length)).toMatch(/^linear-cooldown:[0-9a-f]{64}$/);
      const ttl = await first.run((client) => client.pttl(key));
      expect(ttl).toBeGreaterThan(30_000);
      expect(ttl).toBeLessThanOrEqual(90_000);
    }
    await a.hold(["ended"], now);
    expect(await b.read(["ended"])).toEqual([0]);
  });

  it("starts a lazy connection, and does not wait for one that is down", async () => {
    const lazy = connectRedis(server.url, undefined, undefined, true);
    try {
      const prefix = `test:${randomUUID()}:`, until = Date.now() + 60_000;
      await redisCooldowns(first, prefix, Date.now).hold(["scope"], until);
      expect(await redisCooldowns(lazy, prefix, Date.now).read(["scope"])).toEqual([until]);
    } finally { lazy.close(); }
    const run = vi.spyOn(lazy, "run"), write = vi.spyOn(lazy, "write");
    const cooldowns = redisCooldowns(lazy, "test:", Date.now);
    expect(await cooldowns.read(["scope"])).toEqual([]);
    await cooldowns.hold(["scope"], Date.now() + 1000);
    expect([run, write].flatMap((spy) => spy.mock.calls)).toEqual([]);
  });

  it.skipIf(!localRedis)("reads the shared deadlines again after a refused write, with one recovery for all reads", async () => {
    const own = await startLocalRedis(), admin = connectRedis(own.url), lazy = connectRedis(own.url, undefined, undefined, true);
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      let at = Date.now();
      const until = at + 90_000, prefix = `test:${randomUUID()}:`;
      const cooldowns = redisCooldowns(lazy, prefix, () => at);
      const check = vi.spyOn(lazy, "checkWrites");
      const memory = (limit: string) => admin.run((client) => client.config("SET", "maxmemory", limit));
      await redisCooldowns(admin, prefix, () => at).hold(["scope"], until);
      await memory("1");
      await cooldowns.hold(["other"], until);
      expect(lazy.refusesWrites).toBe(true);
      // Redis still refuses: one attempt, and no other one for some seconds.
      expect(await Promise.all([cooldowns.read(["scope"]), cooldowns.read(["scope"])])).toEqual([[], []]);
      expect(await cooldowns.read(["scope"])).toEqual([]);
      expect(check).toHaveBeenCalledOnce();
      await memory("0");
      at += 5_000;
      expect(await Promise.all([cooldowns.read(["scope"]), cooldowns.read(["scope"])])).toEqual([[until], [until]]);
      expect(check).toHaveBeenCalledTimes(2);
    } finally { warn.mockRestore(); lazy.close(); admin.close(); await own.close(); }
  });

  it("waits at most 500 ms in one request for a Redis that does not answer", async () => {
    const silent = () => new Promise<never>(() => {});
    const write = vi.fn(silent);
    const cooldowns = redisCooldowns({ ...first, down: false, run: silent, write }, "test:", Date.now);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    let at = 0;
    vi.spyOn(performance, "now").mockImplementation(() => at);
    const advance = async (ms: number) => { at += ms; await vi.advanceTimersByTimeAsync(ms); };
    try {
      let done = "";
      const request = withReadBudget(async () => {
        await spendReadBudget(() => new Promise((resolve) => setTimeout(resolve, 200)));
        await Promise.all([cooldowns.read(["a"]), cooldowns.read(["b"])]);
        done += "read ";
        expect(await cooldowns.read(["scope"])).toEqual([]);
        await cooldowns.hold(["scope"], Date.now() + 60_000);
        done += "held";
      });
      await advance(200);
      await advance(299);
      expect(done).toBe("");
      await advance(1);
      expect(done).toBe("read held");
      expect(write).toHaveBeenCalledOnce();
      await request;
    } finally { vi.useRealTimers(); vi.restoreAllMocks(); }
  });
});
