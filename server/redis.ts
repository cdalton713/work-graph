import { randomUUID } from "node:crypto";
import { AsyncLocalStorage } from "node:async_hooks";
import { performance } from "node:perf_hooks";
import type { Redis } from "ioredis";

const READY_WAIT_MS = 3_000;
const RETRY_MAX_MS = 3_000;
const PROBE_MS = 20_000;
const TICK_MS = 1000;
const PING_WAIT_MS = 500;

export const LINK_PREFIX = "wg:link:";

/** Set each key to a time (ARGV: the time, and the ms until the key expires), but keep a later time that is there. */
export const keepLater = `
for _, key in ipairs(KEYS) do
  local kept = redis.call("GET", key)
  if not kept or tonumber(kept) < tonumber(ARGV[1]) then
    redis.call("SET", key, ARGV[1], "PX", ARGV[2])
  end
end
`;

export class RedisUnavailable extends Error {
  constructor(message = "Redis link unavailable") { super(message); }
}

/** Other instances changed the room at each attempt. The caller can try again. */
export class LinkRoomBusy extends RedisUnavailable {
  constructor() { super("Redis link room is busy"); }
}

export class RedisCommandFailed extends Error {
  /** The error code of Redis, for example `WRONGTYPE`. */
  readonly code: string;
  constructor(code = "ReplyError") {
    super("Redis command failed");
    this.code = code;
  }
}

/** The most time that the reads of one request wait for Redis in all. Then the request uses what this instance knows. */
const READ_WAIT_MS = 500;

/** The time that a request still has for Redis. Waits at the same time count once. */
class ReadBudget {
  private left = READ_WAIT_MS;
  private active = 0;
  private since = 0;

  async spend<T>(run: () => Promise<T>): Promise<T> {
    const now = performance.now();
    if (!this.active) this.since = now;
    const left = this.left - (now - this.since);
    if (left <= 0) throw new RedisUnavailable();
    this.active++;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      return await Promise.race([run(), new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new RedisUnavailable()), left);
      })]);
    } finally {
      clearTimeout(timer);
      if (!--this.active) this.left -= performance.now() - this.since;
    }
  }
}
const readBudget = new AsyncLocalStorage<ReadBudget>();
/** Give the Redis waits of a request one time budget. */
export const withReadBudget = <T>(run: () => T): T => readBudget.run(new ReadBudget(), run);
/** Wait for Redis only while the request has time for it. Outside a request, each wait has the full time. */
export const spendReadBudget = <T>(run: () => Promise<T>): Promise<T> => (readBudget.getStore() ?? new ReadBudget()).spend(run);

/** How long the link waits for Redis. Tests shorten it. */
export interface RedisTiming {
  /** The longest wait between two reconnect attempts. Default: 3 s. */
  retryMaxMs?: number;
  /** How long a request waits for Redis to be ready before it fails, and the delay of the "Redis link lost" log. Default: 3 s. */
  readyWaitMs?: number;
  /** The interval of the write check. Default: 20 s. */
  probeMs?: number;
}

