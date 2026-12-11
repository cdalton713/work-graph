import type { AgentSettings } from "./agents";
import type { AutonomyLevel } from "./autonomy";
import type { Hold } from "./hold";
import type { ReviewEffort } from "./review";

export type StateType = "triage" | "backlog" | "unstarted" | "started" | "completed" | "canceled" | "duplicate";
export interface State { id: string; name: string; type: StateType; color: string; position?: number }
export interface Person { id: string; name: string; avatarUrl: string | null }
export interface Label { id: string; name: string; color: string; group: string | null; teamId?: string | null }
export interface IssueRef { id: string; identifier: string; title: string; url: string; teamKey: string; state: State; inProject: boolean }
export interface Issue {
  id: string; identifier: string; title: string; description: string; priority: number; url: string;
  sortOrder: number; updatedAt: string; teamId: string; teamKey: string; state: State;
  assignee: Person | null; labels: Label[]; milestoneId: string | null;
  blocks: IssueRef[]; blockedBy: IssueRef[]; card: { id: string; body: string } | null;
  /** Not in the project; shown because a project issue has a blocks relation with it. Read-only. */
  external: boolean;
  /** Archived in Linear (wg archives settled issues on the Free plan). Read-only. */
  archived?: boolean;
  pullRequests: PullRequest[];
}
/** A GitHub pull request linked to the issue. `reviewUrl` is its page in Linear's code review, when Linear has it. */
export interface PullRequest { number: number; url: string; title: string; status: string; reviewUrl: string | null }
export interface Milestone { id: string; name: string; sortOrder: number; description: string | null }
export interface Team { key: string; states: State[]; members: Person[] }
export interface GraphData {
  workspace?: string;
  waitNames?: string[];
  project: { id: string; name: string; url: string };
  milestones: Milestone[]; issues: Issue[]; teams: Record<string, Team>; labels: Label[]; viewerId: string;
  /** The project document that `wg next` writes: its text, and when it was written. Null when the project has none. */
  status: { content: string; updatedAt: string } | null;
  /** The server could not refresh the graph from Linear: this is its last graph, at most 15 minutes old. */
  stale?: boolean;
  /** Why the refresh failed. Set only with `stale`. */
  error?: string;
  /** When the stale graph loaded from Linear (epoch ms). Set only with `stale`. */
  loadedAt?: number;
}
export interface Project {
  id: string; name: string; url: string; status: string; statusType: string; workspace?: string; workspaceName?: string;
  /** The child of the team's project label group `initiative` on the project (contract.json `project_labels`). */
  initiative?: string | null;
  /** The child of the project label group `autonomy` on the project; null: none, so the level is `standard`. */
  autonomy?: AutonomyLevel | null;
  /** The child of the project label group `review` on the project; null: none, so the review effort is `thorough`. */
  review?: ReviewEffort | null;
  planReview?: boolean;
  /** The project has the plain label `paused`: the coordinator holds each action until Resume. */
  paused?: boolean;
  /** The project has the plain label `shared`: the viewer shows it. */
  shared?: boolean;
  /** The project has the plain label `on-hold`: the hold details, or null when no hold update was found. */
  hold?: Hold | null;
}
export interface SharedWorkspaceInfo {
  owner: string;
  role: "viewer" | "collaborator";
  projectId: string;
}
export interface WorkspaceSummary extends Partial<SharedWorkspaceInfo> {
  id: string; name: string; error?: string; retryAfter?: number;
  /** The address of the read-only viewer of this workspace (config `share_url`). None: the page has no Share button. */
  shareUrl?: string;
}
export interface ProjectList {
  workspaces: WorkspaceSummary[];
  projects: (Project & { workspace: string; workspaceName: string })[];
}
export interface Comment {
  id: string; body: string; createdAt: string; author: string; parentId: string | null;
  /** Only in the answer to a new comment on an issue that waits on the human: false when the `answered` label failed. */
  answered?: boolean;
}
export interface IssuePatch {
  title?: string; description?: string; stateId?: string; priority?: number; assigneeId?: string | null; labelIds?: string[];
  /** With `description`: the text that the edit started from. The server refuses the save when Linear has another text now. */
  baseDescription?: string;
  /**
   * With `stateId`, for an `ops` or `decision` node that goes to a completed status: the evidence or
   * the answer. The server writes it as a comment before it moves the issue, and refuses the move without it.
   */
  note?: string;
}

