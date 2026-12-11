import type { NoticeSettings } from "./lib/types";
import type { ProjectClaims } from "./lib/claims";
import type { Ask, Presence } from "./lib/link";
import type { AutonomyLevel } from "./lib/autonomy";
import type { AgentSettings } from "./lib/agents";
import type { ReviewEffort } from "./lib/review";
import type { HoldInput } from "./lib/hold";
import { pageEvent, type PageEvent } from "./lib/telemetry";
import { maxEncodedWorkspaceLength, maxOmittedWorkspaces, omitWorkspacesHeader, retryDeadline } from "./lib/retry-after";
import { site } from "./lib/site";
import { pageReady, refusedView, viewHeaders } from "./lib/viewsync";
import type { OverviewData } from "./lib/overview";
import type { ViewAccount, ViewAsAccount, ViewAsChoices } from "./lib/types";
import type { SetupTeam, SetupTeamInput, TeamSetupResult, TeamSetupState, StarterResult, Account, ListedTeam, Comment, GraphData, Project, Issue, IssuePatch, ProjectJoin, ProjectJoinPreview, ProjectList, ProjectShare, NewShareLink, ShareKind, ShareMember, LinearAccess, AccessGrant, ServerStatus } from "./lib/types";

/** The open project. A write names it (`x-project`), so the server can tell its coordinator at once. */
let openProject: string | null = null;
export const setOpenProject = (id: string | null) => { openProject = id; };

let reloading = false;

export const linearAccessRequired = "wg-linear-access-required";

type ErrorBody = { error?: string; status?: string; settingsUrl?: string; fallback?: string; team?: SetupTeam };

export class ApiError extends Error {
  readonly status: number;
  readonly body: ErrorBody;

  constructor(status: number, body: ErrorBody) {
    super(body.error ?? `HTTP ${status}`);
    this.status = status;
    this.body = body;
  }
}

function projectPath(id: string) {
  return `projects/${encodeURIComponent(id)}`;
}

function shareWrite<T>(path: string, workspace: string, method: string, body?: object) {
  return call<T>(path, { method, body: body && JSON.stringify(body) }, workspace);
}

export const shareApi = {
  async read(id: string, workspace: string, signal?: AbortSignal): Promise<ProjectShare> {
    try {
      return await call<ProjectShare>(`${projectPath(id)}/share`, { signal }, workspace);
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) {
        return { view: { exists: false }, collab: { exists: false }, members: [] };
      }
      throw error;
    }
  },
  make: (id: string, workspace: string, kind: ShareKind) =>
    shareWrite<NewShareLink>(`${projectPath(id)}/share/${kind}`, workspace, "POST"),
  rotate: (id: string, workspace: string, kind: ShareKind) =>
    shareWrite<{ url: string }>(`${projectPath(id)}/share/${kind}/rotate`, workspace, "POST"),
  revoke: (id: string, workspace: string, kind: ShareKind) =>
    shareWrite<null>(`${projectPath(id)}/share/${kind}`, workspace, "DELETE"),
  changeRole: (id: string, workspace: string, member: string, role: ShareMember["role"]) =>
    shareWrite<null>(`${projectPath(id)}/members/${member}`, workspace, "PATCH", { role }),
  remove: (id: string, workspace: string, member: string) =>
    shareWrite<null>(`${projectPath(id)}/members/${member}`, workspace, "DELETE"),
  async addAccess(id: string, workspace: string, member: string, invite: boolean) {
    try {
      return await shareWrite<AccessGrant>(`${projectPath(id)}/members/${member}/access`, workspace, "POST", { invite });
    } catch (error) {
      if (error instanceof ApiError) {
        if (error.status === 409 && error.body.status === "invite_required") return { status: "invite_required" } as const;
        if (error.status === 403 && error.body.settingsUrl) {
          return { status: "refused", reason: error.message, settingsUrl: error.body.settingsUrl } as const;
        }
      }
      throw error;
    }
  },
  access: (id: string, workspace: string, signal?: AbortSignal) =>
    call<LinearAccess>(`${projectPath(id)}/access`, { signal }, workspace),
  requestAccess: (id: string, workspace: string) =>
    shareWrite<null>(`${projectPath(id)}/access/request`, workspace, "POST"),
};

