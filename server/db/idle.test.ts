import { randomBytes, randomUUID } from "node:crypto";
import type { AddressInfo } from "node:net";
import { serve, type ServerType } from "@hono/node-server";
import { serializeSigned } from "hono/utils/cookie";
import { afterEach, beforeAll, beforeEach, describe, expect, test, vi } from "vitest";
import { WebSocket } from "ws";
import { createApp } from "../app.ts";
import { connectRedis, type RedisLink } from "../redis.ts";
import { pgliteSql, pgliteTemplate } from "../testing/pglite.ts";
import { startTestRedis, testRedis } from "../testing/redis.ts";
import { heldTransaction, redisCache, type CacheScope } from "./cache.ts";
import { credentialCrypto } from "./crypto.ts";
import { migrate } from "./migrations.ts";
import { databasePlace, type Database } from "./sql.ts";
import { cacheScopeOf, dbTenants, migrateOnce } from "./tenants.ts";

const env = { WG_DATA_KEY: randomBytes(32).toString("base64") };
const secret = "s".repeat(32);
const linearAuth = { clientId: "client", clientSecret: "secret", secret };
const host = "example.com";
const project = "project";
const oauth = (name: string) => ({
  workspaceId: name, linearOrgId: name, name, team: "WG", teamLabels: true,
  credential: { kind: "oauth" as const, key: name + "-key", refreshToken: name + "-refresh", expiresAt: new Date(Date.now() + 86_400_000) },
});
function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}
const person = (name: string) => ({ linearUserId: name, linearOrgId: name, name, email: name + "@example.com" });

