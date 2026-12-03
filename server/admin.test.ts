import { randomUUID } from "node:crypto";
import { serializeSigned } from "hono/utils/cookie";
import { afterEach, expect, it, vi } from "vitest";
import { isAdmin, parseAdmins } from "./admin.ts";
import { createApp } from "./app.ts";
import { credentialCrypto } from "./db/crypto.ts";
import { migrate } from "./db/migrations.ts";
import { dbTenants } from "./db/tenants.ts";
import { databaseSuites } from "./testing/sql.ts";

const host = "page.example.com";
const origin = `https://${host}`;
const rules = { port: 443, tailnet: null, hosted: { host } };
const auth = { clientId: "client", clientSecret: "test-secret", secret: "test-session-secret-of-32-characters" };
const options = { team: "", dist: "/unused/", watchMs: 0, readOnly: false };
const VIEW_AS = "/api/admin/view-as";
/** Usage data on for the workspace "tracked". */
const tracking = { DD_API_KEY: "dd-key", WG_SESSION_SECRET: auth.secret, WG_TELEMETRY_WORKSPACES: "tracked" };
const hour = () => new Date(Date.now() + 3600_000);

afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); });

it("reads ADMINS as trimmed emails in any case, and no admins when it is unset or empty", () => {
  expect([...parseAdmins(undefined)]).toEqual([]);
  expect([...parseAdmins("")]).toEqual([]);
  expect([...parseAdmins(" , ,")]).toEqual([]);
  const admins = parseAdmins(" Admin@Example.com ,second@example.com,");
  expect([...admins]).toEqual(["admin@example.com", "second@example.com"]);
  expect(isAdmin(admins, "ADMIN@example.com")).toBe(true);
  expect(isAdmin(admins, " second@example.com ")).toBe(true);
  expect(isAdmin(admins, "other@example.com")).toBe(false);
  expect(isAdmin(admins, undefined)).toBe(false);
});