// Tabs on the same origin share read deadlines. A different account or workspace
// can still read while one credential is limited. Storage can be unavailable.
const deadlines = new Map<string, number>();
function readKey(workspace: string | null) {
  const scope = [site.user, site.readOnly, workspace];
  if (site.readOnly && !site.user) {
    const view = new URLSearchParams(location.search);
    scope.push(view.get("workspace") ?? site.defaultWorkspace, view.get("project"));
  }
  return "wg:linear-retry:" + JSON.stringify(scope);
}

function deadlineFor(key: string): number {
  let saved = 0;
  try { saved = Number(localStorage.getItem(key)) || 0; } catch {}
  return Math.max(saved, deadlines.get(key) ?? 0);
}

function holdReads(key: string, deadline: number) {
  const until = Math.max(deadline, deadlineFor(key));
  deadlines.set(key, until);
  try { localStorage.setItem(key, String(until)); } catch {}
}

function activeWorkspaceOmissions(now: number): string[] {
  const prefix = "wg:linear-retry:";
  const keys = new Set(deadlines.keys());
  try {
    for (let i = 0; i < localStorage.length; i++) {
      const key = localStorage.key(i);
      if (key?.startsWith(prefix)) keys.add(key);
    }
  } catch { /* Storage is optional. */ }
  const ids: string[] = [];
  for (const key of keys) {
    if (deadlineFor(key) <= now) continue;
    try {
      const id = JSON.parse(key.slice(prefix.length))[2];
      if (typeof id !== "string" || key !== readKey(id)) continue;
      const encoded = encodeURIComponent(id);
      if (encoded.length <= maxEncodedWorkspaceLength) ids.push(encoded);
      if (ids.length === maxOmittedWorkspaces) break;
    } catch { /* Endpoint-specific keys do not encode a workspace hold. */ }
  }
  return ids;
}

function retryMessage(deadline: number, reason = "Linear rate limit") {
  return `${reason}. Retry at ${new Date(deadline).toLocaleTimeString()}.`;
}

async function call<T>(path: string, init?: RequestInit, workspace = site.defaultWorkspace, event?: PageEvent, project = openProject, idempotencyKey?: string): Promise<T> {
  const headers: Record<string, string> = { "Content-Type": "application/json", "x-workspace": workspace, ...viewHeaders() };
  if (project && !(site.user && workspace.startsWith("shared:"))) headers["x-project"] = project;
  const method = init?.method?.toUpperCase() ?? "GET";
  if (method !== "GET" && method !== "HEAD") {
    // Keep the same headers if this request is retried.
    headers["Idempotency-Key"] = idempotencyKey ?? Array.from(crypto.getRandomValues(new Uint8Array(16)),
      (byte) => byte.toString(16).padStart(2, "0")).join("");
  }
  const directory = path === "overview?view=waiting" || path === "overview" || path === "projects";
  const graph = /^projects\/[^/]+\/graph(?:\?|$)/.test(path);
  const read = method === "GET" && (directory || graph);
  const key = readKey(directory ? null : workspace);
  const operation = key + ":" + (graph ? path.split("?")[0] : path);
  const now = Date.now();
  const held = Math.max(deadlineFor(key), deadlineFor(operation));
  if (read && held > now) throw new ApiError(429, { error: retryMessage(held) });
  if (read && directory) {
    const omitted = activeWorkspaceOmissions(now);
    if (omitted.length) headers[omitWorkspacesHeader] = omitted.join(",");
  }
  const response = await fetch(`/api/${path}`, { ...init, headers });
  const retry = response.headers?.get?.("Retry-After");
  if (read && (response.status === 429 || (response.ok && retry != null))) {
    const endpoint = response.headers?.get?.("X-RateLimit-Scope") === "endpoint";
    const now = Date.now();
    holdReads(endpoint ? operation : key, retryDeadline(retry ?? null, now));
    const global = response.headers?.get?.("X-RateLimit-Global-Retry-After");
    if (endpoint && global != null) holdReads(key, retryDeadline(global, now));
  }
  if (response.status === 204) return null as T; // the graph did not change
  const body = await response.json().catch(() => ({ error: `HTTP ${response.status}` }));
  // The session ended: load the page again, which shows the sign-in screen. One time, so a server fault makes no loop.
  if (response.status === 401 && body.login && !reloading) {
    reloading = true;
    location.reload();
  }
  // Another tab started or ended an admin's view: this page shows the old one.
  if (response.status === 409 && body.code === "view_changed") refusedView(body);
  if (!response.ok) {
    if (response.status === 403 && body.code === "needs_linear_access" && method !== "GET" && method !== "HEAD") {
      window.dispatchEvent(new CustomEvent(linearAccessRequired, { detail: workspace }));
    }
    if (read && response.status === 429) {
      const until = Math.max(deadlineFor(key), deadlineFor(operation));
      body.error = retryMessage(until, body.error);
    }
    throw new ApiError(response.status, body);
  }
  if (read && directory && Array.isArray(body.workspaces)) {
    const workspaces = (body as ProjectList).workspaces;
    for (const entry of workspaces) {
      const workspaceKey = readKey(entry.id);
      let until = deadlineFor(workspaceKey);
      if (entry.retryAfter !== undefined && until <= Date.now()) {
        until = Date.now() + entry.retryAfter * 1000;
        holdReads(workspaceKey, until);
      }
      if (until > Date.now() && entry.error) {
        entry.error = `${entry.name} is temporarily unavailable. ${retryMessage(until)}`;
      }
    }
    if (workspaces.length && workspaces.every(w => w.retryAfter !== undefined)) {
      holdReads(key, Math.min(...workspaces.map(w => deadlineFor(readKey(w.id)))));
    }
  }
  if (event) pageEvent(event, workspace);
  return body as T;
}

