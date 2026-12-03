// Admin "view as" (README "View as another account"): an admin of a hosted service reads the page as another account
// does. The admins are the emails in `ADMINS`.
//
// The signed-in account stays the principal. A view is a grant in the database (server/db/viewgrants.ts) that names
// the admin's session and the viewed account; start, switch, stop and sign-out revoke it. Each request checks again
// that the session is active, that the admin's account exists, that its current email is in `ADMINS`, and that the
// viewed account is still eligible. Any failure gives the admin's own page, never the viewed account's.
//
// Eligibility and scope: an account can be viewed when its sign-in workspace has usage data on
// (`WG_TELEMETRY_WORKSPACES`). Linear's OAuth sign-in verified that membership. The view reads only that workspace:
// not attached workspaces, which need no proof of membership, and not projects that others share with the account.
//
// The view is read-only: the server refuses each write, and its reads cannot write either. Its Linear keys never
// refresh, rotate or reject a stored credential; when a key no longer works, the read answers "unavailable".
import { createHmac, timingSafeEqual } from "node:crypto";
import type { Session } from "./auth.ts";
import type { createAccounts } from "./db/accounts.ts";
import type { ViewGrant } from "./db/viewgrants.ts";
import { LinearError } from "./linear.ts";
import type { UsageWorkspace } from "./telemetry.ts";
import type { Tenant } from "./tenants.ts";
import type { Workspace } from "./workspaces.ts";

export const VIEW_AS_PATH = "/api/admin/view-as";
/** The page state that a page shows (`pageStates`). A request that names another one is stale. */
export const VIEW_STATE_HEADER = "x-wg-view";
/** The scope of a page without a view: the signed-in account itself. */
export const SELF_VIEW = "self";

/**
 * The page state: an opaque value bound to the signed-in session and the scope that the page shows (`SELF_VIEW` or
 * the ID of a view grant). The server gives it with the page config, and a page sends it with each request. Only
 * the session and the scope decide it, not `ADMINS`: a page of another session, or of a view that ended, never
 * matches.
 */
export function pageStates(secret: string) {
  const make = (session: string, scope: string) =>
    createHmac("sha256", secret).update(`wg-page-state\0${session}\0${scope}`).digest("base64url");
  return {
    make,
    matches(sent: string | undefined, session: string, scope: string) {
      if (!sent) return false;
      const want = Buffer.from(make(session, scope));
      const got = Buffer.from(sent);
      return got.length === want.length && timingSafeEqual(got, want);
    },
  };
}

/** The admins of `ADMINS`: emails separated by commas, trimmed and in lowercase. Unset or empty: no admins. */
export function parseAdmins(value: string | undefined): Set<string> {
  return new Set((value ?? "").split(",").map((email) => email.trim().toLowerCase()).filter(Boolean));
}

export const isAdmin = (admins: ReadonlySet<string>, email: string | undefined) =>
  !!email && admins.has(email.trim().toLowerCase());

/** True when usage data covers the workspace. No usage data: no workspace is tracked. */
export type Tracks = (workspace: Partial<UsageWorkspace>) => boolean;

/** A read that the view cannot make without a write, such as a Linear key that needs a refresh. */
export class ViewUnavailable extends LinearError {
  constructor(what = "This data") {
    super(`${what} is unavailable in view mode.`, 409);
  }
}

type Accounts = ReturnType<typeof createAccounts>;

export interface ViewAsAccount { account: string; name: string; email: string }
export interface ViewAsWorkspace { id: string; name: string; accounts: { id: string; name: string; email: string }[] }

/** A live view: the grant, the viewed account, and the read-only tenant of its tracked sign-in workspace. */
export interface View { grant: ViewGrant; target: ViewAsAccount; tenant: Tenant }

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export interface ViewAsRules {
  admins: ReadonlySet<string>;
  tracks: Tracks;
  accounts: () => Promise<Accounts | null> | Accounts | null;
  tenant: (id: string) => Promise<Tenant | null> | Tenant | null;
  /** True only when the session is active now. It must throw, not answer true, when it cannot tell. */
  sessionActive: (session: Session) => Promise<boolean>;
  now: () => number;
}