export type Kind = "task" | "spike" | "decision" | "ops" | "merge-point" | "ship-point";
/** The data block that `wg load` and `wg run set` write in the node card comment. */
export interface Card {
  key?: string; kind?: Kind; phase?: string; lane?: string; role?: string;
  branch?: string; pr?: string; review?: string; state?: string; soak_until?: string;
  /** The gate at the merge point: `requested`, `clean`, or `accepted`. */
  merge_review?: string;
  /** The kind of the worker job that runs now: `dispatch`, `review`, `ci`, `threads`, or `restack`. */
  job?: string;
  /** The UTC start time of the current worker job. */
  started_at?: string;
  /** `yes` when `wg done` passed on the PR's current head. */
  code_done?: string;
  /** `yes` when the node is in the current wave. */
  wave?: string;
  /** What `wg next` last said about the node, for example `do ask-merge: #7` or `wait human: …`: one line for each thing said. */
  next?: string;
  graph_review_state?: string;
  readiness_review_state?: string;
}

/** `GET /api/config`: what the page needs before its first render, and what a deploy check compares. */
export type ShareKind = "view" | "collab";
/** A live link has its address, except a link made before the server kept its token. */
export type ShareLink = { exists: false } | { exists: true; createdAt: string; url?: string };
export type NewShareLink = { url: string } | { exists: true };
export type ShareMember = {
  id: string;
  name: string;
  email: string;
  role: "viewer" | "collaborator";
  joinedAt: string;
  accessRequestedAt: string | null;
};
export type ProjectShare = Record<ShareKind, ShareLink> & { members: ShareMember[] };
export type LinearAccess = { status: "ok" | "no_connection" | "no_team" | "not_member"; workspace: string; team: string; accessRequestedAt?: string | null };
export type AccessGrant = { status: "added" | "invited" | "already_member" | "invite_pending"; team: string };
/** Where a joined project opens: `/?workspace=<workspace>&project=<projectId>`. */
export type ProjectAddress = { workspace: string; projectId: string };
/** A join answer. The address is missing when the owner's workspace of the link is not on the page. */
export type ProjectJoin = { project: string; role: "viewer" | "collaborator" } & Partial<ProjectAddress>;
/** `member`: the account already owns the project or is a member of it. */
export type ProjectJoinPreview = { project: string; role: "viewer" | "collaborator"; owner: string;
  member?: { role: "owner" | "viewer" | "collaborator" } & ProjectAddress };

export interface StarterResult {
  workspace: string;
  project: { id: string; url: string };
  handoff: {
    plan: { effort: { name: string; workspace: string; team: string } };
    keymap: { collab?: { page: string } };
    command: string;
  };
}

export const noticeKinds = ["decision", "merge", "question", "wait"] as const;
export interface NoticeSettings {
  enabled: boolean;
  kinds: (typeof noticeKinds[number])[];
}

export interface SiteConfig {
  push?: boolean;
  createProjects?: boolean;
  telemetry?: boolean;
  human: string; defaultWorkspace: string;
  /** The first 12 hex characters of the SHA-256 of `skills/work-graph/contract.json`, as `wg` computes it. Null: the file is missing. */
  contract: string | null;
  /** The commit of the build (`WG_VERSION`), or `dev`. */
  version: string;
  /** The page hides edit controls for viewers. */
  readOnly: boolean;
  /** The current page role. Null when a sign-in is required. */
  role: "owner" | "viewer" | null;
  /** The same-origin WebSocket path, when this page can open the link. */
  link: string | null;
  /** The page has a sign-in. Then `user` is the email of the session, or null. */
  auth: boolean;
  signIn?: "linear";
  user: string | null;
  /** The signed-in account is an admin (`ADMINS`) and can view the page as another account. */
  admin?: boolean;
  /** The account that the admin views. The page is then read-only. */
  viewAs?: ViewAsAccount;
  /** For an admin: the view that this page shows ("self" or a grant ID). Each request names it in `x-wg-view`. */
  viewState?: string;
}
export interface ViewAsAccount { account: string; name: string; email: string }
/** `GET /api/admin/view-as`: the accounts that an admin can view, by tracked workspace. */
export interface ViewAsChoices {
  workspaces: { id: string; name: string; accounts: { id: string; name: string; email: string }[] }[];
  viewAs: ViewAsAccount | null;
  viewState: string;
}
export const METRICS_NOTE_PREFIX = "metrics @effort -: ";

