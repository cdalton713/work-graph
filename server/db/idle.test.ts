import { randomBytes, randomUUID } from "node:crypto";
import type { AddressInfo } from "node:net";
import { serve, type ServerType } from "@hono/node-server";
import { serializeSigned } from "hono/utils/cookie";
import { afterEach, beforeAll, beforeEach, describe, expect, test, vi } from "vitest";
import { WebSocket } from "ws";
import { createApp } from "../app.ts";
import { realTimers } from "../link.ts";
import { connectRedis, type RedisLink } from "../redis.ts";
import { pgliteSql, pgliteTemplate } from "../testing/pglite.ts";
import { startTestRedis, testRedis } from "../testing/redis.ts";
import { redisCache } from "./cache.ts";
import { credentialCrypto } from "./crypto.ts";
import { migrate } from "./migrations.ts";
import type { Database } from "./sql.ts";
import { dbTenants, migrateOnce } from "./tenants.ts";

const env = { WG_DATA_KEY: randomBytes(32).toString("base64") };
const secret = "s".repeat(32);
const linearAuth = { clientId: "client", clientSecret: "secret", secret };
const host = "example.com";
const project = "project";
const oauth = (name: string) => ({
  workspaceId: name, linearOrgId: name, name, team: "WG", teamLabels: true,
  credential: { kind: "oauth" as const, key: name + "-key", refreshToken: name + "-refresh", expiresAt: new Date(Date.now() + 86_400_000) },
});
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
    for (const run of cleanup.reverse()) await run();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    await db.close();
    await server.close();
  });

  /** One instance of the service: its own process caches, on the shared Postgres and Redis. */
  async function instance() {
    const count = (query: Database["query"]): Database["query"] => (text, params) => { queries.push(text); return query(text, params); };
    const sql = { query: count(db.query), transaction: ((run) => db.transaction((tx) => run({ query: count(tx.query) }))) as Database["transaction"] };
    const redis: RedisLink = connectRedis(server.url, prefix + "accounts:");
    await redis.waitReady();
    const tenants = dbTenants(sql, credentialCrypto(env), { redis, prefix: prefix + "accounts:", linearAuth });
    cleanup.push(() => { tenants.close(); redis.close(); });
    return { tenants, redis };
  }

  /** The instance with its HTTP server. `beat` runs one turn of its timers: the heartbeat and the Linear check. */
  async function page() {
    const { tenants, redis } = await instance();
    const beats: (() => void)[] = [];
    const app = createApp({ port: 443, tailnet: null, hosted: { host } }, {
      team: "", dist: "/unused/", workspaces: [], readOnly: false, linearAuth, tenants, watchMs: 0,
      redisUrl: server.url, redisPrefix: prefix, linkMaxAgeMs: 270_000,
      linkTimers: { ...realTimers, every: (fn) => { beats.push(fn); return () => {}; } },
      telemetryEnv: { ADMINS: "ada@example.com", DD_API_KEY: "key", WG_SESSION_SECRET: secret, WG_TELEMETRY_WORKSPACES: "ada" },
    });
    const http = await new Promise<ServerType>((resolve) => { const s = serve({ fetch: app.fetch, port: 0, hostname: "127.0.0.1" }, () => resolve(s)); });
    app.injectWebSocket(http as Parameters<typeof app.injectWebSocket>[0]);
    cleanup.push(async () => { app.link.stop(); (http as import("node:http").Server).closeAllConnections(); await new Promise((done) => http.close(done)); });
    const sockets: WebSocket[] = [];
    cleanup.push(() => { for (const socket of sockets) socket.terminate(); });
    const connect = (query: string, headers: Record<string, string>) => new Promise<WebSocket | number>((resolve, reject) => {
      const ws = new WebSocket(`ws://127.0.0.1:${(http.address() as AddressInfo).port}/api/link?project=${project}&${query}`, { headers: { host, ...headers } });
      sockets.push(ws);
      ws.on("open", () => resolve(ws));
      ws.on("unexpected-response", (_request, response) => { response.resume(); resolve(response.statusCode!); });
      ws.on("error", reject);
    });
    const beat = async () => {
      for (const fn of beats) fn();
      await app.link.check();
      await new Promise((resolve) => setTimeout(resolve, 60));
    };
    return { tenants, redis, app, connect, beat };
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

    const cycle = async (at: Awaited<ReturnType<typeof page>>) => {
      const held = [
        await at.connect("role=coordinator&workspace=ada", owner),
        await at.connect(`role=coordinator&workspace=${shared}`, member),
        await at.connect("role=page&workspace=ada", tab),
      ];
      for (const ws of held) expect(ws).toBeInstanceOf(WebSocket);
      for (let i = 0; i < 3; i++) {
        // `wg agents --wait` opens a short connection for each snapshot.
        const sender = await at.connect("role=coordinator&workspace=ada", owner) as WebSocket;
        sender.send(JSON.stringify({ v: 1, type: "agents", id: randomUUID(), project: { workspace: "", id: project }, at: "", payload: { agents: [] } }));
        await at.beat();
        sender.close();
        // Its poll of a shared plan, and the claims that `wg next --wait` reads.
        for (const [headers, workspace] of [[owner, "ada"], [member, shared]] as const) {
          const all = { host, ...headers, "x-workspace": workspace };
          expect((await at.app.request(`/api/projects/${project}/plan`, { headers: { ...all, "if-none-match": '"1"' } })).status).toBe(304);
          expect((await at.app.request(`/api/projects/${project}/claims`, { headers: all })).status).toBe(200);
          expect((await at.app.request(`/api/projects/${project}/presence`, { headers: all })).status).toBe(200);
        }
      }
      for (const ws of held) {
        expect((ws as WebSocket).readyState).toBe(WebSocket.OPEN);
        (ws as WebSocket).close();
      }
      await at.beat();
    };
    await cycle(first);
    queries = [];
    await cycle(first);
    await cycle(first);
    expect(queries).toEqual([]);
    // A new instance has no memory of its own.
    await cycle(await page());
    expect(queries).toEqual([]);
  }, 30_000);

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

  test("a revocation fails when Redis cannot end the stored answers", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const { tenants, redis } = await instance();
    const ada = await tenants.accounts.createAccount(person("ada"), "Ada", oauth("ada"));
    const { id, token } = await tenants.accounts.createToken(ada, "waiter");
    redis.close();
    await expect(tenants.accounts.revokeToken(ada, id)).rejects.toThrow("Redis link unavailable");
    // Postgres still answers for a client while Redis is away.
    expect((await tenants.fromToken(`Bearer ${token}`))?.id).toBe(ada);
  });

  test("a held subject stores and serves no answer, and a change during a load ends the answer", async () => {
    const { redis } = await instance();
    const cache = redisCache(redis, prefix);
    let value = 1;
    const read = () => cache.read("key", ["subject"], async () => ({ value }));
    expect(await read()).toMatchObject({ value: 1, stamp: expect.any(String) });
    const release = await cache.hold("subject");
    const other = await cache.hold("subject");
    expect(await read()).toEqual({ value: 1 });
    await release();
    value = 2;
    // The second change is still open.
    expect(await read()).toEqual({ value: 2 });
    await other();
    value = 3;
    expect((await read()).value).toBe(3);
    value = 4;
    expect((await read()).value).toBe(3);
    await cache.settle("subject");
    await cache.read("key", ["subject"], async () => { await cache.settle("subject"); return { value: "old" }; });
    expect((await read()).value).toBe(4);
  });

  test("a new instance skips the schema check that another one of its release made", async () => {
    const { redis } = await instance();
    const cache = redisCache(redis, prefix);
    const sql = { query: db.query, transaction: vi.fn(db.transaction) as Database["transaction"] };
    const url = "postgres://user:secret@db.example.com/main";
    await migrateOnce(sql, url, cache);
    expect(sql.transaction).toHaveBeenCalledOnce();
    await migrateOnce(sql, url, cache);
    expect(sql.transaction).toHaveBeenCalledOnce();
    // Another release made the last check.
    await cache.set("schema:db.example.com/main", "999");
    await migrateOnce(sql, url, cache);
    expect(sql.transaction).toHaveBeenCalledTimes(2);
  });

  test("the last use of a token stays current while Postgres does not see it", async () => {
    const { tenants } = await instance();
    const ada = await tenants.accounts.createAccount(person("ada"), "Ada", oauth("ada"));
    const { token } = await tenants.accounts.createToken(ada, "waiter");
    await tenants.fromToken(`Bearer ${token}`);
    const later = Date.now() + 3_600_000;
    vi.spyOn(Date, "now").mockReturnValue(later);
    await tenants.fromToken(`Bearer ${token}`);
    expect((await tenants.accounts.tokenSummary(ada)).tokens[0].lastUsedAt).toEqual(new Date(later));
  });
});
