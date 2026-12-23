import { Notices, useNoticeStartup } from "./components/Notices";
import { updateBadge } from "./lib/push";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { pageEvent } from "./lib/telemetry";
import { ApiError, accountApi, api, setOpenProject } from "./api";
import { Onboarding } from "./components/Onboarding";
import { AccountError, Settings, useAccountAction } from "./components/Settings";
import { firstStep } from "./lib/onboarding";
import { BarMenu, useCompactBar } from "./components/BarMenu";
import { ViewportReadout } from "./components/ViewportReadout";
import { ViewAsControl } from "./components/ViewAs";
import { Board } from "./components/Board";
import { EffortSheet } from "./components/EffortSheet";
import { CreateProject, StarterSetup } from "./components/CreateProject";
import { clearStarterHandoffs, readStarter, saveStarter, starterKey } from "./lib/starterHandoff";
import { Overview } from "./components/Overview";
import { HoldControl } from "./components/Hold";
import { AgentsControl } from "./components/Agents";
import { MemberAccess, Share } from "./components/Share";
import { ViewSwitch, type ProjectView } from "./components/ViewSwitch";
import { PullRefresh } from "./components/PullRefresh";
import { CopyButton, Hint, Lamp, LazyBoundary, LoadError, Picker, Sheet } from "./components/ui";
import { REVIEWED, boardOrder, buildGraph, flowEdges, isCanceled, parseStatus, projectGroups, reduceEdges, shapeKey, statusTiming, type GNode, type Signal, toggleReviewed } from "./lib/graph";
import { AUTONOMY_DEFAULT, AUTONOMY_HINTS, AUTONOMY_LEVELS, type AutonomyLevel } from "./lib/autonomy";
import { REVIEW_DEFAULT, REVIEW_HINTS, REVIEW_LEVELS, type ReviewEffort } from "./lib/review";
import { PLAN_REVIEW_HELP } from "./lib/planReview";
import { type HeldGraph, budgetWarnings, mergeDirectory, pollGraph, staleBanner, versionText } from "./lib/health";
import { agentsFresh, agentsWaiting, canCommandCoordinator, liveJob, presenceText } from "./lib/link";
import { type OverviewData, PROJECT_LAMP, movesWithAgents, movesWithAsks, readProjectStates, summaryKey } from "./lib/overview";
import { ownerWords } from "./lib/words";
import { configureSite, site, statusOrder } from "./lib/site";
import type { Layout } from "./lib/layout";
import type { Account, AccountConnection, ViewAccount, GraphData, Issue, IssuePatch, Project, ProjectList, ServerStatus } from "./lib/types";
import { statusViewLines } from "./lib/types";
import { isStandalone, syncAge, useHover, useNarrow } from "./lib/screen";
import { useLink } from "./useLink";
import { canReleaseClaim, claimMarks, matchesClaim, parseClaimFilter, type ClaimFilter, type ProjectClaims } from "./lib/claims";

const Canvas = lazy(() => import("./components/Canvas").then(({ Canvas }) => ({ default: Canvas })));
const Panel = lazy(() => import("./components/Panel").then(({ Panel }) => ({ default: Panel })));
const runLayout: typeof import("./lib/layout").layout = async (...args) =>
  (await import("./lib/layout")).layout(...args);

const POLL_MS = 15_000;
/** The overview loads a graph for each open project, so it polls less often than one graph. */
const OVERVIEW_MS = 60_000;

/** A change of the address by `useQuery`. Each user of the hook follows it, so the address is the one source of truth. */
const QUERY_EVENT = "wg-query";

function useQuery() {
  const read = () => new URLSearchParams(location.search);
  const [query, setQuery] = useState(read);
  useEffect(() => {
    const sync = () => setQuery(old => old.toString() === location.search.slice(1) ? old : read());
    addEventListener("popstate", sync);
    addEventListener(QUERY_EVENT, sync);
    return () => { removeEventListener("popstate", sync); removeEventListener(QUERY_EVENT, sync); };
  }, []);
  const set = useCallback((changes: Record<string, string | readonly string[] | null>, push: boolean | "issue" = false) => {
    const next = read();
    for (const [key, value] of Object.entries(changes)) {
      if (typeof value === "string") {
        next.set(key, value);
      } else {
        next.delete(key);
        for (const entry of value ?? []) next.append(key, entry);
      }
    }
    const state = push === "issue" ? { issuePanel: true } : push ? null : history.state;
    history[push ? "pushState" : "replaceState"](state, "", `?${next}`);
    setQuery(next);
    // The other users of the hook (the account screens around the project page) follow the new address.
    dispatchEvent(new Event(QUERY_EVENT));
  }, []);
  return [query, set] as const;
}

// The project parameter holds an ID or the name that wg ui passed.
export function projectFromQuery(directory: ProjectList | null, query: URLSearchParams) {
  const wanted = query.get("project") || null;
  const workspace = query.get("workspace") ?? site.defaultWorkspace;
  // An id is exact, so it comes first: a project whose name is the id of another one does not take its link.
  const here = directory?.projects.filter((p) => p.workspace === workspace) ?? [];
  const project = here.find((p) => p.id === wanted) ?? here.find((p) => p.name.toLowerCase() === wanted?.toLowerCase()) ?? null;
  const entry = directory?.workspaces.find((w) => w.id === workspace);
  const missing = directory && wanted && !project && !entry?.error ? `No project "${wanted}" in ${entry?.name ?? workspace}` : null;
  return { project, missing };
}

/** The address names a project that another account shared with this one (`workspace=shared:<membership>`). */
export const opensSharedProject = (query: URLSearchParams) =>
  !!query.get("project") && !!query.get("workspace")?.startsWith("shared:");

export function ServiceApp({ createProjects }: { createProjects?: boolean } = {}) {
  useNoticeStartup();
  const installed = isStandalone();
  const compactBar = useCompactBar();
  const [query, navigate] = useQuery();
  const [account, setAccount] = useState<Account | ViewAccount | null>(null);
  const { error, busy, run } = useAccountAction();
  const sequence = useRef(0);
  const refresh = useCallback(async () => {
    const request = ++sequence.current;
    const account = await accountApi.read();
    if (request === sequence.current) {
      configureSite({ human: account.human, defaultWorkspace: account.connections[0]?.workspace_id });
      setAccount(account);
    }
    return account;
  }, []);
  useEffect(() => { void run(async () => { await refresh(); }); }, [refresh]);
  // Settings and setup show only outside a view, where the account is the full one.
  const refreshFull = useCallback(async () => await refresh() as Account, [refresh]);
  const [guide, setGuide] = useState(false);
  // An admin's view has no Settings or setup guide: they change the account.
  const page = site.viewAs ? null : query.get("page");
  const route = (page: string | null) => navigate({ page }, true);
  // The end of the setup guide opens the shared project of the address, when there is one, and else the overview.
  const sharedOpen = opensSharedProject(query);
  const overview = () => { setGuide(false); navigate(sharedOpen ? { page: null } : { page: null, project: null, workspace: null }, true); };
  // Each workspace needs its own team first: without one, work-graph has no team to load projects from.
  // The account of a view has no settings (ViewAccount).
  const full = account && !("view" in account) ? account : null;
  // A shared project needs no team of the member's own: a join link opens it before the setup guide.
  const showGuide = !!full && !site.viewAs && (page === "setup" || !opensSharedProject(query) &&
    ((page !== "settings" && !full.onboarding.teams) || (!full.onboarding.skipped && (guide || !!firstStep(full.onboarding)))));
  useEffect(() => {
    if (full && !site.viewAs && firstStep(full.onboarding)) setGuide(true);
  }, [full]);
  const onAccountScreen = page === "settings" || showGuide;
  useEffect(() => {
    if (!installed || !onAccountScreen) return;
    const wake = () => { if (!document.hidden) void run(async () => { await refresh(); }); };
    document.addEventListener("visibilitychange", wake);
    return () => document.removeEventListener("visibilitychange", wake);
  }, [installed, onAccountScreen, refresh, run]);
  const signInWorkspace = account?.connections.find(({ attached }) => !attached)?.workspace_id;
  const accountView = page === "settings" ? "settings_viewed" : showGuide ? "onboarding_viewed" : null;
  const lastAccountView = useRef<typeof accountView>(null);
  useEffect(() => {
    if (!signInWorkspace || lastAccountView.current === accountView) return;
    lastAccountView.current = accountView;
    if (accountView) pageEvent(accountView, signInWorkspace);
  }, [accountView, signInWorkspace]);
  if (account && page !== "settings" && !showGuide) return <App service createProjects={createProjects} connections={account.connections} openSettings={site.viewAs ? undefined : () => route("settings")} overviewWorkspace={signInWorkspace} />;
  const signOut = <a className="bar-user" href="/auth/logout" onClick={() => clearStarterHandoffs(site.user)}>Sign out</a>;
  return <div className="app">
    <header className="bar account-bar">
      <span className="brand">work-graph</span><span className="station-fill" />
      {page === "settings" ?
        <button onClick={() => route(null)}>{showGuide ? "Setup guide" : installed && query.has("project") ? "Back to project" : "Overview"}</button> :
        <button onClick={() => route("settings")}>Settings</button>}
      <ViewAsControl />
      {installed && <button className="installed-refresh" type="button" aria-label="Refresh account"
        disabled={busy} onClick={() => void run(async () => { await refresh(); })}>Refresh</button>}
      {compactBar ? <BarMenu title="Account controls">{() => <>{site.push && <Notices />}{signOut}</>}</BarMenu> : signOut}
    </header>
    {installed && account && <AccountError error={error} />}
    {!full ? <main className="account-page"><div className="account-content">
      {error ? <><AccountError error={error} /><button disabled={busy} onClick={() => void run(async () => { await refresh(); })}>Retry</button></> :
        <p role="status">Loading your account…</p>}
    </div></main> : page === "settings" ?
      <Settings account={full} refresh={refreshFull} openGuide={() => route("setup")} /> :
      <Onboarding account={full} refresh={refreshFull} overview={overview} finishLabel={sharedOpen ? "Open shared project" : undefined} />}
  </div>;
}

