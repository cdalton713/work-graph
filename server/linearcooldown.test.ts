import { randomUUID } from "node:crypto";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { redisCooldowns } from "./linearcooldown.ts";
import { connectRedis, type RedisLink } from "./redis.ts";
import { startTestRedis, testRedis } from "./testing/redis.ts";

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

  it("does not wait for Redis, and gives no error, while Redis is not ready", async () => {
    const closed = connectRedis(server.url);
    closed.close();
    const run = vi.spyOn(closed, "run"), write = vi.spyOn(closed, "write");
    const cooldowns = redisCooldowns(closed, "test:", Date.now);
    expect(await cooldowns.read(["scope"])).toEqual([]);
    await cooldowns.hold(["scope"], Date.now() + 1000);
    expect([run, write].flatMap((spy) => spy.mock.calls)).toEqual([]);
  });
});