function accountWrite<T>(path: string, method: string, data?: object) {
  return call<T>(`account${path}`, { method, body: data && JSON.stringify(data) });
}

export function joinProject(token: string): Promise<ProjectJoinPreview | null>;
export function joinProject(token: string, confirm: true): Promise<ProjectJoin | null>;
export async function joinProject(token: string, confirm?: true): Promise<ProjectJoin | null> {
  // The join names the page state, which comes with the page config.
  await pageReady();
  const response = await fetch("/api/join", {
    method: "POST",
    headers: { "Content-Type": "application/json", ...viewHeaders() },
    body: JSON.stringify({ token, confirm }),
  });
  const body = await response.json().catch(() => ({}));
  if (response.status === 401 && body.login) return null;
  if (response.status === 409 && body.code === "view_changed") refusedView(body);
  if (!response.ok) throw new Error(body.error || "Could not join the project");
  return body;
}

async function viewAsCall<T>(method: string, data?: object, signal?: AbortSignal): Promise<T> {
  const response = await fetch("/api/admin/view-as", {
    method, signal, headers: { "Content-Type": "application/json", ...viewHeaders() }, body: data && JSON.stringify(data),
  });
  const body = await response.json().catch(() => ({}));
  // Another tab changed the view first: this page shows an old one.
  if (response.status === 409 && body.code === "view_changed") refusedView(body);
  if (!response.ok) throw new ApiError(response.status, body);
  return body as T;
}

/** An admin's view of another account: a grant of the session, which the server starts and ends. */
export const viewAsApi = {
  list: (signal?: AbortSignal) => viewAsCall<ViewAsChoices>("GET", undefined, signal),
  start: (account: string) => viewAsCall<{ viewAs: ViewAsAccount; viewState: string }>("POST", { account }),
  stop: () => viewAsCall<{ viewAs: null; viewState: string }>("DELETE", {}),
};

const setupPath = (id: string, key: string) => `/workspaces/${encodeURIComponent(id)}/teams/${encodeURIComponent(key)}/setup`;

