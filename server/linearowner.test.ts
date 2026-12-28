import { randomUUID } from "node:crypto";
import { serializeSigned } from "hono/utils/cookie";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { createApp } from "./app.ts";
import { credentialCrypto } from "./db/crypto.ts";
import { migrate } from "./db/migrations.ts";
import { dbTenants } from "./db/tenants.ts";
import { MAX_PARALLEL } from "./linear.ts";
import { withPageState } from "./testing/pagestate.ts";
import { pgliteSql, pgliteTemplate } from "./testing/pglite.ts";

const host = "page.example.com";
const auth = { clientId: "client", clientSecret: "secret", secret: "test-session-secret-of-32-characters" };
const empty = { nodes: [], pageInfo: { hasNextPage: false } };
const apiKey = () => "lin_api_" + randomUUID().replaceAll("-", "");

afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); });

describe("the Linear connection of an account", () => {
  // The first database of a process is slow to build. It does not count against the time of a test.
  beforeAll(async () => { await pgliteTemplate(); });
  async function setup(answer: (query: string, authorization: string) => Promise<Response> | Response) {
    const db = await pgliteSql();
    await migrate(db);
    const tenants = dbTenants(db, credentialCrypto({ WG_DATA_KEY: Buffer.alloc(32).toString("base64") }), { linearAuth: auth });
    const app = createApp({ port: 443, tailnet: null, hosted: { host } }, { team: "WG", dist: "/unused/", watchMs: 0, readOnly: false, linearAuth: auth, tenants });
    for (const level of ["log", "warn", "error"] as const) vi.spyOn(console, level).mockImplementation(() => {});
    const fetch = vi.fn(async (_url: string, init: RequestInit) =>
      answer(JSON.parse(String(init.body)).query, new Headers(init.headers).get("authorization")!));
    vi.stubGlobal("fetch", fetch);
    async function account(name: string, kind: "oauth" | "api_key" = "oauth") {
      const id = await tenants.accounts.signIn({ linearUserId: name, linearOrgId: "org", name, email: name + "@example.com" }, {
        workspaceId: "work", linearOrgId: "org", name: "Work", team: "WG", teamLabels: false,
        credential: kind === "api_key" ? { kind, key: apiKey() } : { kind, key: name + "-access", refreshToken: "refresh", expiresAt: new Date(Date.now() + 3600_000) },
      });
      const packed = Buffer.from(JSON.stringify({
        accountId: id, id: randomUUID(), email: name + "@example.com", exp: Math.floor(Date.now() / 1000) + 600,
      })).toString("base64url");
      const cookie = (await serializeSigned("__Host-wg_session", packed, auth.secret, { secure: true, path: "/" })).split(";")[0];
      const request = async (path: string, workspace?: string, method = "GET", body?: object) => app.request(path, {
        method, body: body && JSON.stringify(body),
        headers: withPageState(auth.secret, { host, cookie, origin: "https://" + host, "content-type": "application/json", ...(workspace && { "x-workspace": workspace }) }),
      });
      return { id, request };
    }
    return { app, tenants, fetch, account, close: async () => { app.link.stop(); tenants.close(); await db.close(); } };
  }
  const identity = (org: string) => Response.json({ data: {
    viewer: { name: "Ada" }, organization: { id: org, name: org, urlKey: org, subscription: { type: "free" } },
    teams: { nodes: [{ key: "WG", name: "WG", parent: null }], pageInfo: { hasNextPage: false } },
  } });

  it.each(["oauth", "api_key"] as const)("shows Linear's text to the owner only, also when a member shares the load (%s)", async (kind) => {
    const text = "Private owner diagnostic";
    let release = () => {}, held = false;
    const t = await setup(async (query) => {
      if (query.includes("projects(")) return Response.json({ data: { teams: { nodes: [{ projects: { ...empty, nodes: [{ id: "project", name: "Example" }] } }] } } });
      if (!query.includes("viewer{id}")) return Response.json({ data: { project: { id: "project", name: "Example" } } });
      if (held) await new Promise<void>((resolve) => { release = resolve; });
      return Response.json({ errors: [{ message: text }] });
    });
    try {
      let ada = await t.account("ada");
      const grace = await t.account("grace");
      const connection = (await t.tenants.accounts.readTenant(ada.id))!.connections[0].id;
      const { created } = (await t.tenants.accounts.shares.make([ada.id, connection, "project"], "Example"))!;
      const { membership } = await t.tenants.accounts.shares.join(grace.id, created.collab!) as { membership: string };
      const shared = "shared:" + membership;
      // Only a workspace with a Linear sign-in can be shared. Its credential can change later.
      if (kind === "api_key") ada = await t.account("ada", kind);
      expect((await t.tenants.accounts.readTenant(ada.id))!.connections[0].kind).toBe(kind);
      const graph = "/api/projects/project/graph";
      const error = async (response: Response | Promise<Response>) => (await (await response).json()).error;
      expect(await error(grace.request(graph, shared))).toBe("Linear: HTTP 200");
      const row = async (person: typeof ada, workspace: string) =>
        (await (await person.request("/api/overview")).json()).summaries.find((entry: { workspace: string }) => entry.workspace === workspace)?.error;
      expect(await row(grace, shared)).toBe("Linear: HTTP 200");
      expect(await row(ada, "work")).toBe("Linear: " + text);
      // Both requests wait for one load, in each order.
      for (const people of [[ada, grace], [grace, ada]]) {
        held = true;
        t.fetch.mockClear();
        const answers = people.map(async (person) => [person === ada, await error(person.request(graph, person === ada ? "work" : shared))]);
        await vi.waitFor(() => expect(t.fetch).toHaveBeenCalled());
        await new Promise((resolve) => setTimeout(resolve, 50));
        held = false;
        release();
        expect(Object.fromEntries(await Promise.all(answers))).toEqual({ true: "Linear: " + text, false: "Linear: HTTP 200" });
      }
    } finally { release(); await t.close(); }
  });

  it("keeps one request limit for an account through a change of the account and for its key checks", async () => {
    const waiting: (() => void)[] = [];
    let hold = false;
    const t = await setup(async (query) => {
      if (hold) await new Promise<void>((resolve) => waiting.push(resolve));
      return query.includes("AccountTeams") || query.includes("subscription") ? identity("second")
        : Response.json({ data: { project: { id: "project", name: "Example", url: "u" } } });
    });
    const release = () => { hold = false; for (const next of waiting.splice(0)) next(); };
    const settled = () => new Promise((resolve) => setTimeout(resolve, 100));
    try {
      const ada = await t.account("ada"), grace = await t.account("grace");
      const confirm = (person: typeof ada) => person.request("/api/projects/project/confirm", "work");
      const added = await ada.request("/api/account/workspaces", undefined, "POST", { key: apiKey() });
      expect(added.status).toBe(201);
      const { connection } = await added.json();

      hold = true;
      const active = Array.from({ length: MAX_PARALLEL }, () => confirm(ada));
      await vi.waitFor(() => expect(waiting).toHaveLength(MAX_PARALLEL));
      // A new name starts a new cache for the account.
      expect((await ada.request("/api/account", undefined, "PATCH", { human: "Ada L" })).status).toBe(200);
      const more = [confirm(ada), ada.request(`/api/account/workspaces/${connection.id}/key`, undefined, "PUT", { key: apiKey() })];
      const other = confirm(grace);
      await vi.waitFor(() => expect(waiting).toHaveLength(MAX_PARALLEL + 1));
      await settled();
      expect(waiting).toHaveLength(MAX_PARALLEL + 1);
      release();
      for (const response of await Promise.all([...active, ...more, other])) expect(response.status).toBe(200);

      // Key checks alone keep the limit too.
      hold = true;
      const checks = Array.from({ length: MAX_PARALLEL + 1 }, () =>
        ada.request(`/api/account/workspaces/${connection.id}/key`, undefined, "PUT", { key: apiKey() }));
      await vi.waitFor(() => expect(waiting).toHaveLength(MAX_PARALLEL));
      await settled();
      expect(waiting).toHaveLength(MAX_PARALLEL);
      release();
      await Promise.all(checks);
    } finally { release(); await t.close(); }
  });

  it("uses the request limit of the person who writes, not of the owner of the shared project", async () => {
    const writes: (() => void)[] = [];
    const t = await setup(async (query, authorization) => {
      if (query.includes("commentCreate")) {
        expect(authorization).toContain("grace");
        await new Promise<void>((next) => writes.push(next));
      }
      return Response.json({ data: {
        project: { id: "project", name: "Example", url: "u" },
        issue: { id: "issue", project: { id: "project" }, team: { key: "WG" } },
        commentCreate: { success: true, comment: { id: "comment", body: "Hello", user: null } },
      } });
    });
    try {
      const ada = await t.account("ada"), grace = await t.account("grace");
      const connection = (await t.tenants.accounts.readTenant(ada.id))!.connections[0].id;
      const { created } = (await t.tenants.accounts.shares.make([ada.id, connection, "project"], "Example"))!;
      const { membership } = await t.tenants.accounts.shares.join(grace.id, created.collab!) as { membership: string };
      const sent = Array.from({ length: MAX_PARALLEL }, () =>
        grace.request("/api/issues/issue/comments", "shared:" + membership, "POST", { body: "Hello" }));
      await vi.waitFor(() => expect(writes).toHaveLength(MAX_PARALLEL));
      const confirm = (person: typeof ada) => person.request("/api/projects/project/confirm", "work");
      let member = false;
      const own = confirm(grace).then((response) => { member = true; return response; });
      const settled = new Promise((resolve) => setTimeout(resolve, 200, "waits"));
      expect(await Promise.race([confirm(ada).then(({ status }) => status), settled])).toBe(200);
      await settled;
      expect(member).toBe(false);
      for (const next of writes.splice(0)) next();
      for (const response of await Promise.all([own, ...sent])) expect(response.ok).toBe(true);
    } finally { for (const next of writes.splice(0)) next(); await t.close(); }
  });

  it("keeps the slot of a key check until its body is read", async () => {
    const bodies: (() => void)[] = [];
    let hold = false;
    const t = await setup((query) => {
      const answer = identity("second");
      if (!hold || !query.includes("AccountTeams")) return answer;
      return new Response(new ReadableStream({ async start(controller) {
        const bytes = new Uint8Array(await answer.arrayBuffer());
        bodies.push(() => { controller.enqueue(bytes); controller.close(); });
      } }));
    });
    const release = () => { hold = false; for (const next of bodies.splice(0)) next(); };
    try {
      const ada = await t.account("ada");
      const { connection } = await (await ada.request("/api/account/workspaces", undefined, "POST", { key: apiKey() })).json();
      hold = true;
      const checks = Array.from({ length: MAX_PARALLEL + 1 }, () =>
        ada.request(`/api/account/workspaces/${connection.id}/key`, undefined, "PUT", { key: apiKey() }));
      await vi.waitFor(() => expect(bodies).toHaveLength(MAX_PARALLEL));
      await new Promise((resolve) => setTimeout(resolve, 100));
      expect(bodies).toHaveLength(MAX_PARALLEL);
      release();
      for (const response of await Promise.all(checks)) expect(response.status).toBe(200);
    } finally { release(); await t.close(); }
  });

  it.each(["work", "second"])("holds the board reads after a rate limit of the plan check (%s)", async (workspace) => {
    let limited = false;
    const t = await setup((query) => query.includes("subscription") && limited ? new Response(null, { status: 429, headers: { "retry-after": "90" } })
      : query.includes("AccountTeams") || query.includes("subscription") ? identity("second")
      : Response.json({ data: { project: { id: "project", name: "Example", url: "u" } } }));
    try {
      const ada = await t.account("ada");
      await ada.request("/api/account/workspaces", undefined, "POST", { key: apiKey() });
      const { id } = (await t.tenants.accounts.readTenant(ada.id))!.connections.find((row) => row.workspaceId === workspace)!;
      limited = true;
      expect((await ada.request(`/api/account/workspaces/${id}`, undefined, "PATCH", { team: "WG" })).status).toBe(200);
      t.fetch.mockClear();
      const held = await ada.request("/api/projects/project/confirm", workspace);
      expect(held.status).toBe(429);
      expect(Number(held.headers.get("retry-after"))).toBeGreaterThan(80);
      expect(t.fetch).not.toHaveBeenCalled();
    } finally { await t.close(); }
  });

  it("holds the board reads of a key after a rate limit of its check, and no other key", async () => {
    let limited = false;
    const t = await setup((query) => limited ? new Response(null, { status: 429, headers: { "retry-after": "90" } })
      : query.includes("AccountTeams") || query.includes("subscription") ? identity("second")
      : Response.json({ data: { project: { id: "project", name: "Example", url: "u" } } }));
    try {
      const ada = await t.account("ada");
      const key = apiKey();
      const { connection } = await (await ada.request("/api/account/workspaces", undefined, "POST", { key })).json();
      const replace = (value: string) => ada.request(`/api/account/workspaces/${connection.id}/key`, undefined, "PUT", { key: value });
      const confirm = (workspace: string) => ada.request("/api/projects/project/confirm", workspace);
      limited = true;
      await replace(apiKey());
      limited = false;
      expect((await confirm("second")).status).toBe(200);
      limited = true;
      await replace(key);
      limited = false;
      t.fetch.mockClear();
      const held = await confirm("second");
      expect(held.status).toBe(429);
      expect(Number(held.headers.get("retry-after"))).toBeGreaterThan(80);
      expect(t.fetch).not.toHaveBeenCalled();
      expect((await confirm("work")).status).toBe(200);
    } finally { await t.close(); }
  });
});
