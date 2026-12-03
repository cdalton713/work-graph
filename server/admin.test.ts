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
    // Usage data goes nowhere, and no request reaches Linear.
    vi.stubGlobal("fetch", vi.fn(async (url: string) =>
      url.includes("datadoghq") ? new Response(null, { status: 202 }) : new Response(null, { status: 401 })));
    const app = createApp(rules, { ...options, linearAuth: auth, tenants, telemetryEnv: env });
    async function account(name: string, workspace: string) {
      const email = name.toLowerCase() + "@example.com";
      const accountId = await tenants.accounts.signIn({ linearUserId: name, linearOrgId: workspace + "-id", name, email }, {
        workspaceId: workspace, linearOrgId: workspace + "-id", name: workspace + " workspace", team: "WG", teamLabels: false,
        credential: { kind: "oauth", key: name + "-access", refreshToken: "refresh", expiresAt: new Date(Date.now() + 3600_000) },
      });
      await tenants.accounts.setHuman(accountId, name);
      const session = randomUUID();
      const packed = Buffer.from(JSON.stringify({ accountId, id: session, email: name.toUpperCase() + "@Example.com",
        exp: Math.floor(Date.now() / 1000) + 600 })).toString("base64url");
      let cookies = [(await serializeSigned("__Host-wg_session", packed, auth.secret, { secure: true, path: "/" })).split(";")[0]];
      const request = async (path: string, method = "GET", data?: object) => {
        const response = await app.request(path, { method, headers: {
          host, origin, cookie: cookies.join("; "), "content-type": "application/json",
        }, body: data && JSON.stringify(data) });
        // Keep the cookies that the server sets, as a browser does.
        for (const set of response.headers.getSetCookie()) {
          const [pair] = set.split(";");
          const named = pair.slice(0, pair.indexOf("="));
          cookies = [...cookies.filter((entry) => !entry.startsWith(named + "=")), ...(/max-age=0/i.test(set) ? [] : [pair])];
        }
        return response;
      };
      /** Send a view-as cookie that this server signed, as a forged request would. */
      const forge = async (target: string, forSession = session) => {
        const value = Buffer.from(JSON.stringify({ account: target, session: forSession })).toString("base64url");
        cookies = [...cookies.filter((entry) => !entry.startsWith("__Host-wg_view_as=")),
          (await serializeSigned("__Host-wg_view_as", value, auth.secret, { secure: true, path: "/" })).split(";")[0]];
      };
      return { accountId, request, forge };
    }
    const close = async () => { app.link.stop(); await tenants.close(); await sql.close(); };
    return { app, account, close };
  }

  it("lets an admin view an account of a tracked workspace, read-only, and return", async () => {
    const t = await setup({ ...tracking, ADMINS: " other@example.com, ADMIN@example.com " });
    try {
      const admin = await t.account("Admin", "tracked");
      const ada = await t.account("Ada", "tracked");
      const pat = await t.account("Pat", "untracked");

      const list = await admin.request(VIEW_AS);
      expect(list.status).toBe(200);
      expect(await list.json()).toEqual({ viewAs: null, workspaces: [
        { id: "tracked", name: "tracked workspace", accounts: [{ id: ada.accountId, name: "Ada", email: "ada@example.com" }] },
      ] });
      expect((await (await admin.request("/api/config")).json()).admin).toBe(true);

      const started = await admin.request(VIEW_AS, "POST", { account: ada.accountId });
      expect(started.status).toBe(200);
      const config = await (await admin.request("/api/config")).json();
      expect(config).toMatchObject({ admin: true, readOnly: true, telemetry: false, user: "ADMIN@Example.com",
        viewAs: { account: ada.accountId, name: "Ada", email: "ada@example.com" } });
      expect((await (await admin.request("/api/account")).json()).human).toBe("Ada");

      // Each write is refused, also one that the viewed account could make.
      const write = await admin.request("/api/account", "PATCH", { human: "Changed" });
      expect(write.status).toBe(403);
      expect((await admin.request("/api/account/tokens", "POST", { name: "token" })).status).toBe(403);
      expect((await (await ada.request("/api/account")).json()).human).toBe("Ada");

      expect((await admin.request(VIEW_AS, "DELETE", {})).status).toBe(200);
      expect((await (await admin.request("/api/account")).json()).human).toBe("Admin");
      expect((await admin.request("/api/account", "PATCH", { human: "Admin" })).status).toBe(200);

      // An account outside the tracked workspaces, the admin's own account, and an unknown ID are refused.
      for (const account of [pat.accountId, admin.accountId, randomUUID(), "not-an-id"]) {
        expect((await admin.request(VIEW_AS, "POST", { account })).status).toBe(404);
      }
      await admin.forge(pat.accountId);
      expect((await (await admin.request("/api/account")).json()).human).toBe("Admin");
    } finally { await t.close(); }
  });

  it("gives a non-admin only their own account, also with a signed view-as cookie", async () => {
    const t = await setup({ ...tracking, ADMINS: "admin@example.com" });
    try {
      const admin = await t.account("Admin", "tracked");
      const ada = await t.account("Ada", "tracked");
      expect((await ada.request(VIEW_AS)).status).toBe(403);
      expect((await ada.request(VIEW_AS, "POST", { account: admin.accountId })).status).toBe(403);
      await ada.forge(admin.accountId);
      expect((await (await ada.request("/api/account")).json()).human).toBe("Ada");
      const config = await (await ada.request("/api/config")).json();
      expect(config.viewAs).toBeUndefined();
      expect(config.admin).toBeUndefined();
      expect((await ada.request("/api/account", "PATCH", { human: "Ada" })).status).toBe(200);
      // A cookie of another session (an earlier sign-in) does not start the view for the admin either.
      await admin.forge(ada.accountId, randomUUID());
      expect((await (await admin.request("/api/account")).json()).human).toBe("Admin");
      await admin.forge(ada.accountId);
      expect((await (await admin.request("/api/account")).json()).human).toBe("Ada");
    } finally { await t.close(); }
  });

  it("offers no account when usage data is off, and no view-as without ADMINS", async () => {
    const off = await setup({ WG_TELEMETRY_WORKSPACES: "tracked", WG_SESSION_SECRET: auth.secret, ADMINS: "admin@example.com" });
    try {
      const admin = await off.account("Admin", "tracked");
      const ada = await off.account("Ada", "tracked");
      expect((await (await admin.request(VIEW_AS)).json()).workspaces).toEqual([]);
      expect((await admin.request(VIEW_AS, "POST", { account: ada.accountId })).status).toBe(404);
      await admin.forge(ada.accountId);
      expect((await (await admin.request("/api/account")).json()).human).toBe("Admin");
    } finally { await off.close(); }
    const none = await setup({ ...tracking, ADMINS: " " });
    try {
      const admin = await none.account("Admin", "tracked");
      const ada = await none.account("Ada", "tracked");
      expect((await admin.request(VIEW_AS)).status).toBe(404);
      await admin.forge(ada.accountId);
      expect((await (await admin.request("/api/account")).json()).human).toBe("Admin");
      expect((await (await admin.request("/api/config")).json()).admin).toBeUndefined();
    } finally { await none.close(); }
  });
});