export const accountApi = {
  teamSetup: (id: string, key: string, signal?: AbortSignal) =>
    call<TeamSetupState>("account" + setupPath(id, key), { signal }),
  applyTeamSetup: (id: string, key: string) => accountWrite<TeamSetupResult>(setupPath(id, key), "POST"),
  createTeam: (id: string, input: SetupTeamInput) =>
    accountWrite<SetupTeam>(`/workspaces/${encodeURIComponent(id)}/teams`, "POST", input),
  read: (signal?: AbortSignal) => call<Account | ViewAccount>("account", { signal }),
  saveName: (human: string) => accountWrite("", "PATCH", { human }),
  saveAgents: (agents: AgentSettings) => accountWrite<{ agents: AgentSettings }>("/agents", "PUT", { agents }),
  onboarding: (state: { name?: true; skipped?: boolean; step?: "workspaces" | "teams" | "setup"; complete?: true }) => accountWrite("/onboarding", "POST", state),
  attach: (key: string) => accountWrite("/workspaces", "POST", { key }),
  replace: (id: string, key: string) => accountWrite(`/workspaces/${id}/key`, "PUT", { key }),
  teams: async (id: string, signal?: AbortSignal) =>
    (await call<{ teams: ListedTeam[] }>(`account/workspaces/${id}/teams`, { signal })).teams,
  updateWorkspace: (id: string, settings: { team?: string; team_labels?: boolean; position?: number }) =>
    accountWrite(`/workspaces/${id}`, "PATCH", settings),
  removeWorkspace: (id: string) => accountWrite(`/workspaces/${id}`, "DELETE"),
  makeToken: (name: string) => accountWrite<{ token: string }>("/tokens", "POST", { name }),
  revokeToken: (id: string) => accountWrite(`/tokens/${id}`, "DELETE"),
  delete: () => accountWrite<{ message?: string }>("", "DELETE", { confirm: "delete" }),
};