export function viewAs(rules: ViewAsRules) {
  const store = async () => {
    const accounts = await rules.accounts();
    if (!accounts) throw new LinearError("Account service unavailable", 503);
    return accounts;
  };

  /** The signed-in admin: an active session of an existing account whose current email is in `ADMINS`. */
  async function admin(session: Session | null): Promise<{ account: string; session: Session } | null> {
    if (!session?.accountId || !isAdmin(rules.admins, session.email) || !UUID.test(session.accountId)) return null;
    if (!await rules.sessionActive(session)) return null;
    const account = await (await store()).readTenant(session.accountId);
    return account && isAdmin(rules.admins, account.user.email) ? { account: account.id, session } : null;
  }

  /** A workspace whose reads cannot write: its key never refreshes, and a refused key is not marked. */
  function readOnly(accounts: Accounts, tenant: string, workspace: Workspace): Workspace {
    const { connectionId } = workspace;
    let key: Promise<string> | undefined;
    const current = async () => {
      const credential = connectionId ? await accounts.readCredential(tenant, connectionId) : null;
      if (!credential || credential.kind !== "oauth" || credential.expiresAt.getTime() <= rules.now()) {
        throw new ViewUnavailable("This workspace's Linear data");
      }
      return credential.key;
    };
    return {
      ...workspace,
      ...(workspace.kind === "oauth" ? { oauthKey: (rejected?: string) => {
        if (rejected !== undefined) return Promise.reject(new ViewUnavailable("This workspace's Linear data"));
        return key ??= current();
      } } : { oauthKey: undefined }),
      rejectApiKey: workspace.kind === "api_key" ? () => Promise.reject(new ViewUnavailable("This workspace's Linear data")) : undefined,
    };
  }

  /** The viewed account and its read-only tenant, or null when the account may not be viewed by `self`. */
  async function target(account: unknown, self: string): Promise<{ target: ViewAsAccount; tenant: Tenant } | null> {
    if (typeof account !== "string" || !UUID.test(account) || account.toLowerCase() === self.toLowerCase()) return null;
    const accounts = await store();
    const [row, tenant] = await Promise.all([accounts.readTenant(account), rules.tenant(account)]);
    if (!row || !tenant) return null;
    // The sign-in workspace: the connection of the organization that Linear's sign-in verified.
    const workspaces = tenant.workspaces.filter((workspace) => !workspace.attached && !workspace.needsKey &&
      workspace.organizationId === row.user.linearOrgId && rules.tracks({ id: workspace.id, organization: workspace.organizationId }));
    if (!workspaces.length) return null;
    return {
      target: { account: row.id, name: row.user.name, email: row.user.email },
      tenant: { id: tenant.id, human: tenant.human, workspaces: workspaces.map((workspace) => readOnly(accounts, tenant.id, workspace)) },
    };
  }

  return {
    admin,
    target,

    /** The accounts that an admin can view, by tracked workspace. The admin's own account is not in the list. */
    async choices(self: string): Promise<ViewAsWorkspace[]> {
      const workspaces = new Map<string, ViewAsWorkspace>();
      for (const row of await (await store()).listMembers()) {
        if (row.id === self || !rules.tracks({ id: row.workspaceId, organization: row.linearOrgId })) continue;
        let entry = workspaces.get(row.linearOrgId);
        if (!entry) workspaces.set(row.linearOrgId, entry = { id: row.workspaceId, name: row.workspaceName, accounts: [] });
        if (!entry.accounts.some(({ id }) => id === row.id)) entry.accounts.push({ id: row.id, name: row.name, email: row.email });
      }
      return [...workspaces.values()];
    },

    /**
     * The live view of a session, or null. Null also when the session has a grant that no longer holds: the admin
     * left `ADMINS`, the admin's account is gone, or the viewed account is no longer eligible.
     */
    async live(session: Session | null): Promise<View | null> {
      if (!session?.accountId || !isAdmin(rules.admins, session.email)) return null;
      const grant = await (await store()).viewGrants.live(session.id);
      if (!grant) return null;
      const signedIn = await admin(session);
      if (!signedIn || signedIn.account !== grant.admin) return null;
      const viewed = await target(grant.target, signedIn.account);
      return viewed && { grant, ...viewed };
    },
  };
}
