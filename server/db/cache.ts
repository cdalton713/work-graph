import { randomUUID } from "node:crypto";
import { performance } from "node:perf_hooks";
import { LINK_PREFIX, type RedisLink } from "../redis.ts";

/**
 * Answers of Postgres in Redis, for the reads that connected clients repeat with no user activity. Without it each
 * heartbeat wakes a hosted database, which then never suspends.
 *
 * An answer names the subjects that it depends on (an account ID, or a name such as `plan:…`). Each subject has a
 * generation in Redis, and an answer counts only while each of its generations is the current one. So one write
 * ends all the answers of a subject, on every instance.
 *
 * A change that can remove access calls `hold` before its transaction. A held subject has no usable answers and takes
 * no new ones. When Redis does not accept the hold, the change fails (503), so a revoked access never lives on in Redis.
 */
export interface Cache {
  /** False: there is no Redis, or it does not answer now. The caller then keeps its own short cache. */
  readonly usable: boolean;
  /** `stamp` names the stored answer, and is absent for an answer that is not stored. */
  read<T>(key: string, subjects: string[], load: () => Promise<Loaded<T>>): Promise<{ value: T; stamp?: string }>;
  hold(subject: string): Promise<() => Promise<void>>;
  /** Ends the answers of a subject, when it can. A change that only adds access uses it without `hold`. */
  settle(subject: string): Promise<void>;
  /** A plain value that no generation guards. Null when absent or when Redis does not answer. */
  get(keys: string[]): Promise<(string | null)[]>;
  set(key: string, value: string, seconds?: number): Promise<void>;
}

/** `subjects`: the ones that only the answer names. `keep` false: do not store this answer. */
export interface Loaded<T> { value: T; subjects?: string[]; keep?: boolean }
interface Entry { value: unknown; stamp: string; generations: Record<string, string> }

const DAY_S = 86_400;
/** Longer than any account transaction (`STATEMENT_TIMEOUT_MS`). A hold whose owner died ends by itself. */
const HOLD_S = 300;
const ANSWER_MS = 500;
const RETRY_MS = 10_000;

const generationsScript = `
local found = {}
for i, key in ipairs(KEYS) do
  local value = redis.call("GET", key)
  if not value then
    value = ARGV[1]
    redis.call("SET", key, value, "EX", ARGV[2])
  elseif string.sub(value, 1, 1) ~= "!" then redis.call("EXPIRE", key, ARGV[2]) end
  found[i] = value
end
return found
`;
// The hold of another change stays: that change is not committed yet.
const settleScript = `
local value = redis.call("GET", KEYS[1])
if value and string.sub(value, 1, 1) == "!" and value ~= ARGV[1] then return 0 end
redis.call("SET", KEYS[1], ARGV[2], "EX", ARGV[3])
return 1
`;

export const noCache: Cache = {
  usable: false,
  read: async (_key, _subjects, load) => ({ value: (await load()).value }),
  hold: async () => async () => {},
  settle: async () => {},
  get: async (keys) => keys.map(() => null),
  set: async () => {},
};

export function redisCache(redis: RedisLink, prefix = LINK_PREFIX, now: () => number = Date.now): Cache {
  // Change the number when the form of a stored answer changes: two releases can run at the same time.
  const name = (key: string) => prefix + "db:1:" + key;
  // Postgres accepts an account ID in any case.
  const generation = (subject: string) => prefix + "db-generation:" + subject.toLowerCase();
  let retryAt = -Infinity;
  const usable = () => performance.now() >= retryAt;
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
    const raw = (await attempt((client) => client.get(name(key))))?.result;
    if (!raw) return null;
    const entry = JSON.parse(raw) as Entry;
    const subjects = Object.keys(entry.generations);
    // Read the generations after the answer: a change between the two reads then ends the answer.
    const current = await attempt((client) => client.mget(subjects.map(generation)));
    return current && subjects.every((subject, i) => current.result[i] === entry.generations[subject]) ? entry : null;
  }
  async function generations(subjects: string[]): Promise<Record<string, string> | null> {
    if (!subjects.length) return {};
    const found = await attempt((client) => client.eval(generationsScript, subjects.length,
      ...subjects.map(generation), randomUUID(), 2 * DAY_S) as Promise<string[]>);
    return found && Object.fromEntries(subjects.map((subject, i) => [subject, found.result[i]]));
  }
  async function settle(subject: string, hold = "") {
    if (!await attempt((client) => client.eval(settleScript, 1, generation(subject), hold, randomUUID(), 2 * DAY_S))) {
      console.warn("A cached database answer could not be cleared");
    }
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
      if (!known || loaded.keep === false || unknown().length
        || Object.values(known).some((value) => value.startsWith("!"))) return { value: loaded.value };
      const stamp = randomUUID();
      // All answers end at the same time of day, so an idle database wakes once a day to refresh them.
      const seconds = DAY_S - Math.floor(now() / 1000) % DAY_S;
      const text = JSON.stringify({ value: loaded.value, stamp, generations: known } satisfies Entry);
      return await attempt((client) => client.set(name(key), text, "EX", seconds)) ? { value: loaded.value, stamp } : { value: loaded.value };
    },
    async hold(subject) {
      const hold = "!" + randomUUID();
      await redis.run((client) => client.set(generation(subject), hold, "EX", HOLD_S));
      return () => settle(subject, hold);
    },
    settle: (subject) => settle(subject),
    async get(keys) {
      if (!keys.length) return [];
      return (await attempt((client) => client.mget(keys.map(name))))?.result ?? keys.map(() => null);
    },
    async set(key, value, seconds = DAY_S) {
      await attempt((client) => client.set(name(key), value, "EX", seconds));
    },
  };
}

/** Runs a change of a subject with its answers held. */
export async function whileHeld<T>(cache: Cache, subject: string, change: () => Promise<T>): Promise<T> {
  const release = await cache.hold(subject);
  try { return await change(); } finally { await release(); }
}
