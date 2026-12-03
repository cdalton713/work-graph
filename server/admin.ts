// Admin "view as" (README "View as another account"): an admin of a hosted service reads the page as another account
// does. The admins are the emails in `ADMINS`. Only an account that has a workspace with usage data on (a workspace
// in `WG_TELEMETRY_WORKSPACES`) can be viewed. The view is read-only: the server refuses each write while it is on.
import type { Context } from "hono";
import { deleteCookie, getSignedCookie, setSignedCookie } from "hono/cookie";
import { cookie, pack, SESSION_S, unpack, type Session, type ViewAs } from "./auth.ts";
import type { UsageWorkspace } from "./telemetry.ts";

export const VIEW_AS_COOKIE = "wg_view_as";
export const VIEW_AS_PATH = "/api/admin/view-as";

/** The admins of `ADMINS`: emails separated by commas, trimmed and in lowercase. Unset or empty: no admins. */
export function parseAdmins(value: string | undefined): Set<string> {
  return new Set((value ?? "").split(",").map((email) => email.trim().toLowerCase()).filter(Boolean));
}

export const isAdmin = (admins: ReadonlySet<string>, email: string | undefined) =>
  !!email && admins.has(email.trim().toLowerCase());

/** True when usage data covers the workspace. No usage data: no workspace is tracked. */
export type Tracks = (workspace: Partial<UsageWorkspace>) => boolean;

interface Member { id: string; name: string; email: string; workspaceId: string; linearOrgId: string; workspaceName: string }
interface Directory {
  listMembers(): Promise<Member[]>;
  readTenant(id: string): Promise<{ id: string; user: { name: string; email: string };
    connections: { workspaceId: string; linearOrgId: string }[] } | null>;
}

export interface ViewAsWorkspace { id: string; name: string; accounts: { id: string; name: string; email: string }[] }

/** The accounts that an admin can view, by tracked workspace. The admin's own account is not in the list. */
export async function viewAsChoices(directory: Directory, tracks: Tracks, self: string | undefined): Promise<ViewAsWorkspace[]> {
  const workspaces = new Map<string, ViewAsWorkspace>();
  for (const row of await directory.listMembers()) {
    if (row.id === self || !tracks({ id: row.workspaceId, organization: row.linearOrgId })) continue;
    let entry = workspaces.get(row.linearOrgId);
    if (!entry) workspaces.set(row.linearOrgId, entry = { id: row.workspaceId, name: row.workspaceName, accounts: [] });
    if (!entry.accounts.some(({ id }) => id === row.id)) entry.accounts.push({ id: row.id, name: row.name, email: row.email });
  }
  return [...workspaces.values()];
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** The account to view, or null: no such account, the admin's own account, or no tracked workspace. */
export async function viewAsTarget(directory: Directory, tracks: Tracks, account: unknown, self: string | undefined): Promise<ViewAs | null> {
  if (typeof account !== "string" || !UUID.test(account) || account.toLowerCase() === self?.toLowerCase()) return null;
  const found = await directory.readTenant(account);
  if (!found || !found.connections.some(({ workspaceId, linearOrgId }) => tracks({ id: workspaceId, organization: linearOrgId }))) return null;
  return { account: found.id, name: found.user.name, email: found.user.email };
}

export interface ViewAsRules {
  admins: ReadonlySet<string>;
  tracks: Tracks;
  /** The key that signs the cookies. */
  secret: string;
  directory: () => Promise<Directory | null> | Directory | null;
}

/**
 * The session to use for a request: the signed-in session, or, for an admin with a valid view-as cookie, the same
 * session with the viewed account. The cookie names the session that set it, so a new sign-in ends the view.
 * Each request checks again that the signed-in account is an admin and that the viewed account may be viewed.
 */
export async function viewAsSession(c: Context, session: Session | null, rules: ViewAsRules): Promise<Session | null> {
  if (!session || !session.accountId || !isAdmin(rules.admins, session.email)) return session;
  const value = unpack(await getSignedCookie(c, rules.secret, VIEW_AS_COOKIE, "host"));
  if (!value || value.session !== session.id) return session;
  const directory = await rules.directory();
  const target = directory && await viewAsTarget(directory, rules.tracks, value.account, session.accountId);
  return target ? { ...session, accountId: target.account, viewAs: { ...target, admin: session.accountId } } : session;
}

export const setViewAsCookie = (c: Context, rules: ViewAsRules, session: Session, account: string) =>
  setSignedCookie(c, VIEW_AS_COOKIE, pack({ account, session: session.id }), rules.secret, cookie(SESSION_S));

export const clearViewAsCookie = (c: Context) =>
  deleteCookie(c, VIEW_AS_COOKIE, { path: "/", secure: true, prefix: "host" });