export function statusViewLines(lines: { level: string; text: string }[] = []) {
  const metrics = lines.find(({ level, text }) => level === "note" && text.startsWith(METRICS_NOTE_PREFIX));
  return { metrics, lines: metrics ? lines.filter((line) => line !== metrics) : lines };
}

/** The counts of one link room. No message text. */
export interface RoomCounts { workspace: string; project: string; coordinators: number; pages: number; queued: number; asks: number }
/** `GET /api/status`: the state of the server. It holds no key, no issue text, and no message body. */
export interface ServerStatus {
  version: string; contract: string | null;
  /** The caller's display name, when the server reports it. */
  human?: string;
  /** Seconds since the server started. */
  uptime: number;
  /** For each workspace, the values of its last Linear response; null before the first response. Times are epoch ms. */
  workspaces: (WorkspaceSummary & { requestsRemaining: number | null; requestsLimit: number | null; requestsReset: number | null;
    complexityRemaining: number | null; complexityReset: number | null; at: number | null })[];
  /** How many project graphs the caches hold. */
  cache: number;
  rooms: RoomCounts[];
  linkStore?: "memory" | "redis";
  redisReady?: boolean | null;
}

export interface OnboardingState {
  name: boolean;
  workspaces: boolean;
  teams: boolean;
  token: boolean;
  connected: boolean;
  skipped: boolean;
}

export interface AccountConnection {
  id: string;
  workspace_id: string;
  name: string;
  kind: "oauth" | "api_key";
  /** Not the sign-in workspace. The owner connected it later; its projects stay private. */
  attached: boolean;
  status: "ok" | "needs_key";
  team: string;
  team_labels: boolean;
  position: number;
  owner_name: string;
  created_at: string;
}

export interface CoordinatorToken {
  id: string;
  name: string;
  createdAt: string;
  lastUsedAt: string | null;
}

export interface Account {
  human: string;
  pageUrl: string;
  connections: AccountConnection[];
  tokens: CoordinatorToken[];
  onboarding: OnboardingState;
  /** The account default of the coordinator and worker agents, for the `agents` object of the wg config. */
  agents?: AgentSettings;
  /** Linear OAuth can attach more workspaces. Off: only personal API keys attach. */
  oauthAttach?: boolean;
}

/** The account in an admin's view: its name and the workspaces of the view, no settings or tokens. */
export interface ViewAccount {
  view: true;
  human: string;
  connections: AccountConnection[];
}

export interface AccountTeam {
  key: string;
  name: string;
}

/** A team in a workspace's team list. `parent` is the parent team's key; null for a top-level team. */
export interface ListedTeam extends AccountTeam {
  parent?: string | null;
}

export interface SetupTeam extends AccountTeam {
  private: boolean;
  parent: AccountTeam | null;
}

export interface SetupTeamInput extends AccountTeam {
  private: boolean;
  parent?: string | null;
}

export interface SetupItem {
  name: string;
  state: "exists" | "missing" | "warn";
}

export interface TeamSetupState {
  suggestedProjectLabelScope?: "team" | "workspace";
  team: SetupTeam | null;
  plan: { privateTeams: boolean; subTeams: boolean };
  fallback: string;
  statuses: (SetupItem & { type: string; detail?: string })[];
  labels: (SetupItem & { scope: "team" | "workspace" | "project"; group?: string; detail?: string })[];
}

export interface TeamSetupResult {
  created: string[];
  warned: string[];
  state: TeamSetupState;
}
