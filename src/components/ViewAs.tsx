import { useEffect, useState } from "react";
import { viewAsApi } from "../api";
import { site } from "../lib/site";
import { announceView, openChangedView } from "../lib/viewsync";
import type { ViewAsAccount, ViewAsChoices } from "../lib/types";
import { Picker, type Option } from "./ui";

// Admin "view as" (README "View as another account"). The server decides who is an admin and who can be viewed;
// the page only shows the controls that the server's config allows.

/** The accounts of the tracked workspaces, as picker options grouped by workspace. */
export function viewAsOptions(choices: ViewAsChoices | null): Option[] {
  return (choices?.workspaces ?? []).flatMap((workspace) => workspace.accounts.map((account) => ({
    id: `${workspace.id}:${account.id}`, label: account.name, hint: account.email, group: workspace.name,
  })));
}

/**
 * The view starts or ends with a new load in each open tab: each page reads its config again. Each tab opens the
 * overview, or on the join screen its invitation again.
 */
const reload = ({ viewState }: { viewState: string }) => {
  announceView(viewState);
  openChangedView();
};

function ViewAsPicker({ children, align, onError }: { children: React.ReactNode; align?: "left" | "right"; onError: (message: string) => void }) {
  const [choices, setChoices] = useState<ViewAsChoices | null>(null);
  useEffect(() => {
    const control = new AbortController();
    viewAsApi.list(control.signal).then(setChoices, (error: Error) => {
      if (!control.signal.aborted) onError(error.message);
    });
    return () => control.abort();
  }, [onError]);
  const options = viewAsOptions(choices);
  const current = site.viewAs?.account;
  return <Picker align={align} wide label="View as" title="See the page as another account sees it. The view is read-only."
    disabled={!choices}
    options={options.length ? options : [{ id: "", label: choices ? "No account in a workspace with usage data" : "Loading accounts…", dim: true }]}
    value={options.filter(({ id }) => current && id.endsWith(":" + current)).map(({ id }) => id)}
    onChange={([id]) => {
      const account = id?.slice(id.indexOf(":") + 1);
      if (!account || account === current) return;
      viewAsApi.start(account).then(reload, (error: Error) => onError(error.message));
    }}>
    {children}
  </Picker>;
}

/** The bar control of an admin: pick an account to view. */
export function ViewAsControl() {
  const [error, setError] = useState<string | null>(null);
  if (!site.admin || site.viewAs) return null;
  return <>
    <ViewAsPicker align="right" onError={setError}>
      <span className="bar-view-as">View as</span><span className="caret">▾</span>
    </ViewAsPicker>
    {error && <span className="bar-view-as-error" role="alert">{error}</span>}
  </>;
}

/** The banner above each page while an admin views another account. */
export function ViewAsBanner({ viewAs }: { viewAs: ViewAsAccount }) {
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const stop = () => {
    setBusy(true);
    viewAsApi.stop().then(reload, (failure: Error) => { setBusy(false); setError(failure.message); });
  };
  return <div className="effort effort-warning view-as-banner" role="status">
    <span className="effort-mark">View as</span>
    <span className="effort-status">Viewing as <b>{viewAs.name}</b> <span className="view-as-email">{viewAs.email}</span>. Read-only.</span>
    {error && <span className="view-as-error" role="alert">{error}</span>}
    <ViewAsPicker onError={setError}><span>Change</span><span className="caret">▾</span></ViewAsPicker>
    <button type="button" className="view-as-return" disabled={busy} onClick={stop}>Return to yourself</button>
  </div>;
}
