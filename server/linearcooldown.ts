import { createHash } from "node:crypto";
import type { SharedCooldowns } from "./linear.ts";
import { keepLater, type RedisLink, spendReadBudget } from "./redis.ts";

/**
 * The Linear rate-limit deadlines of all instances. A scope has the hash of a credential, and the query for the limit
 * of one endpoint. The key is a hash of the scope. While Redis is down, or when it does not answer in the time that
 * the request has for it, each instance uses its own deadlines.
 */
export function redisCooldowns(redis: RedisLink, prefix: string, now: () => number): SharedCooldowns {
  const key = (scope: string) => prefix + "linear-cooldown:" + createHash("sha256").update(scope).digest("hex");
  return {
    async read(scopes) {
      if (redis.down) return [];
      try { return (await spendReadBudget(() => redis.run((client) => client.mget(...scopes.map(key))))).map(Number); }
      catch { return []; }
    },
    async hold(scopes, until) {
      const left = Math.ceil(until - now());
      if (redis.down || left <= 0) return;
      // The write starts also when the request has no time left. It then ends without the request.
      const saved = redis.write((client) => client.eval(keepLater, scopes.length, ...scopes.map(key), until, left)).catch(() => {});
      await spendReadBudget(() => saved).catch(() => {});
    },
  };
}
