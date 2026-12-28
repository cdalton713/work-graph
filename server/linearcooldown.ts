import { createHash } from "node:crypto";
import type { SharedCooldowns } from "./linear.ts";
import { keepLater, type RedisLink } from "./redis.ts";

/**
 * The Linear rate-limit deadlines of all instances. A scope has the hash of a credential, and the query for the limit
 * of one endpoint. The key is a hash of the scope. While Redis is not ready, each instance uses its own deadlines:
 * a Linear request does not wait for Redis.
 */
export function redisCooldowns(redis: RedisLink, prefix: string, now: () => number): SharedCooldowns {
  const key = (scope: string) => prefix + "linear-cooldown:" + createHash("sha256").update(scope).digest("hex");
  return {
    async read(scopes) {
      if (!redis.ready) return [];
      try { return (await redis.run((client) => client.mget(...scopes.map(key)))).map(Number); }
      catch { return []; }
    },
    async hold(scopes, until) {
      const left = Math.ceil(until - now());
      if (!redis.ready || left <= 0) return;
      await redis.write((client) => client.eval(keepLater, scopes.length, ...scopes.map(key), until, left)).catch(() => {});
    },
  };
}