export const api = {
  starterTeams: (workspace: string, signal: AbortSignal) =>
    call<{ teams: { key: string; name: string }[] }>("project-creation/teams", { signal }, workspace, undefined, null),
  async createProject(workspace: string, team: string, name: string, firstTask: string) {
    const bytes = new TextEncoder().encode(JSON.stringify([workspace, team, name, firstTask]));
    const hash = await crypto.subtle.digest("SHA-256", bytes);
    const key = Array.from(new Uint8Array(hash), byte => byte.toString(16).padStart(2, "0")).join("");
    return call<StarterResult>("projects", { method: "POST", body: JSON.stringify({ team, name, firstTask }) },
      workspace, undefined, null, key);
  },
  agentReply: (project: string, workspace: string, agent: string, body: string) =>
    call<{ id: string }>(`${projectPath(project)}/agents/${encodeURIComponent(agent)}/reply`,
      { method: "POST", body: JSON.stringify({ body }) }, workspace, undefined, project),
  closeProject: (projectId: string, workspace?: string) => call<{ completedIssues: number; status: string }>(`projects/${projectId}/close`, { method: "POST", body: JSON.stringify({ confirm: true }) }, workspace, "status_written"),
  projects: () => call<ProjectList>("projects"),
  /** The state of the server: its build and the Linear budget of each workspace. */
  status: () => call<ServerStatus>("status"),
  /** The projects, with a summary of each open one. */
  waiting: () => call<ProjectList & { summaries: Pick<OverviewData["summaries"][number], "id" | "workspace" | "you">[] }>("overview?view=waiting"),
  overview: () => call<OverviewData>("overview"),
  /** Linear confirms now that this account can read a project that the list of its workspace does not have. */
  confirmProject: (projectId: string, workspace: string) =>
    call<Pick<Project, "id" | "name" | "url"> & { workspace: string }>(`${projectPath(projectId)}/confirm`, undefined, workspace),
  /** The graph with its version, or null when the page already has version `have`. */
  graph: (projectId: string, have?: string, workspace?: string) => call<(GraphData & { version: string }) | null>(`projects/${projectId}/graph${have ? `?have=${have}` : ""}`, undefined, workspace),
  claims: (id: string, workspace: string, signal: AbortSignal) =>
    call<ProjectClaims>(`${projectPath(id)}/claims`, { signal, cache: "no-store" }, workspace),
  releaseClaim: (id: string, workspace: string, node: string) =>
    shareWrite<null>(`${projectPath(id)}/claims/${encodeURIComponent(node)}?force=1`, workspace, "DELETE"),
  sharedPresence: (id: string, workspace: string) => call<Presence & { asks?: Ask[] }>(`projects/${id}/presence`, undefined, workspace),
  /** A command for the coordinator of the project. */
  command: (projectId: string, command: { name: "next" | "dispatch" | "pause" | "resume"; key?: string; issue?: string }, workspace?: string) =>
    call<{ ok: boolean; queued: number }>(`projects/${projectId}/commands`, { method: "POST", body: JSON.stringify(command) }, workspace, "command_written"),
  /** Put the project on hold (src/lib/hold.ts). The Resume command ends the hold. */
  hold: (projectId: string, hold: HoldInput, workspace?: string) =>
    call<{ ok: boolean; queued: number }>(`projects/${projectId}/hold`, { method: "POST", body: JSON.stringify(hold) }, workspace, "command_written"),
  /** Set the autonomy level of the project; the coordinator gets it at once. */
  autonomy: (projectId: string, level: AutonomyLevel, workspace?: string) =>
    call<{ ok: boolean; level: AutonomyLevel; queued: number }>(`projects/${projectId}/autonomy`, { method: "POST", body: JSON.stringify({ level }) }, workspace),
  /** Send the agents of the project to its coordinator, which writes them in plan.json. */
  agents: (projectId: string, agents: AgentSettings, workspace?: string) =>
    call<{ ok: boolean; agents: AgentSettings; queued: number }>(`projects/${projectId}/agents`, { method: "POST", body: JSON.stringify({ agents }) }, workspace, "command_written"),
  /** Set the review effort of the project; the coordinator gets it at once. */
  reviewEffort: (projectId: string, level: ReviewEffort, workspace?: string) =>
    call<{ ok: boolean; level: ReviewEffort; queued: number }>(`projects/${projectId}/review-effort`, { method: "POST", body: JSON.stringify({ level }) }, workspace),
  planReview: (projectId: string, on: boolean, workspace?: string) =>
    call<{ ok: boolean; on: boolean; queued: number }>(`projects/${projectId}/plan-review`, { method: "POST", body: JSON.stringify({ on }) }, workspace),
  /** Share the project with the read-only viewer, or stop that (the project label `shared`). */
  share: (projectId: string, shared: boolean, workspace?: string) =>
    call<{ ok: boolean; shared: boolean }>(`projects/${projectId}/share`, { method: "POST", body: JSON.stringify({ shared }) }, workspace),
  /** The human's reply to a worker's question; the coordinator sends it to the worker. */
  reply: (projectId: string, askId: string, body: string, workspace?: string) => call<{ ok: boolean; recorded: boolean }>(`projects/${projectId}/asks/${encodeURIComponent(askId)}/reply`, { method: "POST", body: JSON.stringify({ body }) }, workspace, "answer_written"),
  update: (issueId: string, patch: IssuePatch, workspace?: string) => call<Issue>(`issues/${issueId}`, { method: "PATCH", body: JSON.stringify(patch) }, workspace, patch.stateId === undefined ? undefined : "status_written"),
  comments: (issueId: string, workspace?: string, projectId?: string) => call<Comment[]>(`issues/${issueId}/comments`, undefined, workspace, undefined, projectId),
  comment: (issueId: string, body: string, workspace?: string, projectId?: string) => call<Comment>(`issues/${issueId}/comments`, { method: "POST", body: JSON.stringify({ body }) }, workspace, "comment_written", projectId),
};

export const pushApi = {
  key: () => call<{ publicKey: string }>("push/key"),
  devices: () => call<{ devices: { id: string }[] }>("push/devices"),
  save: (sub: PushSubscriptionJSON) => call("push/devices", {
    method: "POST", body: JSON.stringify({ ...sub, label: "This device" }),
  }),
  remove: (id: string) => call("push/devices/" + id, { method: "DELETE" }),
  test: (id: string) => call("push/devices/" + id + "/test", { method: "POST" }),
  settings: () => call<NoticeSettings>("push/settings"),
  setSettings: (settings: NoticeSettings) =>
    call<NoticeSettings>("push/settings", { method: "PUT", body: JSON.stringify(settings) }),
};