describe.skipIf(!testRedis)("Postgres with idle clients", () => {
  let server: Awaited<ReturnType<typeof startTestRedis>>;
  let db: Database, prefix: string, queries: string[], cleanup: (() => unknown)[];

  beforeAll(async () => { await pgliteTemplate(); });
  beforeEach(async () => {
    cleanup = [];
    queries = [];
    server = await startTestRedis();
    db = await pgliteSql();
    await migrate(db);
    prefix = `test:${randomUUID()}:`;
  });
  afterEach(async () => {
    vi.useRealTimers();
    for (const run of cleanup.reverse()) await run();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    await db.close();
    await server.close();
  });

  const scope = (name: string | undefined = "1", database = "db") => ({ database, environment: host, name });

  /** One instance of the service: its own process caches, on the shared Postgres and Redis. */
  async function instance(cacheScope: CacheScope = scope(), on = db) {
    const count = (query: Database["query"]): Database["query"] => (text, params) => { queries.push(text); return query(text, params); };
    const sql = { query: count(on.query), transaction: ((run) => on.transaction((tx) => run({ query: count(tx.query) }))) as Database["transaction"] };
    const redis: RedisLink = connectRedis(server.url, prefix + "accounts:");
    await redis.waitReady();
    // One late answer of Redis turns the cache off for ten seconds. On a busy computer that is a full test, so wait longer.
    const tenants = dbTenants(sql, credentialCrypto(env), { redis, prefix: prefix + "accounts:", linearAuth, cacheScope, answerMs: 30_000 });
    cleanup.push(() => { tenants.close(); redis.close(); });
    return { tenants, redis };
  }

  /** The instance with its HTTP server and its real timers, on the test's clock. */
  async function page() {
    const { tenants } = await instance();
    const jobs = new Set<Promise<void>>();
    const app = createApp({ port: 443, tailnet: null, hosted: { host } }, {
      team: "", dist: "/unused/", workspaces: [], readOnly: false, linearAuth, tenants, waitUntil: (job) => { jobs.add(job); void job.finally(() => jobs.delete(job)); },
      redisUrl: server.url, redisPrefix: prefix, linkMaxAgeMs: 270_000,
      telemetryEnv: { ADMINS: "ada@example.com", DD_API_KEY: "key", WG_SESSION_SECRET: secret, WG_TELEMETRY_WORKSPACES: "ada" },
    });
    const heartbeat = vi.spyOn(app.link.hub, "beat"), check = vi.spyOn(app.link, "check");
    const joins = [vi.spyOn(app.link.hub, "joinCoordinator"), vi.spyOn(app.link.hub, "joinPage")];
    let opened = 0;
    const http = await new Promise<ServerType>((resolve) => { const s = serve({ fetch: app.fetch, port: 0, hostname: "127.0.0.1" }, () => resolve(s)); });
    app.injectWebSocket(http as Parameters<typeof app.injectWebSocket>[0]);
    const sockets = new Set<WebSocket>();
    cleanup.push(async () => {
      for (const socket of sockets) socket.terminate();
      app.link.stop();
      (http as import("node:http").Server).closeAllConnections();
      await new Promise((done) => http.close(done));
    });
    const open = (query: string, headers: Record<string, string>) => new Promise<WebSocket>((resolve, reject) => {
      const ws = new WebSocket(`ws://127.0.0.1:${(http.address() as AddressInfo).port}/api/link?project=${project}&${query}`, { headers: { host, ...headers } });
      sockets.add(ws);
      ws.on("open", () => resolve(ws));
      ws.on("close", () => sockets.delete(ws));
      ws.on("unexpected-response", (_request, response) => { response.resume(); reject(new Error(`HTTP ${response.statusCode}`)); });
      ws.on("error", reject);
    });
    /** Opens a socket, and waits until the heartbeat knows it. */
    const connect = async (query: string, headers: Record<string, string>) => {
      const ws = await open(query, headers);
      opened++;
      while (joins.reduce((sum, join) => sum + join.mock.calls.length, 0) < opened) await new Promise((resolve) => setTimeout(resolve, 1));
      await Promise.all(joins.flatMap((join) => join.mock.results.map(({ value }) => value)));
      return ws;
    };
    /** Moves the clock, and waits for all the work that the timers started. A ping comes after the access check of its socket. */
    const advance = async (ms: number) => {
      const pings = [...sockets].map((ws) => new Promise<void>((resolve) => {
        const done = () => { ws.off("ping", done); ws.off("close", done); resolve(); };
        ws.on("ping", done);
        ws.on("close", done);
      }));
      const beats = heartbeat.mock.calls.length;
      vi.advanceTimersByTime(ms);
      expect(heartbeat.mock.calls.length).toBeGreaterThan(beats);
      await Promise.all([...pings, ...heartbeat.mock.results, ...check.mock.results].map((item) => "value" in item ? item.value : item));
      // The job of a socket ends after its close. Each other job ends now.
      while (jobs.size > [...sockets].filter((ws) => ws.readyState === WebSocket.OPEN).length) await new Promise((resolve) => setTimeout(resolve, 1));
    };
    return { tenants, app, connect, advance, heartbeat, check };
  }

  function linear() {
    vi.stubGlobal("fetch", vi.fn(async (input: string | URL | Request, init?: RequestInit) => {
      if (!String(input).includes("linear.app")) return new Response("{}");
      const body = String(init?.body);
      const one = { id: project, name: "Example", url: "https://linear.app/p", updatedAt: "2026-01-01T00:00:00Z", status: { name: "In progress", type: "started" }, labels: { nodes: [] } };
      return Response.json({ data: /projects\(/.test(body)
        ? { teams: { nodes: [{ projects: { nodes: [one], pageInfo: { hasNextPage: false, endCursor: null } } }] } } : { project: one } });
    }));
    vi.spyOn(console, "error").mockImplementation(() => {});
  }

  test("connected and reconnecting waiters make no Postgres query", async () => {
    // Only the intervals and the date follow the test's clock. Sockets, Redis and Postgres stay real.
    const hour = 3_600_000;
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"], now: Math.floor(Date.now() / hour) * hour + 60_000 });
    linear();
    const first = await page();
    const accounts = first.tenants.accounts;
    const ada = await accounts.createAccount(person("ada"), "Ada", oauth("ada"));
    const grace = await accounts.createAccount(person("grace"), "Grace", oauth("grace"));
    const connection = (await accounts.readTenant(ada))!.connections[0].id;
    const { created } = (await accounts.shares.make([ada, connection, project], "Example"))!;
    const { membership } = await accounts.shares.join(grace, created.collab!) as { membership: string };
    const plan = { plan: { effort: { name: "Example" }, nodes: [], edges: [] }, keymap: {} };
    await accounts.plans({ project: [ada, connection, project], account: ada }, { kind: "put", initialize: true, data: plan });
    const bearer = async (id: string) => ({ authorization: `Bearer ${(await accounts.createToken(id, "waiter")).token}` });
    const owner = await bearer(ada), member = await bearer(grace);
    const cookie = (await serializeSigned("__Host-wg_session", Buffer.from(JSON.stringify({
      accountId: ada, id: randomUUID(), email: "ada@example.com", exp: Math.floor(Date.now() / 1000) + 3600,
    })).toString("base64url"), secret, { secure: true, path: "/" })).split(";")[0];
    const tab = { cookie, origin: `https://${host}` };
    const shared = "shared:" + membership;

    const kinds: [string, Record<string, string>][] = [["role=coordinator&workspace=ada", owner], [`role=coordinator&workspace=${shared}`, member], ["role=page&workspace=ada", tab]];
    /** Six minutes: past the heartbeat (20 s), the Linear check (30 s), the socket age (270 s) and the usage claim (5 min). */
    const idle = async (at: Awaited<ReturnType<typeof page>>) => {
      const held = await Promise.all(kinds.map(([query, headers]) => at.connect(query, headers)));
      let reconnects = 0;
      for (let step = 0; step < 18; step++) {
        // `wg agents --wait` opens a short connection for each snapshot.
        const sender = await at.connect(...kinds[0]);
        sender.send(JSON.stringify({ v: 1, type: "agents", id: randomUUID(), project: { workspace: "", id: project }, at: "", payload: { agents: [] } }));
        await at.advance(20_000);
        sender.close();
        // Its poll of a shared plan, and the claims that `wg next --wait` reads.
        for (const [headers, workspace] of [[owner, "ada"], [member, shared]] as const) {
          const all = { host, ...headers, "x-workspace": workspace };
          expect((await at.app.request(`/api/projects/${project}/plan`, { headers: { ...all, "if-none-match": '"1"' } })).status).toBe(304);
          expect((await at.app.request(`/api/projects/${project}/claims`, { headers: all })).status).toBe(200);
          expect((await at.app.request(`/api/projects/${project}/presence`, { headers: all })).status).toBe(200);
        }
        for (const [i, ws] of held.entries()) if (ws.readyState !== WebSocket.OPEN) {
          held[i] = await at.connect(...kinds[i]);
          reconnects++;
        }
      }
      for (const ws of held) ws.close();
      return reconnects;
    };
    await idle(first);
    queries = [];
    const [beats, checks] = [first.heartbeat.mock.calls.length, first.check.mock.calls.length];
    expect(await idle(first)).toBeGreaterThanOrEqual(3);
    expect(first.heartbeat.mock.calls.length - beats).toBe(18);
    expect(first.check.mock.calls.length - checks).toBe(12);
    expect(queries).toEqual([]);
    // A new instance has no memory of its own. It asks for the first connection at once and after five minutes.
    const second = await page();
    const claim = vi.spyOn(second.tenants.accounts, "claimFirstConnection");
    await idle(second);
    expect(claim.mock.calls.filter(([id]) => id === ada)).toHaveLength(2);
    expect(queries).toEqual([]);
    // On the hour each answer ends. One refresh serves the next hour.
    const kept = connectRedis(server.url, prefix);
    cleanup.push(() => kept.close());
    const keys = await kept.run((client) => client.keys(prefix + "accounts:db:db:answer:*"));
    const answers = keys.filter((key) => !key.endsWith(":first-connection:" + ada) && !key.endsWith(":first-connection:" + grace));
    expect(answers.length).toBeGreaterThan(5);
    for (const key of answers) expect(await kept.run((client) => client.ttl(key))).toBeLessThanOrEqual(3_600);
  }, 60_000);

  test("a revoked token or member loses access on each instance at once", async () => {
    const [a, b] = [(await instance()).tenants, (await instance()).tenants];
    const ada = await a.accounts.createAccount(person("ada"), "Ada", oauth("ada"));
    const grace = await a.accounts.createAccount(person("grace"), "Grace", oauth("grace"));
    const connection = (await a.accounts.readTenant(ada))!.connections[0].id;
    const { created } = (await a.accounts.shares.make([ada, connection, project], "Example"))!;
    await a.accounts.shares.join(grace, created.collab!);
    const member = (await a.accounts.shares.list([ada, connection, project]))!.members[0].id;
    const { id, token } = await a.accounts.createToken(ada, "waiter");
    const authorization = `Bearer ${token}`;
    for (const at of [a, b]) {
      expect((await at.fromToken(authorization))?.id).toBe(ada);
      expect(await at.sharedWorkspaces(grace)).toMatchObject([{ role: "collaborator" }]);
    }
    await a.accounts.shares.changeMember([ada, connection, project], member, "viewer");
    expect(await b.sharedWorkspaces(grace)).toMatchObject([{ role: "viewer" }]);
    await a.accounts.shares.changeMember([ada, connection, project], member);
    expect(await b.sharedWorkspaces(grace)).toEqual([]);
    await a.accounts.revokeToken(ada, id);
    expect(await b.fromToken(authorization)).toBeNull();
    expect(await a.fromToken(authorization)).toBeNull();
    const next = `Bearer ${(await a.accounts.createToken(ada, "next")).token}`;
    expect((await b.fromToken(next))?.id).toBe(ada);
    await a.accounts.deleteAccount(ada);
    expect(await b.fromToken(next)).toBeNull();
    expect(await b.byId(ada)).toBeNull();
  });

  test("each change of access or of a credential fails when Redis cannot end the stored answers", async () => {
    const { tenants, redis } = await instance();
    const { accounts } = tenants;
    const first = oauth("ada");
    const ada = await accounts.signIn(person("ada"), first);
    const key = await accounts.addConnection(ada, { ...oauth("extra"), credential: { kind: "api_key", key: "extra-key" } });
    const { id, token } = await accounts.createToken(ada, "waiter");
    const connection = (await accounts.readTenant(ada))!.connections[0].id;
    const rejectApiKey = (await tenants.byId(ada))!.workspaces.find((w) => w.id === "extra")!.rejectApiKey!;
    const refresh = vi.fn(async () => first.credential);
    redis.close();
    const away = "Redis link unavailable";
    await expect(accounts.revokeToken(ada, id)).rejects.toThrow(away);
    await expect(accounts.signIn(person("ada"), { ...first, credential: { ...first.credential, key: "replacement" } })).rejects.toThrow(away);
    await expect(accounts.replaceCredential(ada, key, { kind: "api_key", key: "replacement" })).rejects.toThrow(away);
    await expect(rejectApiKey()).rejects.toThrow(away);
    // Linear replaces a refresh token once, so the server must not ask for a new one that it cannot save.
    await expect(accounts.refreshCredential(ada, connection, first.credential.key, Date.now, refresh)).rejects.toThrow(away);
    expect(refresh).not.toHaveBeenCalled();
    expect(await accounts.readCredential(ada, connection)).toMatchObject({ key: "ada-key" });
    expect(await accounts.readCredential(ada, key)).toMatchObject({ key: "extra-key" });
    // Postgres still answers for a client while Redis is away.
    expect((await tenants.fromToken(`Bearer ${token}`))?.id).toBe(ada);
  });

  test("a new credential reaches each instance at once", async () => {
    const [a, b] = [(await instance()).tenants, (await instance()).tenants];
    const ada = await a.accounts.signIn(person("ada"), oauth("ada"));
    const keyOn = async (at: typeof a) => (await at.byId(ada))!.workspaces[0].key;
    expect(await keyOn(b)).toBe("ada-key");
    await a.accounts.signIn(person("ada"), { ...oauth("ada"), credential: { ...oauth("ada").credential, key: "second" } });
    expect(await keyOn(b)).toBe("second");
    const connection = (await a.accounts.readTenant(ada))!.connections[0].id;
    await a.accounts.refreshCredential(ada, connection, "second", Date.now, async () => ({ ...oauth("ada").credential, key: "third" }));
    expect(await keyOn(b)).toBe("third");
  });

  describe("the holds of overlapping changes", () => {
    /** A database of one value, where a commit waits for `commit`. Redis refuses a release when `releases` is false. */
    async function setup() {
      vi.spyOn(console, "warn").mockImplementation(() => {});
      const { redis } = await instance();
      const state = { value: "live", releases: true };
      const link = { ...redis, run: ((call) => redis.run((client) => call(new Proxy(client, { get(target, name) {
        if (name === "eval" && !state.releases) return (script: string, ...rest: [number, ...string[]]) =>
          script.includes('"ZREM"') ? Promise.reject(new Error("lost")) : target.eval(script, ...rest);
        const found = Reflect.get(target, name);
        return typeof found === "function" ? found.bind(target) : found;
      } })))) as RedisLink["run"], get ready() { return redis.ready; }, get refusesWrites() { return redis.refusesWrites; } };
      const cache = redisCache(link, prefix, scope());
      const reader = redisCache(redis, prefix, scope());
      const read = () => reader.read("token", ["ada"], async () => ({ value: state.value }));
      const change = (value: string, commit: () => Promise<unknown> = async () => {}) => {
        const held = deferred();
        const sql = { query: db.query, transaction: (async (run) => {
          const result = await run({ query: db.query });
          held.resolve();
          await commit();
          state.value = value;
          return result;
        }) as Database["transaction"] };
        return { held: held.promise, done: heldTransaction(sql, cache, async () => value, () => ["ada"]) };
      };
      return { redis, state, read, change };
    }

    test("the first change to finish does not open the subject for the other one", async () => {
      const { state, read, change } = await setup();
      expect((await read()).stamp).toBeDefined();
      const commit = deferred();
      const revocation = change("revoked", () => commit.promise);
      await revocation.held;
      await change("live").done;
      // The revocation is not committed, so Postgres answers "live". Nobody may store that.
      expect(await read()).toEqual({ value: "live" });
      state.releases = false;
      commit.resolve();
      await revocation.done;
      expect(await read()).toEqual({ value: "revoked" });
    });

    test("a hold that ends by itself does not bring an old answer back", async () => {
      const { redis, state, read, change } = await setup();
      const old = await read();
      expect(old.stamp).toBeDefined();
      state.releases = false;
      await change("revoked").done;
      expect(await read()).toEqual({ value: "revoked" });
      const [holds] = await redis.run((client) => client.keys(prefix + "*:holds:ada"));
      expect(await redis.run((client) => client.pttl(holds))).toBeGreaterThan(60_000);
      // Its time is over.
      const [id] = await redis.run((client) => client.zrange(holds, "0", "0"));
      await redis.run((client) => client.zadd(holds, "1", id));
      const fresh = await read();
      expect(fresh).toEqual({ value: "revoked", stamp: expect.any(String) });
      expect(fresh.stamp).not.toBe(old.stamp);
    });

    test("a release ends an answer that was stored after Redis lost the hold", async () => {
      const { redis, read, change } = await setup();
      const commit = deferred();
      const revocation = change("revoked", () => commit.promise);
      await revocation.held;
      await redis.run(async (client) => client.del(await client.keys(prefix + "*:holds:ada")));
      expect(await read()).toEqual({ value: "live", stamp: expect.any(String) });
      commit.resolve();
      await revocation.done;
      expect((await read()).value).toBe("revoked");
    });

    test("a change during a load ends the answer of that load", async () => {
      const { redis, state, read, change } = await setup();
      const cache = redisCache(redis, prefix, scope());
      await cache.read("token", ["ada"], async () => {
        const value = state.value;
        await change("revoked").done;
        return { value };
      });
      expect((await read()).value).toBe("revoked");
    });

    test("a commit with an unknown result keeps its hold", async () => {
      const { read, change } = await setup();
      await read();
      await expect(change("revoked", () => Promise.reject(new Error("connection lost"))).done).rejects.toThrow("connection lost");
      expect(await read()).toEqual({ value: "live" });
    });
  });

  test("a server with the cache off stores nothing, but ends the answers of the others", async () => {
    const off = (await instance({ database: "db", environment: host })).tenants, on = await instance();
    const ada = await off.accounts.createAccount(person("ada"), "Ada", oauth("ada"));
    const { id, token } = await off.accounts.createToken(ada, "waiter");
    const answers = () => on.redis.run((client) => client.keys(prefix + "accounts:db:db:answer:*"));
    expect((await off.fromToken(`Bearer ${token}`))?.id).toBe(ada);
    expect(await answers()).toEqual([]);
    expect((await on.tenants.fromToken(`Bearer ${token}`))?.id).toBe(ada);
    expect(await answers()).not.toEqual([]);
    await off.accounts.revokeToken(ada, id);
    expect(await on.tenants.fromToken(`Bearer ${token}`)).toBeNull();
  });

  test("a new name for the cache leaves behind the changes that an earlier release made", async () => {
    const before = (await instance(scope("1"))).tenants;
    const ada = await before.accounts.createAccount(person("ada"), "Ada", oauth("ada"));
    const { id, token } = await before.accounts.createToken(ada, "waiter");
    expect((await before.fromToken(`Bearer ${token}`))?.id).toBe(ada);
    // An earlier release revokes the token. It knows no holds, and no server gets its notice.
    await db.query("UPDATE coordinator_tokens SET revoked_at = now() WHERE id = $1", [id]);
    expect(await (await instance(scope("2"))).tenants.fromToken(`Bearer ${token}`)).toBeNull();
  });

  describe("the place of the database", () => {
    const place = "postgres://user:secret@db.example.com/main";
    const options = (value: string) => `${place}?options=${encodeURIComponent(value)}`;
    const scopeOf = (url: string) => cacheScopeOf(url, { WG_HOSTED: host, WG_DB_CACHE: "1" });

    beforeEach(() => {
      for (const name of ["PGHOST", "PGPORT", "PGDATABASE", "PGUSER", "PGOPTIONS"]) vi.stubEnv(name, undefined);
      vi.spyOn(console, "warn").mockImplementation(() => {});
    });
    afterEach(() => { vi.unstubAllEnvs(); });

    test.each([
      ["databases", place, "postgres://user:secret@db.example.com/other"],
      ["schemas, one with an uppercase setting", place, options("-c SEARCH_PATH=other")],
      ["schemas, with repeated settings in another order", options("-c search_path=one -c search_path=two"), options("-c search_path=two -c search_path=one")],
    ])("two %s share no answers", async (_name, firstUrl, secondUrl) => {
      const other = await pgliteSql();
      cleanup.push(() => other.close());
      await migrate(other);
      const first = (await instance(await scopeOf(firstUrl))).tenants, second = (await instance(await scopeOf(secondUrl), other)).tenants;
      const ada = await first.accounts.createAccount(person("ada"), "Ada", oauth("ada"));
      const { token } = await first.accounts.createToken(ada, "waiter");
      expect((await first.fromToken(`Bearer ${token}`))?.id).toBe(ada);
      expect(await second.fromToken(`Bearer ${token}`)).toBeNull();
      expect(await second.byId(ada)).toBeNull();
    });

    test("a server that names the default schema ends the answers of one that does not", async () => {
      const cached = (await instance(await scopeOf(place))).tenants, named = (await instance(await scopeOf(options("-c search_path=public")))).tenants;
      const ada = await cached.accounts.createAccount(person("ada"), "Ada", oauth("ada"));
      const { id, token } = await cached.accounts.createToken(ada, "waiter");
      expect((await cached.fromToken(`Bearer ${token}`))?.id).toBe(ada);
      await named.accounts.revokeToken(ada, id);
      expect(await cached.fromToken(`Bearer ${token}`)).toBeNull();
    });

    test("startup options turn the cache off, and the log says so without the options", async () => {
      // The URL of a hosted database, as the service uses it.
      expect(await scopeOf(place + "?sslmode=require&channel_binding=require")).toMatchObject({ name: "1", database: (await databasePlace(place)).id });
      expect(console.warn).not.toHaveBeenCalled();
      expect((await scopeOf(options("-c statement_timeout=5000"))).name).toBeUndefined();
      expect(vi.mocked(console.warn).mock.calls).toEqual([[expect.stringMatching(/^WG_DB_CACHE is off: .*startup options/)]]);
      expect(String(vi.mocked(console.warn).mock.calls)).not.toMatch(/secret|statement_timeout/);
      vi.stubEnv("PGOPTIONS", "-c search_path=other");
      expect((await scopeOf(place)).name).toBeUndefined();
      expect(console.warn).toHaveBeenCalledTimes(2);
      await cacheScopeOf(place, { WG_HOSTED: host });
      expect(console.warn).toHaveBeenCalledTimes(2);
    });

    test("the ID names the database that pg connects to, without credentials", async () => {
      const idOf = async (url: string) => (await databasePlace("postgres://" + url)).id;
      const id = await idOf("user:secret@DB.example.com/main?sslmode=require");
      expect(id).toMatch(/^[0-9a-f]{16}$/);
      for (const same of ["other:changed@db.example.com:5432/main", "user@/main?host=db.example.com",
        "user@db.example.com/main?options=-c%20search_path%3Dtest"]) expect(await idOf(same)).toBe(id);
      for (const other of ["user@db2.example.com/main", "user@db.example.com/other", "user@db.example.com:5433/main"]) expect(await idOf(other)).not.toBe(id);
      // Without a name, pg uses the database of the user.
      expect(await idOf("a@h")).toBe(await idOf("b@h/a"));
      expect(await idOf("a@h")).not.toBe(await idOf("b@h"));
      vi.stubEnv("PGDATABASE", "main");
      expect(await idOf("user@db.example.com")).toBe(id);
      await expect(idOf("user:secret@[bad/main")).rejects.toThrow(/^Database setup failed$/);
    });
  });

  test("a new instance skips the schema check that another one of its release made", async () => {
    const { redis } = await instance();
    const cache = redisCache(redis, prefix, scope());
    const sql = { query: db.query, transaction: vi.fn(db.transaction) as Database["transaction"] };
    await migrateOnce(sql, cache);
    expect(sql.transaction).toHaveBeenCalledOnce();
    await migrateOnce(sql, cache);
    expect(sql.transaction).toHaveBeenCalledOnce();
    // Another release made the last check.
    await cache.set("schema", "999");
    await migrateOnce(sql, cache);
    expect(sql.transaction).toHaveBeenCalledTimes(2);
  });

  test("a cold start on the schema of the next release keeps its version in Redis, and accounts work", async () => {
    const { redis } = await instance();
    const cache = redisCache(redis, prefix, scope());
    const sql = { query: db.query, transaction: vi.fn(db.transaction) as Database["transaction"] };
    await migrateOnce(sql, cache);
    expect(await cache.get("schema")).toBe("15");
    const before = await (await instance()).tenants.accounts.signIn(person("ada"), oauth("ada"));
    await db.query("ALTER TABLE tenants DROP COLUMN send_usage_data");
    await db.query("INSERT INTO schema_migrations (version) VALUES (16)");
    // The next release wrote its version, or Redis has no entry, or an entry of an earlier check.
    for (const [entry, checks] of [["16", 0], ["", 1], ["14", 1]] as const) {
      vi.mocked(sql.transaction).mockClear();
      await cache.set("schema", entry);
      await migrateOnce(sql, cache);
      expect(sql.transaction).toHaveBeenCalledTimes(checks);
      expect(await cache.get("schema")).toBe("16");
    }
    const { accounts, byId } = (await instance()).tenants;
    expect((await byId(before))?.id).toBe(before);
    const grace = await accounts.signIn(person("grace"), oauth("grace"));
    await accounts.setOnboarding(grace, true, undefined);
    expect(await db.query("SELECT name_confirmed FROM tenants WHERE id = $1", [grace])).toEqual([{ name_confirmed: true }]);
    await db.query("INSERT INTO schema_migrations (version) VALUES (17)");
    for (const entry of ["17", "16.5", "x"]) {
      await cache.set("schema", entry);
      await expect(migrateOnce(sql, cache)).rejects.toThrow("Database schema is newer than this server");
      expect(await cache.get("schema")).toBe(entry);
    }
  });
});
