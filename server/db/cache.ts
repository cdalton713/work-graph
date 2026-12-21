import { createHash, randomUUID } from "node:crypto";
import { performance } from "node:perf_hooks";
import type { RedisLink } from "../redis.ts";
import type { Query, Sql } from "./sql.ts";

/**
 * Answers of Postgres in Redis, for the reads that connected clients repeat with no user activity. Without it each
 * heartbeat wakes a hosted database, which then never suspends.
 *
 * An answer names the subjects that it depends on (an account ID, or a name such as `plan:…`). Each subject has a
 * generation in Redis, and an answer counts only while each of its generations is the current one.
 *
 * A change holds its subjects just before it commits (`heldTransaction`). The first hold removes the generation, which
 * ends all the answers, and no generation starts while any hold is left. So a subject with a change under way, a dead
 * writer, or a release that failed has no answers: its reads go to Postgres. When Redis does not accept the hold, the
 * change fails (503) and Postgres keeps the old state.
 */
export interface Cache {
  /** False: the cache is off, or Redis does not answer now. The caller then keeps its own short cache. */
  readonly usable: boolean;
  /** `stamp` names the stored answer, and is absent for an answer that is not stored. */
  read<T>(key: string, subjects: string[], load: () => Promise<Loaded<T>>): Promise<{ value: T; stamp?: string }>;
  /** Ends the answers of the subjects. Gives the release, for after the commit. */
  hold(subjects: string[]): Promise<() => Promise<void>>;
  /** A plain value for a day, for facts that no change takes back. Null when absent or when Redis does not answer. */
  get(key: string): Promise<string | null>;
  set(key: string, value: string): Promise<void>;
}

/** `subjects`: the ones that only the answer names. `keep` false: do not store this answer. */
export interface Loaded<T> { value: T; subjects?: string[]; keep?: boolean }
interface Entry { value: unknown; stamp: string; generations: Record<string, string> }

/** Where the answers of a service are. Every server of one database must use the same Redis server and prefix. */
export interface CacheScope {
  /** `databaseId`. All servers of the database share its generations, also the ones with the cache off. */
  database: string;
  /** The public host name. Another environment on the same database has its own answers. */
  environment: string;
  /** `WG_DB_CACHE`. Absent: read and store nothing, but still end the answers of other servers. */
  name?: string;
}

const HOUR_S = 3_600;
/**
 * The hold of a writer that died ends by itself. It is much longer than a COMMIT can take: Postgres ends a
 * transaction that waits for its client after 15 s (`IDLE_TRANSACTION_TIMEOUT_MS`).
 */
const HOLD_MS = 600_000;
const ANSWER_MS = 500;
const RETRY_MS = 10_000;

const clock = `
local time = redis.call("TIME")
local now = tonumber(time[1]) * 1000 + math.floor(tonumber(time[2]) / 1000)
`;
// KEYS: the generation and the holds of each subject, in pairs.
const generationsScript = clock + `
local found = {}
for i = 1, #KEYS, 2 do
  redis.call("ZREMRANGEBYSCORE", KEYS[i + 1], "-inf", now)
  local value = ""
  if redis.call("ZCARD", KEYS[i + 1]) == 0 then
    value = redis.call("GET", KEYS[i]) or ARGV[1]
    redis.call("SET", KEYS[i], value, "EX", ARGV[2])
  end
  found[#found + 1] = value
end
return found
`;
const holdScript = clock + `
for i = 1, #KEYS, 2 do
  redis.call("DEL", KEYS[i])
  redis.call("ZADD", KEYS[i + 1], now + tonumber(ARGV[2]), ARGV[1])
  redis.call("PEXPIRE", KEYS[i + 1], ARGV[2])
end
return 1
`;

export const noCache: Cache = {
  usable: false,
  read: async (_key, _subjects, load) => ({ value: (await load()).value }),
  hold: async () => async () => {},
  get: async () => null,
  set: async () => {},
};

/** Names a database without its credentials. Null when the URL does not say which server it is on. */
export function databaseId(url: string): string | null {
  const parsed = URL.parse(url);
  const host = parsed?.searchParams.get("host") ?? parsed?.hostname;
  if (!parsed || !host) return null;
  const place = [host.toLowerCase(), parsed.searchParams.get("port") ?? (parsed.port || "5432"), parsed.pathname, parsed.searchParams.get("options")];
  return createHash("sha256").update(JSON.stringify(place)).digest("hex").slice(0, 16);
}