databaseSuites((open) => {
  async function setup(env: NodeJS.ProcessEnv) {
    const sql = await open();
    await migrate(sql);
    const tenants = dbTenants(sql, credentialCrypto({ WG_DATA_KEY: Buffer.alloc(32).toString("base64") }), { linearAuth: auth });
    const accounts = tenants.accounts;
    // Usage data goes nowhere. Linear refuses each request, and each one is recorded.
    const linear: string[] = [];
    vi.stubGlobal("fetch", vi.fn(async (url: string) => {
      if (url.includes("datadoghq")) return new Response(null, { status: 202 });
      linear.push(url);
      return new Response(null, { status: 401 });
    }));
    const app = createApp(rules, { ...options, linearAuth: auth, tenants, telemetryEnv: env });

    async function account(name: string, workspace: string, expiresAt = hour()) {
      const email = name.toLowerCase() + "@example.com";
      const accountId = await accounts.signIn({ linearUserId: name, linearOrgId: workspace + "-id", name, email }, {
        workspaceId: workspace, linearOrgId: workspace + "-id", name: workspace + " workspace", team: "WG", teamLabels: false,
        credential: { kind: "oauth", key: name + "-access", refreshToken: name + "-refresh", expiresAt },
      });
      await accounts.setHuman(accountId, name);
      return { accountId, email, session: () => signIn(accountId, email) };
    }

    /** A browser of a signed-in session. Like the page, it names the view that it shows in each request. */
    async function signIn(accountId: string, email: string) {
      const id = randomUUID();
      const packed = Buffer.from(JSON.stringify({ accountId, id, email: email.toUpperCase(),
        exp: Math.floor(Date.now() / 1000) + 600 })).toString("base64url");
      const cookie = (await serializeSigned("__Host-wg_session", packed, auth.secret, { secure: true, path: "/" })).split(";")[0];
      const browser = {
        id,
        /** The view that this page shows; undefined: a page that names none. */
        state: undefined as string | undefined,
        async request(path: string, method = "GET", data?: object, headers: Record<string, string> = {}) {
          const response = await app.request(path, { method, headers: {
            host, origin, cookie, "content-type": "application/json",
            ...(browser.state ? { "x-wg-view": browser.state } : {}), ...headers,
          }, body: data && JSON.stringify(data) });
          if (path === VIEW_AS && response.ok) browser.state = (await response.clone().json()).viewState;
          return response;
        },
        async json(path: string) {
          const response = await browser.request(path);
          expect(response.status).toBe(200);
          return response.json();
        },
        /** Load the page: read its config, as the page does at start. */
        async load() {
          const config = await (await app.request("/api/config", { headers: { host, origin, cookie } })).json();
          browser.state = config.viewState;
          return config;
        },
        human: async () => (await browser.json("/api/account")).human,
      };
      await browser.load();
      return browser;
    }
    const close = async () => { app.link.stop(); await tenants.close(); await sql.close(); };
    return { app, sql, accounts, account, linear, close };
  }

  it("lets an admin view a tracked account read-only, then return to their own account", async () => {
    const t = await setup({ ...tracking, ADMINS: " other@example.com, ADMIN@example.com " });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      const ada = await t.account("Ada", "tracked");
      await t.account("Pat", "untracked");

      expect(await admin.json(VIEW_AS)).toEqual({ viewAs: null, viewState: "self", workspaces: [
        { id: "tracked", name: "tracked workspace", accounts: [{ id: ada.accountId, name: "Ada", email: "ada@example.com" }] },
      ] });
      expect((await admin.request(VIEW_AS, "POST", { account: ada.accountId })).status).toBe(200);
      const config = await admin.load();
      expect(config).toMatchObject({ admin: true, readOnly: true, telemetry: false, push: false, link: null,
        viewAs: { account: ada.accountId, name: "Ada", email: "ada@example.com" } });
      expect(config.viewState).not.toBe("self");
      expect(await admin.human()).toBe("Ada");
      // Each write is refused, also one that the viewed account could make.
      expect((await admin.request("/api/account", "PATCH", { human: "Changed" })).status).toBe(403);
      expect((await admin.request("/api/account/tokens", "POST", { name: "token" })).status).toBe(403);
      expect(await (await ada.session()).human()).toBe("Ada");

      expect((await admin.request(VIEW_AS, "DELETE", {})).status).toBe(200);
      expect(admin.state).toBe("self");
      expect(await admin.human()).toBe("Admin");
      expect((await admin.request("/api/account", "PATCH", { human: "Admin" })).status).toBe(200);
    } finally { await t.close(); }
  });

  it("gives a non-admin only their own account and refuses the view-as routes", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await t.account("Admin", "tracked");
      const adaAccount = await t.account("Ada", "tracked");
      const ada = await adaAccount.session();
      expect((await ada.request(VIEW_AS)).status).toBe(403);
      expect((await ada.request(VIEW_AS, "POST", { account: admin.accountId })).status).toBe(403);
      // A grant that names the non-admin's session gives nothing: only an admin's session can have a view.
      await t.accounts.viewGrants.start(adaAccount.accountId, admin.accountId, ada.id, hour());
      expect(await ada.human()).toBe("Ada");
      const config = await ada.load();
      expect(config.viewAs).toBeUndefined();
      expect(config.admin).toBeUndefined();
      expect((await ada.request("/api/account", "PATCH", { human: "Ada" })).status).toBe(200);
    } finally { await t.close(); }
  });

  it("checks the real admin account on each request (finding 1)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const adminAccount = await t.account("Admin", "tracked");
      const ada = await t.account("Ada", "tracked");
      const first = await adminAccount.session();
      const second = await adminAccount.session();
      expect((await first.request(VIEW_AS, "POST", { account: ada.accountId })).status).toBe(200);
      expect(await first.human()).toBe("Ada");

      // A later sign-in changed the stored email: the old session's email no longer makes it an admin.
      await t.sql.query("UPDATE users SET email = 'renamed@example.com' WHERE id = (SELECT owner_user_id FROM tenants WHERE id = $1)", [adminAccount.accountId]);
      expect(await (await first.load()).viewAs).toBeUndefined();
      expect(await first.human()).toBe("Admin");
      expect((await first.request(VIEW_AS)).status).toBe(403);
      expect((await first.request(VIEW_AS, "POST", { account: ada.accountId })).status).toBe(403);
      await t.sql.query("UPDATE users SET email = 'admin@example.com' WHERE id = (SELECT owner_user_id FROM tenants WHERE id = $1)", [adminAccount.accountId]);
      expect((await first.load()).viewAs?.account).toBe(ada.accountId);

      // The admin deletes the account in the second browser. The first one's session cannot list, start, or read.
      expect((await second.request("/api/account", "DELETE", { confirm: "delete" })).status).toBe(200);
      expect((await first.request(VIEW_AS)).status).toBe(403);
      expect((await first.request(VIEW_AS, "POST", { account: ada.accountId })).status).toBe(403);
      const after = await first.request("/api/account");
      expect(after.status).not.toBe(200);
      expect(JSON.stringify(await after.json())).not.toContain("Ada");
    } finally { await t.close(); }
  });

  it("ends the view when the session signs out", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      const ada = await t.account("Ada", "tracked");
      await admin.request(VIEW_AS, "POST", { account: ada.accountId });
      expect((await admin.request("/auth/logout")).status).toBe(302);
      expect(await t.accounts.viewGrants.live(admin.id)).toBeNull();
      expect((await admin.request("/api/account")).status).toBe(401);
    } finally { await t.close(); }
  });

  it("uses only the verified, tracked sign-in workspace (finding 2)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      // Signed in through an untracked workspace, with a tracked workspace attached: not verified membership.
      const pat = await t.account("Pat", "untracked");
      await t.accounts.attachOAuth(pat.accountId, { workspaceId: "tracked", linearOrgId: "tracked-id", name: "tracked workspace",
        team: "WG", teamLabels: false, credential: { kind: "oauth", key: "pat-tracked", refreshToken: "r", expiresAt: hour() } });
      // Signed in through the tracked workspace, with an untracked workspace attached.
      const ada = await t.account("Ada", "tracked");
      await t.accounts.attachOAuth(ada.accountId, { workspaceId: "private", linearOrgId: "private-id", name: "private workspace",
        team: "WG", teamLabels: false, credential: { kind: "oauth", key: "ada-private", refreshToken: "r", expiresAt: hour() } });

      const { workspaces } = await admin.json(VIEW_AS);
      expect(workspaces.flatMap(({ accounts }: { accounts: { id: string }[] }) => accounts.map(({ id }) => id))).toEqual([ada.accountId]);
      expect((await admin.request(VIEW_AS, "POST", { account: pat.accountId })).status).toBe(404);
      for (const account of [undefined, randomUUID(), "not-an-id"]) {
        expect((await admin.request(VIEW_AS, "POST", { account })).status).toBe(404);
      }

      expect((await admin.request(VIEW_AS, "POST", { account: ada.accountId })).status).toBe(200);
      const account = await admin.json("/api/account");
      expect(account.connections.map(({ workspace_id }: { workspace_id: string }) => workspace_id)).toEqual(["tracked"]);
      const status = await admin.json("/api/status");
      expect(status.workspaces.map(({ id }: { id: string }) => id)).toEqual(["tracked"]);
      // The untracked workspace and shared projects are not in the view.
      const untracked = await admin.request("/api/projects/project/graph", "GET", undefined, { "x-workspace": "private" });
      expect(untracked.status).toBe(400);
      const shared = await admin.request("/api/projects/project/graph", "GET", undefined, { "x-workspace": "shared:" + randomUUID() });
      expect(shared.status).toBe(400);
      expect(t.linear).toEqual([]);
    } finally { await t.close(); }
  });

  it("shows share settings without their link tokens (finding 3)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      const ada = await t.account("Ada", "tracked");
      const connection = (await t.accounts.readTenant(ada.accountId))!.connections[0].id;
      await t.accounts.shares.make([ada.accountId, connection, "project"], "Project");
      const path = "/api/projects/project/share";
      const own = await (await ada.session()).request(path, "GET", undefined, { "x-workspace": "tracked" });
      expect((await own.json()).collab.url).toMatch(/\/join\//);

      await admin.request(VIEW_AS, "POST", { account: ada.accountId });
      const viewed = await admin.request(path, "GET", undefined, { "x-workspace": "tracked" });
      expect(viewed.status).toBe(200);
      const body = await viewed.json();
      expect(body.collab).toMatchObject({ exists: true });
      expect(JSON.stringify(body)).not.toContain("/join/");
    } finally { await t.close(); }
  });

  it("reads without writing: no key refresh, no settings reads (finding 4)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      // Ada's Linear access token has expired: a normal read would refresh it and store the new one.
      const ada = await t.account("Ada", "tracked", new Date(Date.now() - 60_000));
      const before = await t.sql.query("SELECT credential, refresh_token, status FROM linear_connections WHERE tenant_id = $1", [ada.accountId]);
      await admin.request(VIEW_AS, "POST", { account: ada.accountId });

      const graph = await admin.request("/api/projects/project/graph", "GET", undefined, { "x-workspace": "tracked" });
      expect(graph.status).toBe(409);
      expect((await graph.json()).error).toMatch(/unavailable in view mode/);
      const projects = await admin.request("/api/projects");
      expect(await projects.json()).toMatchObject({ projects: [], workspaces: [{ id: "tracked", error: expect.stringMatching(/unavailable/) }] });
      const connection = (await t.accounts.readTenant(ada.accountId))!.connections[0].id;
      const teams = await admin.request(`/api/account/workspaces/${connection}/teams`);
      expect(teams.status).toBe(409);
      expect((await teams.json()).code).toBe("view_unavailable");

      expect(t.linear.filter((url) => url.includes("oauth"))).toEqual([]);
      expect(await t.sql.query("SELECT credential, refresh_token, status FROM linear_connections WHERE tenant_id = $1", [ada.accountId])).toEqual(before);

      // Bea's token has not expired, but Linear refuses it: a normal read would refresh it after the 401.
      const bea = await t.account("Bea", "tracked");
      const beaBefore = await t.sql.query("SELECT credential, refresh_token, status FROM linear_connections WHERE tenant_id = $1", [bea.accountId]);
      await admin.request(VIEW_AS, "POST", { account: bea.accountId });
      const refused = await admin.request("/api/projects/project/graph", "GET", undefined, { "x-workspace": "tracked" });
      expect(refused.status).toBe(409);
      expect(t.linear.some((url) => url.endsWith("/graphql"))).toBe(true);
      expect(t.linear.filter((url) => url.includes("oauth"))).toEqual([]);
      expect(await t.sql.query("SELECT credential, refresh_token, status FROM linear_connections WHERE tenant_id = $1", [bea.accountId])).toEqual(beaBefore);
    } finally { await t.close(); }
  });

  it("opens no live socket in a view (finding 5)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      const ada = await t.account("Ada", "tracked");
      expect((await admin.load()).link).toBe("/api/link");
      await admin.request(VIEW_AS, "POST", { account: ada.accountId });
      expect((await admin.load()).link).toBeNull();
      expect((await admin.json("/api/status")).link).toBeNull();
      const socket = await admin.request("/api/link?role=page&workspace=tracked", "GET", undefined, { upgrade: "websocket", connection: "Upgrade" });
      expect(socket.status).toBe(403);
    } finally { await t.close(); }
  });

  it("refuses a request of a page that shows another view (finding 6)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const adminAccount = await t.account("Admin", "tracked");
      const ada = await t.account("Ada", "tracked");
      const viewing = await adminAccount.session();
      // Two tabs of one session: one starts the view; the other still shows the admin's own account.
      await viewing.request(VIEW_AS, "POST", { account: ada.accountId });
      const stale = await viewing.request("/api/account", "GET", undefined, { "x-wg-view": "self" });
      expect(stale.status).toBe(409);
      expect((await stale.json()).code).toBe("view_changed");

      // The viewing tab shows Ada's Settings; another tab returns. Its delete then must not delete the admin.
      const gone = viewing.state!;
      await viewing.request(VIEW_AS, "DELETE", {});
      const late = await viewing.request("/api/account", "DELETE", { confirm: "delete" }, { "x-wg-view": gone });
      expect(late.status).toBe(409);
      expect(await t.accounts.readTenant(adminAccount.accountId)).not.toBeNull();
      // A write that names an unknown view is refused.
      expect((await viewing.request("/api/account", "PATCH", { human: "Admin" }, { "x-wg-view": "" })).status).toBe(409);
      expect((await viewing.request("/api/account", "PATCH", { human: "Admin" })).status).toBe(200);
    } finally { await t.close(); }
  });

  it("offers no account when usage data is off, and no view-as without ADMINS", async () => {
    const off = await setup({ WG_TELEMETRY_WORKSPACES: "tracked", WG_SESSION_SECRET: auth.secret, ADMINS: "admin@example.com" });
    try {
      const admin = await (await off.account("Admin", "tracked")).session();
      const ada = await off.account("Ada", "tracked");
      expect((await admin.json(VIEW_AS)).workspaces).toEqual([]);
      expect((await admin.request(VIEW_AS, "POST", { account: ada.accountId })).status).toBe(404);
    } finally { await off.close(); }
    const none = await setup({ ...tracking, ADMINS: " " });
    try {
      const admin = await (await none.account("Admin", "tracked")).session();
      expect((await admin.request(VIEW_AS)).status).toBe(404);
      expect((await admin.load()).admin).toBeUndefined();
    } finally { await none.close(); }
  });
});
