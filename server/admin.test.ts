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
    const others: ReturnType<typeof createApp>[] = [];
    /** Another server instance on the same database, as on a host with more than one. */
    const another = (anotherEnv: NodeJS.ProcessEnv = env) => {
      const server = createApp(rules, { ...options, linearAuth: auth, tenants, telemetryEnv: anotherEnv });
      others.push(server);
      return server;
    };

    async function account(name: string, workspace: string, expiresAt = hour()) {
      const email = name.toLowerCase() + "@example.com";
      const accountId = await accounts.signIn({ linearUserId: name, linearOrgId: workspace + "-id", name, email }, {
        workspaceId: workspace, linearOrgId: workspace + "-id", name: workspace + " workspace", team: "WG", teamLabels: false,
        credential: { kind: "oauth", key: name + "-access", refreshToken: name + "-refresh", expiresAt },
      });
      await accounts.setHuman(accountId, name);
      return { accountId, email, session: (server = app) => signIn(accountId, email, server) };
    }

    /** A browser of a signed-in session. Like the page, it names the page state that it shows in each request. */
    async function signIn(accountId: string, email: string, server = app) {
      const id = randomUUID();
      const packed = Buffer.from(JSON.stringify({ accountId, id, email: email.toUpperCase(),
        exp: Math.floor(Date.now() / 1000) + 600 })).toString("base64url");
      const cookie = (await serializeSigned("__Host-wg_session", packed, auth.secret, { secure: true, path: "/" })).split(";")[0];
      return page(id, cookie, server);
    }

    /** A page (a tab) of the session with this cookie, on `server`. */
    async function page(id: string, cookie: string, server = app) {
      const browser = {
        id,
        cookie,
        /** The page state that this page shows; undefined: a page that names none. */
        state: undefined as string | undefined,
        /** Another tab of the same session, on `server`. */
        tab: (other = server) => page(id, cookie, other),
        async request(path: string, method = "GET", data?: object, headers: Record<string, string> = {}) {
          const response = await server.request(path, { method, headers: {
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
          const config = await (await server.request("/api/config", { headers: { host, origin, cookie } })).json();
          browser.state = config.viewState;
          return config;
        },
        human: async () => (await browser.json("/api/account")).human,
      };
      await browser.load();
      return browser;
    }
    const close = async () => {
      for (const server of [app, ...others]) server.link.stop();
      await tenants.close();
      await sql.close();
    };
    return { app, another, sql, accounts, account, linear, close };
  }

  it("lets an admin view a tracked account read-only, then return to their own account", async () => {
    const t = await setup({ ...tracking, ADMINS: " other@example.com, ADMIN@example.com " });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      const ada = await t.account("Ada", "tracked");
      await t.account("Pat", "untracked");

      const self = admin.state;
      expect(self).toMatch(/^[\w-]{43}$/);
      expect(await admin.json(VIEW_AS)).toEqual({ viewAs: null, viewState: self, workspaces: [
        { id: "tracked", name: "tracked workspace", accounts: [{ id: ada.accountId, name: "Ada", email: "ada@example.com" }] },
      ] });
      expect((await admin.request(VIEW_AS, "POST", { account: ada.accountId })).status).toBe(200);
      const config = await admin.load();
      expect(config).toMatchObject({ admin: true, readOnly: true, telemetry: false, push: false, link: null,
        viewAs: { account: ada.accountId, name: "Ada", email: "ada@example.com" } });
      expect(config.viewState).not.toBe(self);
      expect(await admin.human()).toBe("Ada");
      // Each write is refused, also one that the viewed account could make.
      expect((await admin.request("/api/account", "PATCH", { human: "Changed" })).status).toBe(403);
      expect((await admin.request("/api/account/tokens", "POST", { name: "token" })).status).toBe(403);
      expect(await (await ada.session()).human()).toBe("Ada");

      expect((await admin.request(VIEW_AS, "DELETE", {})).status).toBe(200);
      expect(admin.state).toBe(self);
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
      // Return has the same admin check: a non-admin page with its current page state cannot reach it.
      expect(ada.state).toBeTruthy();
      expect((await ada.request(VIEW_AS, "DELETE", {})).status).toBe(403);
      // A grant that names the non-admin's session gives nothing: only an admin's session can have a view.
      await t.accounts.viewGrants.transition(ada.id, () => true, { admin: adaAccount.accountId, target: admin.accountId, expiresAt: hour() });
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
      // The first page shows a view that ended: it is stale. Loaded again, it is no admin's page.
      expect((await first.request(VIEW_AS)).status).toBe(409);
      await first.load();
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
      expect(t.linear).toEqual([]);
    } finally { await t.close(); }
  });

  it("keeps the projects that others share with the viewed account out of the view", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      const ada = await t.account("Ada", "tracked");
      // Bea shares a project, and Ada joins it: a real membership.
      const bea = await t.account("Bea", "tracked");
      const beaConnection = (await t.accounts.readTenant(bea.accountId))!.connections[0].id;
      const links = await t.accounts.shares.make([bea.accountId, beaConnection, "project"], "Project");
      expect(await t.accounts.shares.join(ada.accountId, links!.created.collab!)).toBeTruthy();
      const [membership] = await t.accounts.shares.memberships(ada.accountId);
      const shared = "shared:" + membership.id;
      const own = await ada.session();
      expect((await own.json("/api/status")).workspaces.map(({ id }: { id: string }) => id)).toContain(shared);
      expect((await own.request("/api/projects/project/claims", "GET", undefined, { "x-workspace": shared })).status).toBe(200);

      await admin.request(VIEW_AS, "POST", { account: ada.accountId });
      expect((await admin.json("/api/status")).workspaces.map(({ id }: { id: string }) => id)).toEqual(["tracked"]);
      for (const path of ["/api/projects/project/graph", "/api/projects/project/claims", "/api/projects/project/share"]) {
        const response = await admin.request(path, "GET", undefined, { "x-workspace": shared });
        expect([400, 404]).toContain(response.status);
        expect(JSON.stringify(await response.json())).not.toMatch(/Bea|join|collaborator/);
      }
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
      // The refusal names the view of the session now, so the page can tell a change of the view from a new sign-in.
      expect(await stale.json()).toMatchObject({ code: "view_changed", viewAs: ada.accountId });

      // The viewing tab shows Ada's Settings; another tab returns. Its delete then must not delete the admin.
      const gone = viewing.state!;
      await viewing.request(VIEW_AS, "DELETE", {});
      const late = await viewing.request("/api/account", "DELETE", { confirm: "delete" }, { "x-wg-view": gone });
      expect(late.status).toBe(409);
      expect((await late.json()).viewAs).toBeNull();
      expect(await t.accounts.readTenant(adminAccount.accountId)).not.toBeNull();
      // A write that names an unknown view is refused.
      expect((await viewing.request("/api/account", "PATCH", { human: "Admin" }, { "x-wg-view": "" })).status).toBe(409);
      expect((await viewing.request("/api/account", "PATCH", { human: "Admin" })).status).toBe(200);
    } finally { await t.close(); }
  });

  it("names the view of the session in a refusal after the same admin signs in again", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const adminAccount = await t.account("Admin", "tracked");
      const before = await adminAccount.session();
      // Another tab signs in again: a new session with no view. The view of this page (the admin itself) did not change.
      const again = await adminAccount.session();
      const stale = await again.request("/api/account", "GET", undefined, { "x-wg-view": before.state! });
      expect(stale.status).toBe(409);
      expect(await stale.json()).toMatchObject({ code: "view_changed", viewAs: null });
    } finally { await t.close(); }
  });

  it("binds each request to the session and the scope that its page shows (review 2, P1)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const adminAccount = await t.account("Admin", "tracked");
      const ada = await t.account("Ada", "tracked");
      const bob = await t.account("Bob", "tracked");
      const changed = async (response: Response) => {
        expect(response.status).toBe(409);
        expect((await response.json()).code).toBe("view_changed");
      };
      // A tab shows Ada's account. Another tab signs in as Bob, so the first tab's next request carries Bob's cookie.
      const adaPage = await ada.session();
      const adminPage = await adminAccount.session();
      const bobPage = await bob.session();
      for (const stale of [adaPage.state!, adminPage.state!, "self"]) {
        await changed(await bobPage.request("/api/account", "DELETE", { confirm: "delete" }, { "x-wg-view": stale }));
        await changed(await bobPage.request("/api/account", "PATCH", { human: "Changed" }, { "x-wg-view": stale }));
      }
      expect(await bobPage.human()).toBe("Bob");

      // A page without a state can read, but not write; the join is a write too.
      const bare = await bob.session();
      bare.state = undefined;
      expect(await bare.human()).toBe("Bob");
      await changed(await bare.request("/api/account", "PATCH", { human: "Changed" }));
      await changed(await bare.request("/api/join", "POST", { token: "x".repeat(43), confirm: true }));
      await changed(await bare.request("/api/account/tokens", "POST", { name: "token" }));
      expect(await bobPage.human()).toBe("Bob");

      // The admin views Ada. Then a deployment drops the admin from ADMINS, or sets none: the page of the view is
      // stale there, so its writes and reads are refused, and they never act on the admin's own account.
      const viewing = await adminAccount.session();
      await viewing.request(VIEW_AS, "POST", { account: ada.accountId });
      for (const env of [{ ...tracking, ADMINS: "other@example.com" }, { ...tracking, ADMINS: "" }]) {
        const tab = await viewing.tab(t.another(env));
        tab.state = viewing.state;
        await changed(await tab.request("/api/account", "PATCH", { human: "Changed" }));
        await changed(await tab.request("/api/account", "DELETE", { confirm: "delete" }));
        await changed(await tab.request("/api/account"));
        // Loaded again, the page shows the admin's own account and acts on it.
        expect((await tab.load()).viewAs).toBeUndefined();
        expect(await tab.human()).toBe("Admin");
      }
      expect(await t.accounts.readTenant(adminAccount.accountId)).not.toBeNull();
      expect(await (await adminAccount.session()).human()).toBe("Admin");
    } finally { await t.close(); }
  });

  it("changes a session's view in one serialized step on each server (review 2, P2)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const adminAccount = await t.account("Admin", "tracked");
      const [ada, bea, cy] = [await t.account("Ada", "tracked"), await t.account("Bea", "tracked"), await t.account("Cy", "tracked")];
      const second = t.another();
      // Two tabs of one session on two servers with one database. Both show the admin's own account.
      const one = await adminAccount.session();
      const two = await one.tab(second);
      expect(two.state).toBe(one.state);

      // Two starts at once, with no grant row yet: one wins; the other is told that the view changed.
      const [a, b] = await Promise.all([
        one.request(VIEW_AS, "POST", { account: ada.accountId }), two.request(VIEW_AS, "POST", { account: bea.accountId })]);
      expect([a.status, b.status].sort()).toEqual([200, 409]);
      const first = (await t.accounts.viewGrants.live(one.id))!;
      expect(await (a.status === 409 ? a : b).json()).toMatchObject({ code: "view_changed", viewAs: first.target });
      const [winner, loser] = a.status === 200 ? [one, two] : [two, one];
      expect(first.target).toBe(a.status === 200 ? ada.accountId : bea.accountId);

      // The other tab still shows the admin's own account: its Change and its Return change nothing.
      expect((await loser.request(VIEW_AS, "POST", { account: cy.accountId })).status).toBe(409);
      expect((await loser.request(VIEW_AS, "DELETE", {})).status).toBe(409);
      expect((await t.accounts.viewGrants.live(one.id))?.id).toBe(first.id);

      // A tab of the first view, then a switch in another tab: the old tab's Return and Change are stale.
      const behind = await winner.tab(winner === one ? second : t.app);
      expect(behind.state).toBe(winner.state);
      expect((await winner.request(VIEW_AS, "POST", { account: cy.accountId })).status).toBe(200);
      const switched = (await t.accounts.viewGrants.live(one.id))!;
      expect(switched.target).toBe(cy.accountId);
      expect((await behind.request(VIEW_AS, "DELETE", {})).status).toBe(409);
      expect((await behind.request(VIEW_AS, "POST", { account: ada.accountId })).status).toBe(409);
      expect((await t.accounts.viewGrants.live(one.id))?.id).toBe(switched.id);

      // Two changes at once that replace a grant: again one wins.
      const twin = await winner.tab(winner === one ? second : t.app);
      const [c, d] = await Promise.all([
        winner.request(VIEW_AS, "POST", { account: ada.accountId }), twin.request(VIEW_AS, "DELETE", {})]);
      expect([c.status, d.status].sort()).toEqual([200, 409]);
      const live = await t.accounts.viewGrants.live(one.id);
      expect(live?.target ?? null).toBe(c.status === 200 ? ada.accountId : null);
      expect(await t.sql.query("SELECT 1 FROM view_grants WHERE session_id = $1 AND revoked_at IS NULL", [one.id]))
        .toHaveLength(live ? 1 : 0);
    } finally { await t.close(); }
  });

  it("refuses a cross-site start or end of a view", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      const ada = await t.account("Ada", "tracked");
      for (const headers of [{ origin: "https://other.example.com" }, { "content-type": "text/plain" }] as Record<string, string>[]) {
        expect((await admin.request(VIEW_AS, "POST", { account: ada.accountId }, headers)).status).toBe(403);
      }
      expect(await t.accounts.viewGrants.live(admin.id)).toBeNull();
      expect((await admin.request(VIEW_AS, "POST", { account: ada.accountId })).status).toBe(200);
      expect((await admin.request(VIEW_AS, "DELETE", {}, { origin: "https://other.example.com" })).status).toBe(403);
      expect((await t.accounts.viewGrants.live(admin.id))?.target).toBe(ada.accountId);
    } finally { await t.close(); }
  });

  it("answers the account of a view with its name and scoped workspaces only (review 2, P2)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      const ada = await t.account("Ada", "tracked");
      await t.accounts.attachOAuth(ada.accountId, { workspaceId: "private", linearOrgId: "private-id", name: "private workspace",
        team: "WG", teamLabels: false, credential: { kind: "oauth", key: "ada-private", refreshToken: "r", expiresAt: hour() } });
      await t.accounts.createToken(ada.accountId, "Private desk");
      const own = await (await ada.session()).json("/api/account");
      expect(own.tokens.map(({ name }: { name: string }) => name)).toEqual(["Private desk"]);

      await admin.request(VIEW_AS, "POST", { account: ada.accountId });
      const viewed = await admin.json("/api/account");
      expect(Object.keys(viewed).sort()).toEqual(["connections", "human", "view"]);
      expect(viewed).toMatchObject({ view: true, human: "Ada", connections: [{ workspace_id: "tracked" }] });
      expect(viewed.connections).toHaveLength(1);
      expect(JSON.stringify(viewed)).not.toContain("Private desk");
    } finally { await t.close(); }
  });

  it("takes one way to sign in: a coordinator token with a view or a page state is refused (review 2, P2)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await (await t.account("Admin", "tracked")).session();
      const ada = await t.account("Ada", "tracked");
      await t.accounts.attachOAuth(ada.accountId, { workspaceId: "private", linearOrgId: "private-id", name: "private workspace",
        team: "WG", teamLabels: false, credential: { kind: "oauth", key: "ada-private", refreshToken: "r", expiresAt: hour() } });
      const { token } = await t.accounts.createToken(ada.accountId, "Private desk");
      const authorization = "Bearer " + token;
      const used = () => t.sql.query("SELECT last_used_at FROM coordinator_tokens WHERE tenant_id = $1", [ada.accountId]);
      const before = await used();
      await admin.request(VIEW_AS, "POST", { account: ada.accountId });

      const paths = ["/api/status", "/api/projects/project/presence", "/api/projects/project/plan", "/api/projects/project/claims"];
      for (const path of paths) {
        // With the page state of the view, and with the cookie of the view only.
        for (const state of [{ "x-wg-view": admin.state! }, {}] as Record<string, string>[]) {
          const headers = { host, cookie: admin.cookie, authorization, "x-workspace": "private", ...state };
          const response = await t.app.request(path, { headers });
          expect(response.status).toBe(400);
          expect(JSON.stringify(await response.json())).not.toContain("private workspace");
        }
      }
      // A page state with a coordinator token, also without a view.
      const page = await ada.session();
      expect((await page.request("/api/status", "GET", undefined, { authorization })).status).toBe(400);
      expect(await used()).toEqual(before);

      // A coordinator alone reads as before, with all of its account's workspaces.
      const coordinator = await t.app.request("/api/status", { headers: { host, authorization } });
      expect(coordinator.status).toBe(200);
      expect((await coordinator.json()).workspaces.map(({ id }: { id: string }) => id).sort()).toEqual(["private", "tracked"]);
    } finally { await t.close(); }
  });

  it("chooses the sign-in mode once: an Authorization header never comes with a session cookie (review 3, P2)", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const adminAccount = await t.account("Admin", "tracked");
      const ada = await t.account("Ada", "tracked");
      const bea = await t.account("Bea", "tracked");
      const { token } = await t.accounts.createToken(ada.accountId, "Desk");
      const beaConnection = (await t.accounts.readTenant(bea.accountId))!.connections[0].id;
      const links = await t.accounts.shares.make([bea.accountId, beaConnection, "project"], "Project");
      const invitation = links!.created.collab!;
      const used = () => t.sql.query("SELECT last_used_at FROM coordinator_tokens WHERE tenant_id = $1", [ada.accountId]);
      const before = await used();

      // A cookie outside a view, and a cookie whose grant ended (Return), each with no page state.
      const own = await ada.session();
      const ended = await adminAccount.session();
      await ended.request(VIEW_AS, "POST", { account: ada.accountId });
      await ended.request(VIEW_AS, "DELETE", {});
      expect(await t.accounts.viewGrants.live(ended.id)).toBeNull();
      const expired = await adminAccount.session();
      await t.accounts.viewGrants.transition(expired.id, () => true,
        { admin: adminAccount.accountId, target: ada.accountId, expiresAt: new Date(Date.now() - 1000) });
      const writes: [string, string, object][] = [
        ["/api/account", "PATCH", { human: "Changed" }],
        ["/api/account/tokens", "POST", { name: "token" }],
        ["/api/join", "POST", { token: invitation, confirm: true }],
        ["/api/join", "POST", { token: invitation }],
      ];
      for (const browser of [own, ended, expired]) {
        for (const authorization of ["Bearer " + token, "Bearer not-a-token", "", "garbage"]) {
          for (const [path, method, data] of [...writes, ["/api/status", "GET", undefined] as const]) {
            const response = await t.app.request(path, { method, headers: {
              host, origin, cookie: browser.cookie, authorization, "content-type": "application/json",
            }, body: data && JSON.stringify(data) });
            expect(response.status, `${path} ${method} ${JSON.stringify(authorization)}`).toBe(400);
          }
        }
      }
      expect(await (await ada.session()).human()).toBe("Ada");
      expect(await (await adminAccount.session()).human()).toBe("Admin");
      expect(await t.accounts.shares.memberships(ada.accountId)).toEqual([]);
      expect(await t.accounts.shares.memberships(adminAccount.accountId)).toEqual([]);
      expect((await t.accounts.readTenant(ada.accountId))!.user).toBeTruthy();
      expect(await used()).toEqual(before);

      // A cookie-authenticated write without a page state is stale, Join included.
      own.state = undefined;
      for (const [path, method, data] of writes) expect((await own.request(path, method, data)).status).toBe(409);
      expect(await t.accounts.shares.memberships(ada.accountId)).toEqual([]);

      // A coordinator token alone works as before, and it is never a session: account routes ask for a sign-in.
      const coordinator = (path: string, method = "GET", data?: object) => t.app.request(path, { method, headers: {
        host, authorization: "Bearer " + token, "content-type": "application/json" }, body: data && JSON.stringify(data) });
      const status = await coordinator("/api/status");
      expect(status.status).toBe(200);
      expect((await status.json()).workspaces.map(({ id }: { id: string }) => id)).toEqual(["tracked"]);
      // Linear knows the project: the coordinator reads its claims as the owner.
      vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit) => {
        if (url.includes("datadoghq")) return new Response(null, { status: 202 });
        const { variables } = JSON.parse(String(init.body));
        return Response.json({ data: { project: variables.id === "project" ? { id: "project", name: "Example" } : null } });
      }));
      const claims = await coordinator("/api/projects/project/claims");
      expect(claims.status).toBe(200);
      expect(await claims.json()).toEqual({ role: "owner", claims: [] });
      expect([401, 403]).toContain((await coordinator("/api/account", "PATCH", { human: "Changed" })).status);
      expect([401, 403]).toContain((await coordinator("/api/join", "POST", { token: invitation, confirm: true })).status);
      expect(await t.accounts.shares.memberships(ada.accountId)).toEqual([]);
      expect(await (await ada.session()).human()).toBe("Ada");
    } finally { await t.close(); }
  });

  it("holds the second change of a session until the first one ends, also while the first one checks", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const adminAccount = await t.account("Admin", "tracked");
      const [ada, bea] = [await t.account("Ada", "tracked"), await t.account("Bea", "tracked")];
      const session = randomUUID();
      const grant = (target: string) => ({ admin: adminAccount.accountId, target, expiresAt: hour() });
      // The first change stops inside its check, with its grant not written yet, until the second change has had
      // time to reach its own check. With the lock, the second check sees the first grant; without it, both see none.
      let release!: () => void;
      const held = new Promise<void>((resolve) => { release = resolve; });
      let entered!: () => void;
      const inFirst = new Promise<void>((resolve) => { entered = resolve; });
      const seen: (string | null)[] = [];
      const first = t.accounts.viewGrants.transition(session, (live) => {
        entered();
        return held.then(() => live === null);
      }, grant(ada.accountId));
      await inFirst;
      const second = t.accounts.viewGrants.transition(session, (live) => { seen.push(live); return live === null; }, grant(bea.accountId));
      await new Promise((resolve) => setTimeout(resolve, 300));
      const during = [...seen];
      release();
      const [a, b] = await Promise.all([first, second]);
      // The second change waited at the lock while the first one was in its check.
      expect(during).toEqual([]);
      expect(a).toMatchObject({ target: ada.accountId });
      expect(b).toBe("changed");
      expect(seen).toEqual([(a as { id: string }).id]);
      expect(await t.sql.query("SELECT 1 FROM view_grants WHERE session_id = $1 AND revoked_at IS NULL", [session])).toHaveLength(1);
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