export function redisCache(redis: RedisLink, prefix: string, { database, environment, name }: CacheScope, now: () => number = Date.now): Cache {
  // Change the number when the form of a stored answer changes: two releases can run at the same time.
  const answer = (key: string) => `${prefix}db:${database}:answer:1:${JSON.stringify([environment, name])}:${key}`;
  // Postgres accepts an account ID in any case.
  const generation = (subject: string) => `${prefix}db:${database}:generation:${subject.toLowerCase()}`;
  const holds = (subject: string) => `${prefix}db:${database}:holds:${subject.toLowerCase()}`;
  const pairs = (subjects: string[]) => subjects.flatMap((subject) => [generation(subject), holds(subject)]);
  let retryAt = -Infinity;
  const usable = () => !!name && performance.now() >= retryAt;
  /** A read never waits long for Redis: Postgres has the answer. */
  async function attempt<T>(call: Parameters<typeof redis.run<T>>[0]): Promise<{ result: T } | null> {
    if (!usable()) return null;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const result = await Promise.race([redis.run(call), new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error("Redis did not answer in time")), ANSWER_MS);
      })]);
      return { result };
    } catch {
      retryAt = performance.now() + RETRY_MS;
      return null;
    } finally {
      clearTimeout(timer);
    }
  }
  async function stored(key: string): Promise<Entry | null> {
    const raw = (await attempt((client) => client.get(answer(key))))?.result;
    if (!raw) return null;
    const entry = JSON.parse(raw) as Entry;
    const subjects = Object.keys(entry.generations);
    // Read the generations after the answer: a change between the two reads then ends the answer.
    const current = await attempt((client) => client.mget(subjects.map(generation)));
    return current && subjects.every((subject, i) => current.result[i] === entry.generations[subject]) ? entry : null;
  }
  /** The generation of each subject, or null when one is held. */
  async function generations(subjects: string[]): Promise<Record<string, string> | null> {
    if (!subjects.length) return {};
    const found = await attempt((client) => client.eval(generationsScript, 2 * subjects.length,
      ...pairs(subjects), randomUUID(), 2 * HOUR_S) as Promise<string[]>);
    return found && found.result.every(Boolean) ? Object.fromEntries(subjects.map((subject, i) => [subject, found.result[i]])) : null;
  }

  return {
    get usable() { return usable(); },
    async read<T>(key: string, subjects: string[], load: () => Promise<Loaded<T>>) {
      const entry = await stored(key);
      if (entry) return { value: entry.value as T, stamp: entry.stamp };
      // The generations come before the load: a change during the load then ends the answer.
      let known = await generations(subjects);
      let loaded = await load();
      const unknown = () => (loaded.subjects ?? []).filter((subject) => !known || !Object.hasOwn(known, subject));
      if (known && loaded.keep !== false && unknown().length) {
        const more = await generations(unknown());
        known = more && { ...known, ...more };
        if (known) loaded = await load();
      }
      if (!known || loaded.keep === false || unknown().length) return { value: loaded.value };
      const stamp = randomUUID();
      // All answers end on the hour, so an idle database wakes once an hour to refresh all of them.
      const seconds = HOUR_S - Math.floor(now() / 1000) % HOUR_S;
      const text = JSON.stringify({ value: loaded.value, stamp, generations: known } satisfies Entry);
      return await attempt((client) => client.set(answer(key), text, "EX", seconds)) ? { value: loaded.value, stamp } : { value: loaded.value };
    },
    async hold(subjects) {
      if (!subjects.length) return async () => {};
      const id = randomUUID();
      await redis.run((client) => client.eval(holdScript, 2 * subjects.length, ...pairs(subjects), id, HOLD_MS));
      return async () => {
        await redis.run((client) => Promise.all(subjects.map((subject) => client.zrem(holds(subject), id))))
          .catch(() => console.warn("Database answers stay off for ten minutes after a change"));
      };
    },
    async get(key) { return (await attempt((client) => client.get(answer(key))))?.result ?? null; },
    async set(key, value) { await attempt((client) => client.set(answer(key), value, "EX", 24 * HOUR_S)); },
  };
}

/**
 * A transaction that changes stored answers. `subjects` names what the result changed. The hold is the last step before
 * the COMMIT. A COMMIT that fails can still have reached Postgres, so its hold stays and ends by itself.
 */
export async function heldTransaction<T>(sql: Sql, cache: Cache, run: (tx: { query: Query }) => Promise<T>,
  subjects: (result: T) => string[]): Promise<T> {
  let release = async () => {};
  const result = await sql.transaction(async (tx) => {
    const value = await run(tx);
    release = await cache.hold([...new Set(subjects(value))]);
    return value;
  });
  await release();
  return result;
}