export function connectRedis(url: string, prefix = LINK_PREFIX, changed: (ready: boolean) => void = () => {}, sessionsOnly = false, hasSockets = () => false,
  { retryMaxMs = RETRY_MAX_MS, readyWaitMs = READY_WAIT_MS, probeMs = PROBE_MS }: RedisTiming = {}) {
  try {
    const parsed = new URL(url);
    if (!["redis:", "rediss:"].includes(parsed.protocol) || !parsed.hostname) throw new Error();
    decodeURIComponent(parsed.username);
    decodeURIComponent(parsed.password);
  } catch { throw new Error("invalid Redis link configuration"); }
  const options = {
    lazyConnect: true,
    enableOfflineQueue: false,
    autoResubscribe: false,
    autoResendUnfulfilledCommands: false,
    connectTimeout: 2_000,
    commandTimeout: 2_000,
    maxRetriesPerRequest: 0,
    retryStrategy: (attempt: number) => Math.min(100 * 2 ** (attempt - 1), retryMaxMs),
  };
  const channel = prefix + "events";
  let commands: Redis | undefined, subscriber: Redis | undefined;
  let subscribed = false, stopped = false, probing = false;
  type State = "ready" | "lost" | "refuses writes";
  let state: State | null = null;
  let refusesWrites = false;
  const probeKey = prefix + "write-check:" + randomUUID();
  let started = false;
  const readyListeners = new Set<() => void>();
  const listeners = new Set<(text: string) => void>();
  const notify = () => { for (const listener of readyListeners) listener(); };
  let lossLog: ReturnType<typeof setTimeout> | undefined;
  let loggedLoss = false;
  const update = (next: State, code?: string) => {
    if (stopped || state === next) return;
    const before = state;
    state = next;
    clearTimeout(lossLog);
    if (next === "refuses writes") console.warn("Redis refuses writes", code);
    else if (next === "lost" && hasSockets()) {
      lossLog = setTimeout(() => {
        loggedLoss = true;
        console.warn("Redis link lost");
      }, readyWaitMs);
      lossLog.unref();
    } else if (next === "ready" && loggedLoss) {
      loggedLoss = false;
      console.log("Redis link back");
    }
    if (next === "ready" || before === "ready") changed(next === "ready");
    notify();
  };
  const check = () => {
    if (commands?.status === "ready" && (sessionsOnly || subscribed)) update(refusesWrites ? "refuses writes" : "ready");
  };
  const lost = () => update("lost");
  let lastTick = performance.now();
  let resumedAt = -Infinity;
  let pauseCheck: Promise<void> | undefined;
  const observePause = (now: number) => {
    if (now - lastTick > 2 * TICK_MS) {
      resumedAt = now;
      lastTick = now;
      pauseCheck = undefined;
    }
  };
  let checkingPause = false;
  const checkAfterPause = () => {
    if (pauseCheck) return pauseCheck;
    checkingPause = true;
    const clients = [commands, subscriber].filter((client): client is Redis => client?.status === "ready");
    pauseCheck = Promise.all(clients.map(async (client) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        await Promise.race([client.ping(), new Promise<never>((_, reject) => {
          timer = setTimeout(() => reject(new RedisUnavailable()), PING_WAIT_MS);
        })]);
      } catch {
        lost();
        if (!stopped && client.status === "ready") client.disconnect(true);
      } finally { clearTimeout(timer); }
    })).then(() => {
      checkingPause = false;
      notify();
    });
    return pauseCheck;
  };
  const failure = async (client: Redis, error: unknown, sentAt: number, write = false) => {
    if (error instanceof Error && error.name === "ReplyError") {
      const code = /^(?:OOM|READONLY|MOVED|ASK|CROSSSLOT|NOAUTH|NOPERM|WRONGTYPE|LOADING|BUSY)\b/.exec(error.message)?.[0] ?? "ReplyError";
      // A key of the wrong type breaks only its own room. Redis still accepts the other writes.
      if (write && code !== "WRONGTYPE") {
        refusesWrites = true;
        update("refuses writes", code);
      } else if (!refusesWrites) console.warn("Redis command failed", code);
      return new RedisCommandFailed(code);
    }
    observePause(performance.now());
    if (sentAt < resumedAt && client.status === "ready" && !stopped) {
      await checkAfterPause();
    } else {
      lost();
      if (!stopped && client.status === "ready") client.disconnect(true);
    }
    return new RedisUnavailable();
  };
  const start = () => {
    if (started || stopped) return;
    started = true;
    void import("ioredis").then(({ Redis }) => {
      if (stopped) return;
      commands = new Redis(url, options);
      commands.on("ready", () => {
        check();
        notify();
      });
      if (!sessionsOnly) {
        subscriber = new Redis(url, options);
        const sub = subscriber;
        sub.on("ready", () => {
          const sentAt = performance.now();
          void sub.subscribe(channel).then(() => {
            subscribed = true;
            check();
          }, async (error) => {
            const failed = await failure(sub, error, sentAt);
            if (failed instanceof RedisCommandFailed) {
              lost();
              return;
            }
            // A successful PING alone cannot establish the subscription.
            if (!stopped && sub.status === "ready") sub.disconnect(true);
          });
        });
        sub.on("close", () => { subscribed = false; });
        sub.on("message", (name: string, text: string) => {
          if (name === channel) for (const receive of listeners) receive(text);
        });
      }
      for (const client of subscriber ? [commands, subscriber] : [commands]) {
        client.on("error", lost);
        client.on("close", lost);
        void client.connect().catch(lost);
      }
    }).catch(lost);
  };
  const heartbeat = setInterval(() => {
    const now = performance.now();
    observePause(now);
    lastTick = now;
  }, TICK_MS);
  heartbeat.unref();
  const timer = sessionsOnly ? undefined : setInterval(() => {
    const sub = subscriber;
    if (!subscribed || !sub || probing) return;
    probing = true;
    const sentAt = performance.now();
    void sub.ping().catch((error) => failure(sub, error, sentAt)).finally(() => { probing = false; });
  }, probeMs);
  timer?.unref();

  if (!sessionsOnly) void start();
  async function waitFor(predicate: () => boolean, ms = readyWaitMs) {
    start();
    if (!predicate() && !stopped && ms > 0) {
      await new Promise<void>((resolve) => {
        const done = () => { clearTimeout(timer); readyListeners.delete(listener); resolve(); };
        const listener = () => { if (stopped || predicate()) done(); };
        const timer = setTimeout(done, ms);
        readyListeners.add(listener);
      });
    }
    if (stopped || !predicate()) throw new RedisUnavailable();
  }
  const available = (requireBus: boolean, write: boolean, recover = false) =>
    !checkingPause && commands?.status === "ready"
    && (!requireBus || state === "ready" || (recover && state === "refuses writes"))
    && (!write || !refusesWrites || recover);
  const waitReady = () => waitFor(() => available(true, true));
  async function run<T>(
    call: (connection: Redis) => Promise<T>,
    { requireBus = true, write = false, retry = false, recover = false } = {},
  ): Promise<T> {
    let remaining = readyWaitMs;
    const wait = async () => {
      const before = performance.now();
      await waitFor(() => available(requireBus, write, recover), remaining);
      remaining -= performance.now() - before;
    };
    const execute = async () => {
      const client = commands!;
      const sentAt = performance.now();
      try { return await call(client); }
      catch (error) { throw await failure(client, error, sentAt, write); }
    };
    await wait();
    try { return await execute(); }
    catch (error) {
      // A transport failure leaves the result of a command unknown. Retry only safe operations.
      if (!retry || !(error instanceof RedisUnavailable)) throw error;
      await wait();
      return execute();
    }
  }
  let checking: Promise<void> | undefined;
  const checkWrites = async (recover = false): Promise<void> => {
    await waitFor(() => available(true, true, recover));
    if (!checking) {
      const task = async () => {
        await run((client) => client.eval('return redis.call("SET", KEYS[1], "1", "PX", 1000)', 1, probeKey),
          { write: true, retry: true, recover });
        refusesWrites = false;
        check();
      };
      checking = task().finally(() => { checking = undefined; });
    }
    try { await checking; }
    catch (error) {
      if (recover || !(error instanceof RedisCommandFailed) || !refusesWrites) throw error;
      await waitReady();
    }
  };
  return {
    get ready() { return state === "ready"; },
    /** The connection failed or refuses writes. False for a lazy connection that did not start yet: the first use starts it. */
    get down() { return stopped || (state !== null && state !== "ready"); },
    get refusesWrites() { return refusesWrites; },
    waitReady,
    run<T>(call: (connection: Redis) => Promise<T>) { return run(call); },
    readSession<T>(call: (connection: Redis) => Promise<T>) { return run(call, { requireBus: false, retry: true }); },
    write<T>(call: (connection: Redis) => Promise<T>, requireBus = true) { return run(call, { requireBus, write: true }); },
    checkWrites,
    onMessage(receive: (text: string) => void) {
      listeners.add(receive);
      return () => { listeners.delete(receive); };
    },
    close() {
      stopped = true;
      notify();
      state = "lost";
      clearTimeout(lossLog);
      clearInterval(heartbeat);
      if (timer) clearInterval(timer);
      commands?.disconnect();
      subscriber?.disconnect();
    },
  };
}

export type RedisLink = ReturnType<typeof connectRedis>;