type DirectoryProject = ProjectList["projects"][number];

/**
 * The server's answer for a project that the list of an owned workspace does not have: the project when Linear
 * confirms now that this account can read it, null when the answer is final (not found, or no access). Another
 * failure (network, rate limit, Linear down) is no answer: it throws, so the page asks again.
 */
export async function confirmUnlisted<T extends { id: string; workspace: string }>(read: () => Promise<T>, workspace: string, id: string): Promise<T | null> {
  try {
    const found = await read();
    return found.workspace === workspace && found.id === id ? found : null;
  } catch (error) {
    if (error instanceof ApiError && (error.status === 403 || error.status === 404)) return null;
    throw error;
  }
}

function includePending<T extends ProjectList>(list: T | null, pending: DirectoryProject | null) {
  if (!list || !pending || list.projects.some(p => p.workspace === pending.workspace && p.id === pending.id)) return list;
  return { ...list, projects: [...list.projects, pending] };
}

export function App({ createProjects, openSettings, overviewWorkspace = site.defaultWorkspace, service = false, connections }: {
  createProjects?: boolean; openSettings?: () => void; overviewWorkspace?: string; service?: boolean; connections?: AccountConnection[];
} = {}) {
  useNoticeStartup();
  const installed = isStandalone();
  const stage = useRef<HTMLElement>(null);
  const [query, setQuery] = useQuery();
  const overviewInitiatives = useMemo(() => query.getAll("initiative"), [query]);
  const overviewStates = useMemo(() => readProjectStates(query), [query]);
  const [directoryError, setDirectoryError] = useState<string | null>(null);
  const [directoryResponse, setDirectory] = useState<ProjectList | null>(null);
  const [data, setData] = useState<GraphData | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [syncedAt, setSyncedAt] = useState<Date | null>(null);
  const [busy, setBusy] = useState(false);
  const [closing, setClosing] = useState(false);
  const [closeError, setCloseError] = useState<string | null>(null);
  const [openOnly, setOpenOnly] = useState(false);
  const [allEdges, setAllEdges] = useState(false);
  const [map, setMap] = useState(() => localStorage.getItem("wg-map") !== "off");
  useEffect(() => localStorage.setItem("wg-map", map ? "on" : "off"), [map]);
  const narrow = useNarrow();
  const [board, setBoard] = useState(() => localStorage.getItem("wg-board") !== "off");
  const [view, setView] = useState<ProjectView>(() => localStorage.getItem("wg-project-view") === "graph" ? "graph" : "list");
  useEffect(() => localStorage.setItem("wg-project-view", view), [view]);
  useEffect(() => localStorage.setItem("wg-board", board ? "on" : "off"), [board]);
  const [statusFilter, setStatusFilter] = useState<Set<string>>(new Set());
  const [hoverId, setHoverId] = useState<string | null>(null);
  const [graphTrace, setGraphTrace] = useState<{ project: string; id: string } | null>(null);
  const [focus, setFocus] = useState<{ id: string; tick: number } | null>(null);
  const [placed, setPlaced] = useState<{ key: string; layout: Layout } | null>(null);
  const [layoutError, setLayoutError] = useState<{ key: string; message: string } | null>(null);
  const [layoutAttempt, setLayoutAttempt] = useState(0);
  const pending = useRef(0);
  // The version of the graph that the server sent last. An edit changes the graph on screen, so it clears this.
  // While the graph is stale, the page asks without the version: a fresh graph with the same version must replace it.
  const version = useRef<HeldGraph | null>(null);
  const generation = useRef(0);

  const [newProject, setNewProject] = useState<DirectoryProject | null>(null);
  const [setup, setSetup] = useState(false);
  const directory = useMemo(() => includePending(directoryResponse, newProject), [directoryResponse, newProject]);
  const selection = useMemo(() => projectFromQuery(directory, query), [directory, query]);
  const selectedWorkspace = query.get("workspace") ?? site.defaultWorkspace;
  const selectedProjectId = selection.project?.id ?? query.get("project");
  const selectedConnection = connections?.find(c => c.workspace_id === selectedWorkspace);
  const ownedWorkspace = directory?.workspaces.find(w => w.id === selectedWorkspace && !w.role);
  const keyForSetup = createProjects && !site.readOnly && site.user && ownedWorkspace && selectedProjectId &&
    (!connections || selectedConnection) ? starterKey(site.user, selectedConnection?.id ?? null, selectedWorkspace, selectedProjectId) : null;
  const starter = useMemo(() => keyForSetup && selectedProjectId ? readStarter(keyForSetup, selectedWorkspace, selectedProjectId) : null,
    [keyForSetup, selectedProjectId, selectedWorkspace, newProject]);

  // A saved handoff can locate a new project before the directory catches up. The list of an owned workspace also has
  // only the projects of its team: a project of the owner's in another team (the team changed after a share link
  // was made) opens by its id. Only the server can confirm that an unlisted project still exists for this owner.
  const unlistedId = !selection.project && ownedWorkspace ? starter?.project.id ?? (selection.missing ? query.get("project") : null) : null;
  // Each visit of an unlisted project needs its own confirmation: an answer of an earlier visit (before Overview and
  // browser Back) does not open the project, since the account can have lost access since then. Until the answer of this
  // visit, the project is not open, so the page loads no graph of it.
  const unlistedProject = unlistedId ? `${selectedWorkspace}\n${unlistedId}` : null;
  // A visit is the time that the address names the project; a poll of the list does not start a new one.
  const address = `${selectedWorkspace}\n${query.get("project") ?? ""}`;
  const [visit, setVisit] = useState({ address, count: 0 });
  if (visit.address !== address) setVisit({ address, count: visit.count + 1 });
  const unlisted = unlistedProject ? `${visit.count}\n${unlistedProject}` : null;
  const ownedName = ownedWorkspace?.name;
  const [confirmed, setConfirmed] = useState<{ key: string; project: DirectoryProject | null } | null>(null);
  // A failed confirmation is no answer: it is not saved, and the page asks again at the next poll or on focus.
  const [confirmAttempt, setConfirmAttempt] = useState(0);
  useEffect(() => {
    if (!unlisted || !unlistedId || ownedName === undefined) return;
    let live = true, timer: number | undefined;
    const retry = () => { if (live && !document.hidden) setConfirmAttempt(n => n + 1); };
    const stopRetry = () => {
      window.clearTimeout(timer);
      removeEventListener("focus", retry);
      document.removeEventListener("visibilitychange", retry);
    };
    confirmUnlisted(() => api.confirmProject(unlistedId, selectedWorkspace), selectedWorkspace, unlistedId).then(found => {
      if (live) setConfirmed({ key: unlisted, project: found && { ...found, workspace: selectedWorkspace, workspaceName: ownedName,
        status: "", statusType: starter ? "planned" : "" } });
    }, () => {
      if (!live) return;
      timer = window.setTimeout(retry, OVERVIEW_MS);
      addEventListener("focus", retry);
      document.addEventListener("visibilitychange", retry);
    });
    return () => { live = false; stopRetry(); };
  }, [unlisted, unlistedId, selectedWorkspace, ownedName, starter, confirmAttempt]);
  const project = selection.project ?? (unlisted && confirmed?.key === unlisted ? confirmed.project : null);
  // The page says that a project is missing only after the server's answer.
  const missing = project || (unlisted && confirmed?.key !== unlisted) ? null : selection.missing;

  const viewingProject = !!query.get("project");


  // The overview also gives the project picker the count of issues that wait on the human.
  const [overview, setOverview] = useState<OverviewData | null>(null);
  const [waiting, setWaiting] = useState<Awaited<ReturnType<typeof api.waiting>>["summaries"] | null>(null);
  const [overviewSyncedAt, setOverviewSyncedAt] = useState<Date | null>(null);
  const overviewList = useMemo(() => includePending(overview, newProject), [overview, newProject]);
  const [overviewBusy, setOverviewBusy] = useState(false);
  const [overviewTick, setOverviewTick] = useState(0);
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const clock = window.setInterval(() => setNow(Date.now()), 15_000);
    return () => window.clearInterval(clock);
  }, []);
  // The build and the Linear budget of the server, with the overview poll. A failed status changes nothing.
  const [status, setStatus] = useState<ServerStatus | null>(null);
  useEffect(() => {
    let live = true, running = false, statusRunning = false;
    const poll = async () => {
      if (running || document.hidden) return;
      if (installed) setNow(Date.now());
      running = true;
      setOverviewBusy(true);
      // Status has its own guard: a slow status answer must not come after a newer one.
      if (!statusRunning) {
        statusRunning = true;
        api.status().then((s) => live && setStatus(s)).catch(() => {}).finally(() => { statusRunning = false; });
      }
      let summaryReady = false;
      const directory = api.projects().then(list => {
        if (live && (viewingProject || !summaryReady)) {
          setDirectory(old => mergeDirectory(site.readOnly ? null : old, list));
          setDirectoryError(null);
        }
      }).catch(error => { if (live && viewingProject) setDirectoryError(error.message); });
      try {
        if (viewingProject) {
          const list = await api.waiting();
          if (!live) return;
          setWaiting(list.summaries);
        } else {
          const list = await api.overview();
          if (!live) return;
          summaryReady = true;
          setDirectory(old => mergeDirectory(site.readOnly ? null : old, { projects: list.projects, workspaces: list.workspaces }));
          setDirectoryError(null);
          setOverview(list);
          setWaiting(list.summaries);
          setNewProject(null);
          if (installed) setOverviewSyncedAt(new Date());
        }
        setNow(Date.now());
      } catch (error) {
        if (live) setDirectoryError((error as Error).message);
      } finally {
        await directory;
        running = false;
        if (live) setOverviewBusy(false);
      }
    };
    poll();
    const timer = setInterval(poll, OVERVIEW_MS);
    document.addEventListener("visibilitychange", poll);
    return () => { live = false; clearInterval(timer); document.removeEventListener("visibilitychange", poll); };
  }, [overviewTick, installed, viewingProject]);


  const load = useCallback(async (project: Project) => {
    if (pending.current) return; // A poll result older than an edit in flight would undo the edit on screen.
    const mine = ++generation.current;
    setNow(Date.now());
    setBusy(true);
    try {
      const scope = `${project.workspace}:${project.id}`;
      const { held, next } = await pollGraph(version.current, scope, (have) => api.graph(project.id, have, project.workspace));
      if (mine !== generation.current || pending.current) return;
      version.current = held;
      if (next) setData(next);
      setSyncedAt(new Date()); // also for an answer of "no change": the page is as new as this poll
      setError(null);
    } catch (e) {
      if (mine === generation.current) {
        if (site.readOnly || project.workspace?.startsWith("shared:")) {
          version.current = null;
          setData(null);
        }
        setError((e as Error).message);
      }
    } finally {
      if (mine === generation.current) setBusy(false);
    }
  }, []);

  // Each overview poll gives the directory new objects, so `project` gets a new identity with the same project.
  // The graph resets only when the open project is a different project: else each poll blanks the page.
  const openKey = project ? `${project.workspace}:${project.id}` : null;
  const lastView = useRef<string | null>(null);
  const workspace = project?.workspace ?? overviewWorkspace;
  const wantedProject = query.get("project");
  useEffect(() => {
    if (wantedProject && !openKey) return;
    const view = openKey ?? `overview:${workspace}`;
    if (lastView.current === view) return;
    lastView.current = view;
    pageEvent(openKey ? "project_viewed" : "overview_viewed", workspace);
  }, [openKey, workspace, wantedProject]);
  const currentProject = useRef(project);
  currentProject.current = project;
  useEffect(() => {
    setData(null);
    if (installed) setSyncedAt(null);
    version.current = null;
    setPlaced(null);
    const project = currentProject.current;
    if (!project) return;
    setStatusFilter(new Set()); // The statuses of one project are not the statuses of the next.
    void load(project);
    const timer = setInterval(() => !document.hidden && void load(project), POLL_MS);
    const wake = () => !document.hidden && void load(project);
    document.addEventListener("visibilitychange", wake);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", wake);
      generation.current++;
    };
  }, [openKey, load, installed]);

  // The link: the coordinator of this project (or of every project, on the overview), and a change on the
  // page or in Linear at once instead of at the next poll.
  useEffect(() => { setOpenProject(project?.id ?? null); }, [openKey]); // eslint-disable-line react-hooks/exhaustive-deps
  const linkRef = useMemo(() => (project ? { workspace: project.workspace ?? site.defaultWorkspace, id: project.id } : null), [openKey]); // eslint-disable-line react-hooks/exhaustive-deps
  const entry = directory?.workspaces.find(({ id }) => id === project?.workspace);
  const sharedRole = entry?.role;
  const sharedProject = service && data?.workspace === linkRef?.workspace && data?.project.id === linkRef?.id && !!data?.waitNames;
  const refreshClaims = useRef<() => void>(() => {});
  const [claimData, setClaimData] = useState<{ key: string; result: ProjectClaims } | null>(null);
  useEffect(() => {
    if (!sharedProject || !linkRef || !openKey) return;
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    let nextRequest = 0, running = false, queued = false;
    const refresh = () => {
      if (controller.signal.aborted) return;
      queued = true;
      if (running || timer !== undefined) return;
      const delay = nextRequest - performance.now();
      if (delay > 0) {
        timer = setTimeout(() => { timer = undefined; refresh(); }, Math.ceil(delay));
        return;
      }
      queued = false;
      running = true;
      nextRequest = performance.now() + 2000;
      void api.claims(linkRef.id, linkRef.workspace, controller.signal)
        .then((result) => {
          if (!controller.signal.aborted) setClaimData({ key: openKey, result });
        })
        .catch(() => {})
        .finally(() => { running = false; if (queued) refresh(); });
    };
    refreshClaims.current = refresh;
    refresh();
    // Renewals can extend a lease without a changed message. Poll while the page is visible.
    const poll = () => { if (!document.hidden) refresh(); };
    const interval = setInterval(poll, POLL_MS);
    document.addEventListener("visibilitychange", poll);
    return () => {
      controller.abort();
      clearTimeout(timer);
      clearInterval(interval);
      document.removeEventListener("visibilitychange", poll);
      refreshClaims.current = () => {};
      setClaimData(null);
    };
  }, [sharedProject, linkRef, openKey]);
  const link = useLink(sharedRole === "viewer" ? null : linkRef, () => {
    refreshClaims.current();
    if (project && !document.hidden) void load(project);
  });
  const claims = sharedProject && claimData?.key === openKey ? claimData?.result : undefined;
  const [showAllRunners, setShowAllRunners] = useState(false);
  useEffect(() => setShowAllRunners(false), [openKey]);
  const [filterChoice, setFilterChoice] = useState<{ key: string; value: ClaimFilter } | null>(null);
  const storedFilter = useMemo(() => {
    try { return openKey ? parseClaimFilter(localStorage.getItem(`wg:claims:${openKey}`)) : "all"; }
    catch { return "all"; }
  }, [openKey]);
  const marks = useMemo(() => claimMarks(claims?.claims ?? []), [claims]);
  const canFilterClaims = !!claims && (claims.claims.length ? claims.claims.some((claim) => claim.mine !== undefined) : claims.role !== undefined);
  const claimFilter = canFilterClaims && !showAllRunners ? (filterChoice?.key === openKey ? filterChoice!.value : storedFilter) : "all";
  const chooseClaimFilter = (value: ClaimFilter) => {
    if (!openKey) return;
    try { localStorage.setItem(`wg:claims:${openKey}`, value); } catch { /* The filter still works on this page. */ }
    setShowAllRunners(false);
    setFilterChoice({ key: openKey, value });
  };
  // A worker's question is a move of the human's: it counts in "Your move", the picker, and the badge.
  const yours = useMemo(() => {
    const visible = new Set(directory?.projects.map(summaryKey));
    return new Map((waiting ?? []).flatMap(summary => {
      const key = summaryKey(summary);
      if (!visible.has(key)) return [];
      const moves = movesWithAsks(summary.you, link.asksBy.get(key));
      return [[key, movesWithAgents(moves, link.agentsBy.get(key), now).length] as const];
    }));
  }, [waiting, directory, link.asksBy, link.agentsBy, now]);
  const waitingTotal = [...yours.values()].reduce((a, b) => a + b, 0);
  const badgeCount = waiting && directory ? waitingTotal : null;
  useEffect(() => {
    if (site.push && badgeCount !== null && !site.readOnly) updateBadge(badgeCount);
  }, [badgeCount]);
  const [sharedPresence, setSharedPresence] = useState<{ key: string; data: Awaited<ReturnType<typeof api.sharedPresence>> } | null>(null);
  useEffect(() => {
    if (sharedRole !== "collaborator" || link.connected || !linkRef || !openKey) return;
    let active = true;
    const poll = () => {
      if (document.hidden) return;
      void api.sharedPresence(linkRef.id, linkRef.workspace)
        .then((data) => { if (active) setSharedPresence({ key: openKey, data }); })
        .catch(() => { if (active) setSharedPresence(null); });
    };
    poll();
    const timer = window.setInterval(poll, POLL_MS);
    return () => { active = false; window.clearInterval(timer); };
  }, [sharedRole, link.connected, linkRef, openKey]);
  const projectPresence = !link.connected && sharedPresence?.key === openKey && sharedRole === "collaborator" ? sharedPresence.data : undefined;
  const asks = sharedRole === "viewer" ? [] : projectPresence?.asks ?? link.asks;
  const asked = useMemo(() => new Set(asks.flatMap((a) => (a.issue && (!a.accountName || a.accountName === site.human) ? [a.issue] : []))), [asks]);
  const presence = projectPresence ?? (linkRef ? link.presence.get(summaryKey(linkRef)) : undefined);
  const agents = linkRef ? link.agentsBy.get(summaryKey(linkRef)) : undefined;
  const atPrompt = useMemo(() => new Set(agentsWaiting(agents, now).flatMap((a) => a.issue ? [a.issue] : [])), [agents, now]);
  const viewer = site.readOnly || sharedRole === "viewer";
  const collaborator = sharedRole === "collaborator";
  const coordinator = useMemo(() => (linkRef ? presenceText(presence, now, agents, viewer) : null), [presence, linkRef, now, agents, viewer]);
  const stale = useMemo(() => (project ? staleBanner(data, now) : null), [project, data, now]);
  const budget = useMemo(() => budgetWarnings(status, now), [status, now]);
  // The project label `paused` is the record; an older coordinator report stands in until the list has it.
  const paused = project?.paused ?? !!presence?.coordinators[0]?.paused;
  const [commandNote, setCommandNote] = useState<string | null>(null);
  const command = useCallback(async (cmd: Parameters<typeof api.command>[1], done: string) => {
    if (!project) return;
    try {
      const result = await api.command(project.id, cmd, project.workspace);
      if (cmd.name === "pause" || cmd.name === "resume") {
        const target = project, on = cmd.name === "pause";
        // Resume also ends a hold (server/app.ts).
        setDirectory((list) => list && { ...list, projects: list.projects.map((p) => {
          if (p.id !== target.id || p.workspace !== target.workspace) return p;
          if (on) return { ...p, paused: true };
          const { hold: _ended, ...rest } = p;
          return { ...rest, paused: false };
        }) });
      }
      setCommandNote(coordinator?.state === "listening" ? done : `${done} It waits in the queue (${result.queued}) until the next wg next.`);
      setTimeout(() => setCommandNote(null), 6000);
    } catch (e) {
      setError(`${cmd.name}: ${(e as Error).message}`);
    }
  }, [project, coordinator]);
  const canCommand = !viewer && (collaborator || canCommandCoordinator(viewer, coordinator));
  const commands = (detailed = false) => canCommand && (
    <div className="effort-commands">
      {commandNote && <span className="effort-note" role="status">{commandNote}</span>}
      <button type="button" className="ghost" onClick={() => void command({ name: "next" }, "wg next runs again.")}>Run wg next now</button>
      {!sharedRole && <button type="button" className="ghost" onClick={() => void command({ name: paused ? "resume" : "pause" }, paused ? "Resumed." : "Paused.")}>{paused ? "Resume" : "Pause"}</button>}
      {detailed && <p>Run wg next to read Linear and publish a new result.
        {!sharedRole && (paused ? " Resume to let the coordinator act again." : " Pause to hold coordinator actions until you resume.")}</p>}
    </div>
  );

  // The autonomy level is a label of the project. A change goes to Linear, then to the coordinator at once.
  const [autonomyBusy, setAutonomyBusy] = useState(false);
  const setAutonomy = async (level: AutonomyLevel) => {
    if (!project || autonomyBusy) return;
    const target = project;
    setAutonomyBusy(true);
    try {
      const result = await api.autonomy(target.id, level, target.workspace);
      setDirectory((list) => list && { ...list, projects: list.projects.map((p) => p.id === target.id && p.workspace === target.workspace ? { ...p, autonomy: level } : p) });
      setCommandNote(coordinator?.state === "listening" ? `Autonomy ${level}: the coordinator was told.`
        : `Autonomy ${level}. The coordinator gets it at its next wg next${result.queued ? ` (queue: ${result.queued})` : ""}.`);
      setTimeout(() => setCommandNote(null), 6000);
    } catch (e) {
      setError(`autonomy: ${(e as Error).message}`);
    } finally {
      setAutonomyBusy(false);
    }
  };
  const autonomy = project?.autonomy ?? AUTONOMY_DEFAULT;
  // The review effort is a label of the project too. A change goes to Linear, then wakes the coordinator.
  const [reviewBusy, setReviewBusy] = useState(false);
  const setReviewEffort = async (level: ReviewEffort) => {
    if (!project || reviewBusy) return;
    const target = project;
    setReviewBusy(true);
    try {
      const result = await api.reviewEffort(target.id, level, target.workspace);
      setDirectory((list) => list && { ...list, projects: list.projects.map((p) => p.id === target.id && p.workspace === target.workspace ? { ...p, review: level } : p) });
      setCommandNote(coordinator?.state === "listening" ? `Review effort ${level}: the coordinator was told.`
        : `Review effort ${level}. The coordinator gets it at its next wg next${result.queued ? ` (queue: ${result.queued})` : ""}.`);
      setTimeout(() => setCommandNote(null), 6000);
    } catch (e) {
      setError(`review effort: ${(e as Error).message}`);
    } finally {
      setReviewBusy(false);
    }
  };
  const review = project?.review ?? REVIEW_DEFAULT;
  const [planReviewBusy, setPlanReviewBusy] = useState(false);
  const togglePlanReview = async () => {
    if (!project || planReviewBusy) return;
    const target = project;
    setPlanReviewBusy(true);
    try {
      const { on } = await api.planReview(target.id, !target.planReview, target.workspace);
      setDirectory((list) => list && { ...list, projects: list.projects.map((p) =>
        p.id === target.id && p.workspace === target.workspace ? { ...p, planReview: on } : p) });
    } catch (error) {
      setError(`plan review: ${(error as Error).message}`);
    } finally {
      setPlanReviewBusy(false);
    }
  };

  const words = ownerWords();
  // Share with the viewer: the project label `shared` is the record. The link opens the project on the viewer of
  // its workspace (config `share_url`), which names the workspace with the same id. It has the id of the project,
  // not its name: two projects can have one name.
  const shareUrl = project ? directory?.workspaces.find((w) => w.id === project.workspace)?.shareUrl : undefined;
  const shareLink = project && shareUrl
    ? `${shareUrl}/?${new URLSearchParams({ workspace: project.workspace ?? site.defaultWorkspace, project: project.id })}` : null;
  const [shareBusy, setShareBusy] = useState(false);
  const [sharing, setSharing] = useState<string | null>(null);
  useEffect(() => { setSharing(null); }, [openKey]);
  const setShared = async (shared: boolean) => {
    if (!project || shareBusy) return;
    const target = project;
    setShareBusy(true);
    try {
      await api.share(target.id, shared, target.workspace);
      setDirectory((list) => list && { ...list, projects: list.projects.map((p) => p.id === target.id && p.workspace === target.workspace ? { ...p, shared } : p) });
    } catch (e) {
      setError(`share: ${(e as Error).message}`);
    } finally {
      setShareBusy(false);
    }
  };

  const closeProject = async () => {
    if (!project || closing || pending.current) return;
    const target = project;
    if (!window.confirm(`Close “${target.name}” in ${target.workspaceName}?\n\nThis marks every issue in this project Done, including canceled issues, and completes the project.`)) return;
    setClosing(true);
    setCloseError(null);
    pending.current++;
    generation.current++;
    version.current = null;
    setError(null);
    try {
      // The server answers only after Linear shows the project in a completed status: `status` is its name.
      const { status } = await api.closeProject(target.id, target.workspace);
      // Keep the current selection if the user changed projects during the request.
      setDirectory((list) => list && { ...list, projects: list.projects.map((p) => p.id === target.id && p.workspace === target.workspace
        ? { ...p, status, statusType: "completed" } : p) });
      setOverview(null);
      setOverviewTick((tick) => tick + 1);
    } catch (e) {
      setCloseError(`“${target.name}” was not closed: ${(e as Error).message}`);
    } finally {
      pending.current--;
      setClosing(false);
      setBusy(false);
      // Refresh even after a partial failure so completed issues are visible.
      const current = new URLSearchParams(location.search);
      if ((current.get("workspace") ?? site.defaultWorkspace) === target.workspace
        && [target.id, target.name.toLowerCase()].includes((current.get("project") ?? "").toLowerCase())) void load(target);
    }
  };

  const includeClaim = useCallback(({ card }: GNode) =>
    matchesClaim(card?.key ? marks.get(card.key) : undefined, claimFilter), [marks, claimFilter]);
  const graph = useMemo(() => (data ? buildGraph(data, { openOnly, include: includeClaim }) : null), [data, openOnly, includeClaim]);
  const full = useMemo(() => (data ? buildGraph(data) : null), [data]);
  const edges = useMemo(() => {
    const flow = graph ? flowEdges(graph) : [];
    return graph && !allEdges ? reduceEdges(graph, flow) : flow;
  }, [graph, allEdges]);
  const key = graph ? shapeKey(graph, edges) : "";
  useEffect(() => {
    if (!graph || !data) return;
    let live = true;
    setLayoutError(null);
    runLayout(graph.nodes, edges, data.milestones)
      .then((l) => live && setPlaced({ key, layout: l }))
      .catch((e) => live && setLayoutError({ key, message: e.message }));
    return () => { live = false; };
  }, [key, layoutAttempt]); // eslint-disable-line react-hooks/exhaustive-deps

  const selected = useMemo(() => {
    const wanted = query.get("issue");
    return full?.nodes.find((n) => n.issue.identifier === wanted) ?? null;
  }, [full, query]);
  const selectedClaim = selected?.card?.key ? marks.get(selected.card.key) : undefined;
  const lastNode = useRef<string | null>(null);
  const selectedId = selected && openKey ? `${openKey}:${selected.id}` : null;
  useEffect(() => {
    if (lastNode.current === selectedId) return;
    lastNode.current = selectedId;
    if (selectedId) pageEvent("node_opened", workspace);
  }, [selectedId, workspace]);
  const select = useCallback((id: string | null) => {
    // A click pins the node. The canvas then shows the pinned state, not the trace of the pointer,
    // until the pointer goes onto a node again.
    setHoverId(null);
    setGraphTrace(null);
    const issue = id ? full?.byId.get(id)?.issue.identifier ?? null : null;
    if (!issue && query.has("issue") && history.state?.issuePanel) {
      history.back();
    } else {
      setQuery({ issue }, issue && narrow && !query.has("issue") ? "issue" : false);
    }
  }, [full, narrow, query, setQuery]);

  const showView = (next: ProjectView) => {
    if (query.has("issue")) select(null);
    setView(next);
  };

  const showInGraph = () => {
    if (!selected || !openKey) return;
    if (!graph?.byId.has(selected.id)) {
      setOpenOnly(false);
      if (!includeClaim(selected)) setShowAllRunners(true);
    }
    showView("graph");
    setGraphTrace({ project: openKey, id: selected.id });
    setFocus({ id: selected.id, tick: Date.now() });
  };

  const onPatch = useCallback((id: string, patch: IssuePatch, optimistic: Partial<Issue>) => {
    let before: Issue | undefined;
    const swap = (issue: Issue) => setData((d) => d && d.workspace === project?.workspace && d.project.id === project?.id ? {
      ...d, issues: d.issues.map((i) => (i.id === id ? issue : i)),
    } : d);
    setData((d) => {
      before = d?.issues.find((i) => i.id === id);
      return d && { ...d, issues: d.issues.map((i) => (i.id === id ? { ...i, ...optimistic } : i)) };
    });
    pending.current++;
    generation.current++;
    version.current = null;
    return api.update(id, patch, project?.workspace).then((issue) => { swap(issue); return true; }, (e) => {
      if (before) swap(before);
      setError(`${before?.identifier ?? "Issue"} not saved: ${e.message}`);
      return false;
    }).finally(() => { pending.current--; });
  }, [project]);

  // The human marks a PR reviewed with the `reviewed` label (work-graph SKILL.md "Mark a PR reviewed").
  const reviewedLabel = (teamId: string) => data?.labels.find((l) => l.name === REVIEWED && (!l.teamId || l.teamId === teamId));
  const onReview = useCallback((id: string) => {
    const issue = data?.issues.find((i) => i.id === id), label = issue && reviewedLabel(issue.teamId);
    if (!issue || !label) return;
    const labels = toggleReviewed(issue.labels, label);
    void onPatch(id, { labelIds: labels.map((l) => l.id) }, { labels });
  }, [data, onPatch]); // eslint-disable-line react-hooks/exhaustive-deps
  const canReview = !!data?.labels.some((l) => l.name === REVIEWED);

  // Keep the phone canvas in place while an issue is open.
  const pick = useCallback((id: string) => {
    select(id);
    if (!narrow) setFocus({ id, tick: Date.now() });
  }, [narrow, select]);

  // The keys of a project page. `j` and `k` step through the issues in board order (Your move first).
  const hover = useHover();
  const compactBar = useCompactBar();
  const [keys, setKeys] = useState(false);
  const order = useMemo(() => (full ? boardOrder(full, asked, atPrompt).filter(includeClaim) : []), [full, asked, atPrompt, includeClaim]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const typing = e.target instanceof HTMLElement && e.target.closest("input, textarea, select, [contenteditable]");
      // An open picker or dialog takes its keys for itself.
      if (typing || document.querySelector(".picker-list, dialog[open]") || e.metaKey || e.ctrlKey || e.altKey) return;
      if (e.key === "Escape") {
        if (keys) setKeys(false);
        else if (query.get("issue")) select(null);
        return;
      }
      if (e.key === "?" && hover) { setKeys((on) => !on); return; }
      if (!full) return;
      const at = selected ? order.findIndex((n) => n.id === selected.id) : -1;
      if ((e.key === "j" || e.key === "k") && order.length) {
        e.preventDefault();
        const next = order[at < 0 ? 0 : (at + (e.key === "j" ? 1 : -1) + order.length) % order.length];
        select(next.id);
        if (!narrow) setFocus({ id: next.id, tick: Date.now() });
      } else if (e.key === "o" && selected) {
        window.open(selected.issue.url, "_blank", "noopener");
      } else if (e.key === "p" && selected?.issue.pullRequests[0]) {
        window.open(selected.issue.pullRequests[0].url, "_blank", "noopener");
      } else if (e.key === "b" && !narrow) {
        setBoard((on) => !on);
      }
    };
    addEventListener("keydown", onKey);
    return () => removeEventListener("keydown", onKey);
  }, [query, select, full, order, selected, keys, hover, narrow]);

  const counts = useMemo(() => {
    const tally = new Map<string, { n: number; signal: Signal }>();
    for (const n of full?.nodes ?? []) tally.set(n.status, { n: (tally.get(n.status)?.n ?? 0) + 1, signal: n.signal });
    const statuses = statusOrder({ ...site, waitNames: data?.waitNames });
    return [...tally].sort((a, b) => statuses.indexOf(a[0]) - statuses.indexOf(b[0]));
  }, [full, data?.waitNames]);
  const toggleStatus = useCallback((status: string) => setStatusFilter((now) => {
    const next = new Set(now);
    if (!next.delete(status)) next.add(status);
    return next;
  }), []);
  const effort = useMemo(() => parseStatus(data?.status?.content), [data?.status?.content]);
  const { metrics: metricsNote, lines: statusLines } = statusViewLines(effort?.lines);
  const hasCards = useMemo(() => full?.nodes.some((n) => n.card && !n.issue.external) ?? false, [full]);
  const timing = statusTiming(effort, hasCards, data?.status?.updatedAt ?? null, now);
  const ageLabel = timing?.state === "unknown" ? "changed" : timing?.state === "stale" ? "last ran" : "ran";
  const [effortOpen, setEffortOpen] = useState(false);
  useEffect(() => setEffortOpen(false), [openKey]);
  const coordinatorNeedsAttention = coordinator?.state === "needs";
  const coordinatorNotice = coordinatorNeedsAttention
    ? (paused ? "Coordinator paused and needs attention" : "Coordinator needs attention")
    : (paused ? "Coordinator paused" : null);
  const showEffort = !!(timing || coordinator || canCommand || paused);
  const effortWarning = timing?.state === "stale" || timing?.state === "never";
  const effortSummary = timing?.state === "never" ? "wg next has not published this effort" : effort?.status;
  const contractMismatch = effort?.contract != null && effort.contract !== import.meta.env.WG_CONTRACT_HASH;
  const effortNotices = <>
    {contractMismatch && (
      // A hash cannot tell which side is older: an old record and an old page look the same.
      <div className="effort effort-warning" role="status">
        wg next wrote this record with contract <span className="mono">{effort?.contract}</span>; this page has <span className="mono">{import.meta.env.WG_CONTRACT_HASH}</span>.
        Run wg next with the wg of this repository.
      </div>
    )}
    {sharedProject && presence?.coordinators.some((row) => row.connected) && (
      <div className="effort" aria-label="Connected coordinators">
        <span className="effort-mark">Coordinators</span>
        {presence.coordinators.filter((row) => row.connected).map((row) =>
          <span key={row.session} className="effort-age">{row.accountName ?? (!sharedRole ? site.human : entry?.owner)}</span>)}
      </div>
    )}
  </>;
  const listed = useMemo(() => projectGroups(directory?.projects ?? []), [directory]);
  const initiatives = useMemo(() => (directory?.projects ?? []).some((p) => p.initiative), [directory]);
  // One group per workspace and initiative, open projects first; the projects with no initiative come last in
  // their workspace. The lamp is the status; the text names it only when it is not In Progress.
  const projectOptions = useMemo(() => (directory?.workspaces ?? []).flatMap(({ id, name, role, owner }) => [...listed.open, ...listed.closed]
    .filter((p) => p.workspace === id)
    .map((p, at) => ({ p, at }))
    .sort((a, b) => Number(!a.p.initiative) - Number(!b.p.initiative) || (a.p.initiative ?? "").localeCompare(b.p.initiative ?? "") || a.at - b.at)
    .map(({ p }) => {
      const closed = p.statusType === "completed" || p.statusType === "canceled";
      const mine = yours.get(summaryKey(p)) ?? 0;
      const hint = [owner, mine ? `${mine} ${words.forOwner}` : "", p.statusType === "started" ? "" : p.status].filter(Boolean).join(" · ");
      return {
        id: `${p.workspace}:${p.id}`, label: p.name, dim: closed,
        group: role ? "Shared projects" : [directory && directory.workspaces.length > 1 ? name : "", p.initiative ?? (initiatives ? "No initiative" : "")].filter(Boolean).join(" · ") || undefined,
        hint: hint || undefined, lead: <Lamp signal={mine ? "stop" : PROJECT_LAMP[p.statusType] ?? "idle"} />,
      };
    })), [directory, listed, yours, initiatives]);
  const openProject = useCallback((p: Project, issue?: string) =>
    setQuery({ workspace: p.workspace ?? site.defaultWorkspace, project: p.id, issue: issue ?? null }, true), [setQuery]);
  const setupButton = (dismiss?: () => void) => project && starter && <button onClick={() => { dismiss?.(); setSetup(true); }}>Coordinator setup</button>;
  const home = () => setQuery({ workspace: null, project: null, issue: null }, true);

  const total = full?.nodes.length ?? 0;
  const done = full?.nodes.filter((n) => n.status === "Done").length ?? 0;
  // A canceled issue is not work that is left, so it is not in the total that "done" counts to.
  const planned = total - (full?.nodes.filter(isCanceled).length ?? 0);

  const nativeBarTitles = hover && !compactBar;
  const overviewHelp = `All projects: which ones wait ${words.onOwner}, and how far each one is.`;
  const autonomyHelp = `Autonomy level: what the coordinator may do without ${words.owner}.${project?.autonomy ? "" : " No label on the project: standard."} A change tells the coordinator at once.`;
  const reviewHelp = `Review effort: how much review each PR gets.${project?.review ? "" : " No label on the project: thorough."} A change tells the coordinator at once.`;
  const sharedHelp = "Each account that may sign in to the viewer can read this project there. It cannot change it.";
  const stopSharingHelp = "Remove this project from the viewer.";
  const shareHelp = "Show this project on the read-only viewer, for each account that may sign in there. The link to copy shows here then.";
  const viewerHelp = "This page changes nothing. The owner of the project changes it on their own page.";
  const boardHelp = "Show or hide the list of issues by the action they need. Press / to find an issue.";
  const syncHelp = `Refresh now. The graph also refreshes every 15 s.${syncedAt ? ` Last sync ${syncedAt.toLocaleTimeString()}.` : ""}`;
  const keysHelp = "Keyboard keys (?)";
  const signOutHelp = `Signed in as ${site.user}. Select to sign out.`;
  const closeHelp = "Mark every issue in this project Done and complete the project.";
  const activeProject = project && project.statusType !== "completed" && project.statusType !== "canceled";
  // The agents of the project: effort.agents in plan.json. The page sends a change to the coordinator, whose
  // wg next writes it and publishes it in the status document.
  const agentsControl = (dismiss?: () => void) => !sharedRole && !viewer && activeProject && project && (
    <AgentsControl current={effort?.agents ?? null} onDone={dismiss} onSave={async (agents) => {
      const target = project;
      const result = await api.agents(target.id, agents, target.workspace);
      setCommandNote(coordinator?.state === "listening" ? "Agents: the coordinator was told."
        : `Agents sent. The coordinator writes them at its next wg next${result.queued ? ` (queue: ${result.queued})` : ""}.`);
      setTimeout(() => setCommandNote(null), 6000);
    }} />
  );
  const holdControl = (dismiss?: () => void) => !sharedRole && !viewer && activeProject && project && (
    <HoldControl held={"hold" in project} hold={project.hold} now={now} onDone={dismiss}
      onHold={async (hold) => {
        const target = project;
        await api.hold(target.id, hold, target.workspace);
        const at = new Date().toISOString();
        setDirectory((list) => list && { ...list, projects: list.projects.map((p) => p.id === target.id && p.workspace === target.workspace
          ? { ...p, paused: true, hold: { ...hold, updateId: "", at, lastCheck: null } } : p) });
      }}
      onResume={async () => {
        const target = project;
        await api.command(target.id, { name: "resume" }, target.workspace);
        setDirectory((list) => list && { ...list, projects: list.projects.map((p) => {
          if (p.id !== target.id || p.workspace !== target.workspace) return p;
          const { hold: _ended, ...rest } = p;
          return { ...rest, paused: false };
        }) });
      }} />
  );
  const autonomyPicker = !sharedRole && activeProject && (
    <Picker wide value={[autonomy]} onChange={([level]) => void setAutonomy(level as AutonomyLevel)} disabled={autonomyBusy || viewer} title={nativeBarTitles ? autonomyHelp : undefined}
      options={AUTONOMY_LEVELS.map((level) => ({ id: level, label: level, hint: AUTONOMY_HINTS[level] }))}>
      <span className={`bar-autonomy auto-${autonomy}`}>{autonomyBusy ? "Autonomy…" : <>Autonomy <b>{autonomy}</b></>}</span><span className="caret">▾</span>
    </Picker>
  );
  const reviewPicker = !sharedRole && activeProject && (
    <Picker wide value={[review]} onChange={([level]) => void setReviewEffort(level as ReviewEffort)} disabled={reviewBusy || viewer} title={nativeBarTitles ? reviewHelp : undefined}
      options={REVIEW_LEVELS.map((level) => ({ id: level, label: level, hint: REVIEW_HINTS[level] }))}>
      <span className={`bar-review review-${review}`}>{reviewBusy ? "Review…" : <>Review <b>{review}</b></>}</span><span className="caret">▾</span>
    </Picker>
  );
  const planReviewOn = project?.planReview === true;
  const planReviewWaiting = planReviewOn &&
    !effort?.lines?.some(({ level, text }) => level === "note" && text === "plan-review @effort -: on");
  let planReviewState = planReviewOn ? "on" : "off";
  if (planReviewBusy) planReviewState = "…";
  else if (planReviewWaiting) planReviewState = "on, waiting for wg";
  const planReviewControl = !sharedRole && !viewer && activeProject && (
    <button type="button" className={`toggle bar-plan-review${planReviewOn ? " is-on" : ""}`}
      aria-pressed={planReviewOn} disabled={planReviewBusy}
      title={planReviewWaiting ? `Plan review ${planReviewState}. ${PLAN_REVIEW_HELP}` : PLAN_REVIEW_HELP}
      onClick={() => void togglePlanReview()}>
      Plan review <b>{planReviewState}</b>
    </button>
  );
  const shareControl = (dismiss?: () => void) => {
    if (viewer || sharedRole || !project) return null;
    if (service && openKey) return (
      <button type="button" className="ghost bar-share" onClick={() => {
        dismiss?.();
        setSharing(openKey);
        pageEvent("share_dialog_opened", project.workspace);
      }}>Share</button>
    );
    if (!shareLink) return null;
    if (project.shared) return (
      <span className="bar-share" title={nativeBarTitles ? sharedHelp : undefined}>
        <b>Shared</b><CopyButton text={shareLink} label="Copy the viewer link" />
        <button type="button" className="ghost" disabled={shareBusy} onClick={() => void setShared(false)} aria-label="Stop sharing" title={nativeBarTitles ? stopSharingHelp : undefined}>Stop</button>
      </span>
    );
    return <button type="button" className="ghost bar-share" disabled={shareBusy} onClick={() => void setShared(true)} title={nativeBarTitles ? shareHelp : undefined}>{shareBusy ? "Sharing…" : "Share"}</button>;
  };
  const boardControl = full && (
    <button type="button" className={`toggle toggle-board${board ? " is-on" : ""}`} aria-pressed={board} title={nativeBarTitles ? boardHelp : undefined}
      onClick={() => setBoard(!board)}>Board</button>
  );
  const viewPicker = full && (
    <Picker multi align="right" title={nativeBarTitles ? "View options" : undefined} value={[openOnly && "open", allEdges && "edges", map && "map"].filter(Boolean) as string[]}
      onChange={(ids) => { setOpenOnly(ids.includes("open")); setAllEdges(ids.includes("edges")); setMap(ids.includes("map")); }}
      options={[
        { id: "open", label: "Open issues only", hint: "hide done, canceled" },
        { id: "edges", label: "Every blocks edge", hint: "also implied ones" },
        { id: "map", label: "Small map" },
      ]}>
      <span className="bar-view">View{(openOnly || allEdges) && <i className="bar-view-dot" aria-label="filters on" />}</span><span className="caret">▾</span>
    </Picker>
  );
  const syncTime = syncedAt?.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  const serverVersion = versionText(status);
  const keysControl = hover && (
    <button type="button" className={`ghost bar-keys${keys ? " is-on" : ""}`} aria-pressed={keys} onClick={() => setKeys(!keys)} aria-label="Keyboard keys" title={nativeBarTitles ? keysHelp : undefined}>?</button>
  );
  const [noticeSettingsOpen, setNoticeSettingsOpen] = useState(false);
  const showNoticeSettings = openSettings ?? (() => setNoticeSettingsOpen(true));
  const settings = openSettings && <button type="button" className="ghost bar-settings" onClick={openSettings}>Settings</button>;
  const signOut = site.user && <a className="bar-user" href="/auth/logout" onClick={() => clearStarterHandoffs(site.user)} title={nativeBarTitles ? signOutHelp : undefined}>Sign out</a>;
  const refreshScreen = useCallback(() => {
    const current = currentProject.current;
    if (current) void load(current);
    setOverviewTick((tick) => tick + 1);
  }, [load]);
  const refreshLabel = project ? "Refresh project" : "Refresh overview";
  const closeControl = !viewer && !sharedRole && activeProject && (
    <button type="button" className="ghost bar-close" disabled={closing || busy} onClick={() => void closeProject()} title={nativeBarTitles ? closeHelp : undefined}>
      {closing ? "Closing…" : "Close project"}
    </button>
  );
  const projectLink = project && new URL(`?${new URLSearchParams({ workspace: project.workspace ?? site.defaultWorkspace, project: project.id })}`, location.href).href;

  return (
    <div className={service ? "app service-app" : "app"}>
      <header className="bar project-bar">
        <span className="brand">work-graph</span>
        {(project || missing) && (
          <button type="button" className="bar-home" onClick={home} title={nativeBarTitles ? overviewHelp : undefined}>
            <span className="bar-home-label">Overview</span><span className="bar-home-arrow" aria-hidden>←</span>
            {waitingTotal > 0 && <b className="bar-home-count mono" aria-label={`${waitingTotal} issues wait ${words.onOwner}`}>{waitingTotal}</b>}
          </button>
        )}
        <Picker value={project ? [`${project.workspace}:${project.id}`] : []} onChange={([id]) => {
          const selected = directory?.projects.find((p) => `${p.workspace}:${p.id}` === id);
          if (selected) openProject(selected);
        }} wide options={projectOptions}>
          <span className="bar-project">{project
            ? (narrow ? project.name : [project.workspaceName, project.initiative, project.name].filter(Boolean).join(" / "))
            : (directory ? "Open a project" : "Loading projects…")}</span><span className="caret">▾</span>
        </Picker>
        {!compactBar && <>
          {project && <CopyButton text={project.name} label="Copy the project name" />}
          {holdControl()}
          {agentsControl()}
          {autonomyPicker}
          {reviewPicker}
          {planReviewControl}
          {shareControl()}
          {setupButton()}
        </>}
        <span className="station-fill">
          {site.push && !service && !compactBar && <Hint text="Notices" infoLabel="About notices" className="bar-notice-hint">
            <button type="button" className="ghost bar-notice" aria-label="Notices" aria-haspopup="dialog"
              onClick={showNoticeSettings}><span aria-hidden>🔔︎</span></button>
          </Hint>}
        </span>
        {!narrow && viewer && <span className="bar-viewer" title={nativeBarTitles ? viewerHelp : undefined}>view only</span>}
        {!narrow && boardControl}
        {!narrow && viewPicker}
        {installed && !full && <button type="button" className="installed-refresh" aria-label={refreshLabel}
          onClick={refreshScreen} disabled={project ? busy : overviewBusy}>Refresh</button>}
        {full && (
          <button type="button" className="sync" onClick={refreshScreen} aria-label="Refresh project"
            title={nativeBarTitles ? syncHelp : undefined} aria-description={syncHelp}>
            <span className={`sync-dot${busy ? " is-busy" : ""}`} /><span className="sync-time">{syncTime ?? "…"}</span>
          </button>
        )}
        {compactBar ? (
          <BarMenu key={openKey} title={project ? "Project controls" : "More controls"}>{(dismiss) => <>
            {setupButton(dismiss)}
            {viewer && <p>{viewerHelp}</p>}
            {projectLink && <div className="bar-menu-row"><span>Project link</span><CopyButton text={projectLink} label="Copy the project link" secret /></div>}
            {project && <div className="bar-menu-row"><span>Copy the project name: {project.name}</span><CopyButton text={project.name} label="Copy the project name" /></div>}
            {!service && !viewer && !sharedRole && shareLink && <p>{project?.shared ? sharedHelp : shareHelp}</p>}
            {shareControl(dismiss)}
            {!service && !viewer && !sharedRole && project?.shared && shareLink && <>
              <p>Copy the viewer link: {shareLink}</p>
              <p>{stopSharingHelp}</p>
            </>}
            {holdControl(dismiss)}
            {agentsControl(dismiss)}
            {autonomyPicker && <div className="bar-menu-field">
              {autonomyPicker}
              <p>{autonomyHelp}</p>
            </div>}
            {reviewPicker && <div className="bar-menu-field">
              {reviewPicker}
              <p>{reviewHelp}</p>
            </div>}
            {planReviewControl && <div className="bar-menu-field">
              {planReviewControl}
              <p>{PLAN_REVIEW_HELP}</p>
            </div>}
            {narrow && viewPicker}
            {full && <>
              <p>{boardHelp}</p>
              <p>View options</p>
              <p>{syncHelp}</p>
            </>}
            {narrow && (project || missing) && <button type="button" onClick={() => { dismiss(); home(); }}>Overview</button>}
            {(project || missing) && <p>{overviewHelp}</p>}
            {serverVersion && <p>The build of the server: <span className="mono">{status?.version}</span></p>}
            {hover && <button type="button" className="ghost" onClick={() => { dismiss(); setKeys(!keys); }}>{keysHelp}</button>}
            {!hover && <p>{keysHelp}</p>}
            <ViewportReadout />
            {settings}
            <ViewAsControl />
            {site.user && <div className="bar-menu-row"><span>{signOutHelp}</span>{signOut}</div>}
            {closeControl && <div className="bar-menu-danger"><p>{closeHelp}</p>{closeControl}</div>}
            {site.push && <Notices openSettings={() => { dismiss(); showNoticeSettings(); }} />}
          </>}</BarMenu>
        ) : <>
          {serverVersion && <Hint className="bar-version mono" text={`The build of the server: ${status!.version}`}>{serverVersion}</Hint>}
          {keysControl}
          {settings}
          <ViewAsControl />
          {signOut}
          {closeControl}
        </>}
      </header>

      {noticeSettingsOpen && <Sheet open title="Notice settings" onClose={() => setNoticeSettingsOpen(false)}>
        <Notices account />
      </Sheet>}
      {sharing && sharing === openKey && project && <Share id={project.id}
        workspace={project.workspace} team={connections?.find(({ workspace_id }) => workspace_id === project.workspace)?.team}
        close={() => setSharing(null)} />}
      {service && collaborator && openKey && project && openSettings && <MemberAccess key={openKey}
        id={project.id} workspace={project.workspace} openSettings={openSettings} />}

      {narrow && effortNotices}
      {full && (
        <div className="rail-bar">
          <div className={`aspects${statusFilter.size ? " is-filtered" : ""}`} role="group" aria-label="Show only these statuses">
            {counts.map(([status, c]) => {
              const active = statusFilter.has(status);
              const help = active ? `Stop the filter on ${status}` : `Dim all but ${status}`;
              return <Hint key={status} className="aspect-hint" text={help} infoLabel={`About the ${status} filter`}>
                <button type="button" className={`aspect${active ? " is-on" : ""}`} aria-pressed={active}
                  aria-description={help} onClick={() => toggleStatus(status)}>
                  <Lamp signal={c.signal} />{status}<b className="mono">{c.n}</b>
                </button>
              </Hint>;
            })}
            {statusFilter.size > 0 && <button type="button" className="ghost" onClick={() => setStatusFilter(new Set())}>Show all</button>}
          </div>
          {canFilterClaims && <label className="claim-filter">
            Runner <select value={claimFilter} onChange={(event) => chooseClaimFilter(parseClaimFilter(event.target.value))}>
              <option value="all">All</option><option value="mine">Mine</option><option value="theirs">Theirs</option>
            </select>
          </label>}
          <div className="tally">
            <div className="tally-track">
              {counts.map(([status, c]) => (
                <span key={status} className="tally-segment" style={{ flexGrow: c.n }} tabIndex={0}
                  role="img" aria-label={`${status}: ${c.n} of ${total} issues`}>
                  <i className={`sig-bg-${c.signal}`} />
                  <span className="tally-tip" aria-hidden="true">{status} · {c.n}/{total}</span>
                </span>
              ))}
            </div>
            <span><b className="mono">{done}/{planned}</b> done</span>
          </div>
        </div>
      )}

      {!narrow && effortNotices}
      {showEffort && (
        <div className={`effort effort-row${effortWarning ? " effort-warning" : ""}`}>
          <button type="button" className="effort-trigger" aria-haspopup="dialog"
            onClick={() => setEffortOpen(true)}>
            <span className="effort-mark">wg next</span>
            <span className="effort-status">{effortSummary}</span>
            {narrow && coordinatorNotice && <span className="effort-coordinator-lamp" role="img" aria-label={coordinatorNotice}>
              <Lamp signal={coordinatorNeedsAttention ? "stop" : "idle"} />
            </span>}
          </button>
          {coordinator
            ? <span className={`effort-age effort-coordinator coord-${coordinator.state}`}>{coordinator.text}</span>
            : timing?.state === "listening" && <span className="effort-age effort-coordinator">listening</span>}
          {timing?.age && <span className="effort-age effort-timing">{ageLabel} {timing.age}</span>}
          {commands()}
        </div>
      )}
      {stale && <div className="effort effort-warning" role="status">
        <button type="button" className="effort-trigger" aria-haspopup="dialog"
          onClick={() => setEffortOpen(true)}>{stale.text}</button>
      </div>}
      {(showEffort || stale) && <EffortSheet open={effortOpen} onClose={() => setEffortOpen(false)}
        summary={effortSummary} lines={statusLines} age={timing?.age}
        changed={timing?.state === "unknown"}
        coordinator={coordinator?.text ?? (timing?.state === "listening" ? "coordinator listening" : undefined)}
        coordinatorDetail={coordinator?.title} coordinatorNotice={coordinatorNotice} staleDetail={stale?.title}>
        {metricsNote && <p aria-label="Effort metrics">{metricsNote.level} {metricsNote.text}</p>}
        {commands(true)}
      </EffortSheet>}
      {(closeError || error || directoryError) && <div className="error" role="alert"><span>{closeError || error || directoryError}</span><button type="button" className="ghost" onClick={() => { setError(null); setCloseError(null); setDirectoryError(null); }}>Dismiss</button></div>}

      {hover && keys && (
        <div className="keys" role="dialog" aria-label="Keyboard keys">
          <header><b>Keys</b><button type="button" className="ghost" onClick={() => setKeys(false)} aria-label="Close">✕</button></header>
          <dl>
            <dt><kbd>j</kbd> <kbd>k</kbd></dt><dd>Next or previous issue, in board order: {words.move} first</dd>
            <dt><kbd>o</kbd></dt><dd>Open the issue in Linear</dd>
            <dt><kbd>p</kbd></dt><dd>Open the PR of the issue in GitHub</dd>
            {!narrow && <><dt><kbd>b</kbd></dt><dd>Show or hide the board</dd></>}
            <dt><kbd>/</kbd></dt><dd>Find an issue (board) or a project (overview)</dd>
            {!project && <>
              <dt><kbd>↑</kbd> <kbd>↓</kbd></dt><dd>Move between inbox rows when the inbox has focus</dd>
              <dt><kbd>r</kbd> <kbd>↵</kbd></dt><dd>Open a reply in the inbox</dd>
            </>}
            <dt><kbd>Esc</kbd></dt><dd>{project ? "Close the issue" : "Close the inbox reply"}</dd>
            <dt><kbd>⌘</kbd> <kbd>↵</kbd></dt><dd>Send a comment or a reply</dd>
            <dt><kbd>⌥1</kbd>–<kbd>⌥4</kbd></dt><dd>Send a choice when its group has focus and the reply box is empty</dd>
          </dl>
          {!project && <p>Overview order is Stalled, Waits {words.onOwner}, Moving, then Not running.</p>}
        </div>
      )}

      {installed && <div className="installed-refresh-status">
        <div className="installed-sync-age">{syncAge(project ? syncedAt : overviewSyncedAt, now)}</div>
        <PullRefresh stage={stage} onRefresh={refreshScreen} busy={project ? busy : overviewBusy} />
      </div>}
      {project && starter && setup && <StarterSetup handoff={starter.handoff} onClose={() => setSetup(false)} />}
      <main ref={stage} className={`stage${narrow ? ` project-view-${view}` : ""}`}>
        {!project && directory && (
          <Overview createAction={createProjects && !viewer && <CreateProject
            workspaces={directory.workspaces.filter(w => !w.role && (!connections ||
              connections.some(c => c.workspace_id === w.id && c.status === "ok" && c.team)))}
            onCreated={result => {
              const connection = connections?.find(c => c.workspace_id === result.workspace);
              if (site.user && (!connections || connection)) {
                saveStarter(starterKey(site.user, connection?.id ?? null, result.workspace, result.project.id), result);
              }
              setNewProject({ ...result.project, workspace: result.workspace, name: result.handoff.plan.effort.name,
                workspaceName: directory.workspaces.find(w => w.id === result.workspace)?.name ?? result.workspace,
                status: "", statusType: "planned" });
              setSetup(true);
              setQuery({ workspace: result.workspace, project: result.project.id, issue: null }, true);
            }} />} list={overviewList ?? directory} loading={overviewBusy} missing={missing} now={now} onOpen={openProject} readOnly={viewer} presence={link.presence} asks={link.asksBy} agents={link.agentsBy}
            managedPullRefresh={installed}
            budget={budget} states={overviewStates} onStates={(states) => setQuery({ state: states.join(",") || null }, true)}
            initiatives={overviewInitiatives} onInitiatives={(names) => setQuery({ initiative: names }, true)} />
        )}
        {project && !data && !error && <div className="blank">Loading {project.name}…</div>}
        {(board || narrow) && full && full.nodes.length > 0 && <Board graph={full} marks={marks} filter={claimFilter} now={now} selectedId={selected?.id ?? null} onPick={pick} onHover={setHoverId} onReview={canReview && !viewer ? onReview : undefined}
          asked={asked} atPrompt={atPrompt}
          live={new Map(link.progress.flatMap((p) => { const job = liveJob(p); return job && p.issue ? [[p.issue, job] as [string, string]] : []; }))} />}
        {graph && data && !graph.nodes.length && <div className="blank">{claimFilter !== "all" ? "No issues match this runner filter." : openOnly ? "No open issues. Turn off “Open issues only” under View to see all." : "This project has no issues."}</div>}
        {graph && layoutError?.key === key && (
          <div className="blank">
            <LoadError message={`Could not lay out the graph. ${layoutError.message}`} />
            <button type="button" onClick={() => setLayoutAttempt((attempt) => attempt + 1)}>Retry layout</button>
          </div>
        )}
        {graph && placed && layoutError?.key !== key && graph.nodes.length > 0 && (
          <LazyBoundary fallback={<div className="blank"><LoadError message="Could not load the graph." /></div>}>
          <Suspense fallback={<div className="blank">Loading graph…</div>}>
          <Canvas graph={graph} marks={marks} now={now} edges={edges} layout={placed.layout} selectedId={narrow ? (graphTrace?.project === openKey ? graphTrace.id : null) : selected?.id ?? null} hoverId={hoverId} statusFilter={statusFilter}
            focus={focus} showMap={map} onSelect={select} onHover={setHoverId} />
          </Suspense>
          </LazyBoundary>
        )}
        {selected && full && data && (
          <LazyBoundary fallback={
            <aside className="panel">
              <div className="panel-head">
                <LoadError message="Could not load the issue panel." />
                <button type="button" className="ghost" aria-label="Close panel" onClick={() => select(null)}>✕</button>
              </div>
            </aside>
          }>
          <Suspense fallback={
            <aside className="panel" aria-busy="true">
              <div className="panel-head">
                <span role="status">Loading issue…</span>
                <button type="button" className="ghost" aria-label="Close panel" onClick={() => select(null)}>✕</button>
              </div>
            </aside>
          }>
          <Panel node={selected} claim={selectedClaim} onShowInGraph={narrow ? showInGraph : undefined}
            onRelease={!viewer && linkRef && canReleaseClaim(selectedClaim, claims?.role) ? async (node) => {
              await api.releaseClaim(linkRef.id, linkRef.workspace, node);
              refreshClaims.current();
            } : undefined} now={now} graph={full} data={data} asks={asks.filter((a) => a.issue === selected.issue.identifier)}
            progress={link.progress.find((p) => p.issue === selected.issue.identifier)}
            agent={agentsFresh(agents, now) ? agents.agents.find((a) => a.issue === selected.issue.identifier) : undefined}
            onDispatch={canCommand ? (key, issue) => command({ name: "dispatch", key, issue }, `Dispatch of ${issue} sent.`) : undefined} onPatch={onPatch} onClose={() => select(null)} onError={setError} onReview={canReview && !viewer ? onReview : undefined} readOnly={viewer} limitedEdits={collaborator}
            refresh={installed ? refreshScreen : undefined} refreshing={busy}
            onGo={pick} />
          </Suspense>
          </LazyBoundary>
        )}
        {narrow && full && <ViewSwitch view={view} onChange={showView} />}
      </main>
    </div>
  );
}
