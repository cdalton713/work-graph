import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@xyflow/react/dist/style.css";
import "./styles.css";
import { watchStarterSession } from "./lib/starterHandoff";
import { App, ServiceApp } from "./App";
import { SignIn } from "./components/SignIn";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { Join } from "./components/Join";
import { ViewAsBanner } from "./components/ViewAs";
import { checkViewAddress, reloadAt, takeViewMark, waitForPage, watchView } from "./lib/viewsync";
import { type ReactNode, useEffect, useState } from "react";
import { configureSite, pageLink } from "./lib/site";
import { signInSettings } from "./lib/site";
import { pageLinkPath } from "./lib/link";
import { configureTelemetry } from "./lib/telemetry";
import type { BrowserSentryConfig } from "./lib/sentry";
import type { SiteConfig } from "./lib/types";

// The human's name and the default workspace come from the server's config before the first render.
// Without them (an old server), the page uses the defaults of contract.json.
// A page with a sign-in and no session shows only the sign-in screen: the API gives it nothing else.
const root = createRoot(document.getElementById("root")!);
type PageConfig = Partial<SiteConfig> & { sentry?: BrowserSentryConfig };

/**
 * The join page renders at once and shows the banner of a view when its config arrives. The page keeps its place in
 * the tree, so the banner does not start the join again.
 */
function JoinFrame({ config, children }: { config: Promise<PageConfig>; children: ReactNode }) {
  const [viewAs, setViewAs] = useState<PageConfig["viewAs"]>();
  useEffect(() => { void config.then((loaded) => setViewAs(loaded.viewAs)); }, [config]);
  return <div className={viewAs ? "view-as-frame" : "view-as-none"}>
    {viewAs && <ViewAsBanner viewAs={viewAs} />}
    <div className={viewAs ? "view-as-page" : "view-as-none"}>{children}</div>
  </div>;
}

/** An admin's view shows its banner above each page, the join page too. */
const withView = (config: PageConfig, page: ReactNode) => config.viewAs
  ? <div className="view-as-frame"><ViewAsBanner viewAs={config.viewAs} /><div className="view-as-page">{page}</div></div>
  : page;

function loadConfig(): Promise<PageConfig> {
  return fetch("/api/config")
    .then((response) => (response.ok ? response.json() : {}))
    .catch(() => ({}));
}

async function loadMonitoring(config: BrowserSentryConfig) {
  try {
    const { startSentry } = await import("./lib/sentry");
    return startSentry(config);
  } catch {
    // Monitoring is optional when the chunk or SDK fails.
    return undefined;
  }
}

// A load that the view sync started names the view that it expects (lib/viewsync.ts). The address never keeps it.
takeViewMark();
const joinPath = location.pathname.startsWith("/join/") ? location.pathname : null;
if (joinPath) {
  const returnedFromSignIn = new URLSearchParams(location.search).get("signed-in") === "1";
  history.replaceState(null, "", "/?join");
  // A change of account or view during the join loads the invitation again: a fresh preview before a confirm.
  reloadAt(joinPath);
  const config = loadConfig().then(config => {
    configureSite(config);
    watchView();
    return config;
  });
  waitForPage(config);
  root.render(<StrictMode><JoinFrame config={config}><Join path={joinPath} returnedFromSignIn={returnedFromSignIn} /></JoinFrame></StrictMode>);
  void config.then(config => {
    if (config.sentry?.dsn) return loadMonitoring(config.sentry);
  });
} else {
  void loadConfig()
    .then(config => {
      configureSite(config);
      if (!checkViewAddress()) return;
      watchView();
      if (config.auth) watchStarterSession(config.user ?? null, config.createProjects === true);
      configureTelemetry(config.telemetry === true && !!config.user);
      signInSettings.provider = config.signIn;
      pageLink.path = pageLinkPath(config);
      const signIn = !!config.auth && !config.user;
      // An admin's view of another account is read-only, but it is still the service page of that account.
      const service = config.signIn === "linear" && config.user && (!config.readOnly || config.viewAs);
      const app = signIn ? <SignIn /> : service ? <ServiceApp createProjects={config.createProjects} /> : <App createProjects={config.createProjects} />;
      const page = signIn ? app : withView(config, app);
      const monitoring = config.sentry?.dsn ? loadMonitoring(config.sentry) : undefined;
      root.render(<StrictMode>{monitoring
        ? <ErrorBoundary onError={(error, info) => { void monitoring.then(report => report?.(error, info)); }}>
            {page}
          </ErrorBoundary>
        : page}</StrictMode>);
    });
}
