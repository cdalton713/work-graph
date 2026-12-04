// The page state (server/admin.ts `pageStates`) binds a page to the signed-in session and to what it shows: the
// account itself or an admin's view (components/ViewAs.tsx). A view belongs to the session, so it changes in each open
// tab at once. A tab that changes it tells the others, and each tab opens the overview: the address of a page names a
// project of the old view, which the new view may not have. The server also refuses a request whose page state is out
// of date (`x-wg-view`), so a tab that missed the notice loads again at its next request.
import { site } from "./site.ts";

const CHANNEL = "wg-view-as";

let ready: Promise<unknown> = Promise.resolve();
/** Requests that must name the page state wait for `config`, the page config that holds it. */
export function waitForPage(config: Promise<unknown>) { ready = config.catch(() => undefined); }
export const pageReady = () => ready;

/** The header that names the page state (the session and the view of this page), for each API request. */
export const viewHeaders = (): Record<string, string> => site.viewState ? { "x-wg-view": site.viewState } : {};

let reloadPath: string | null = null;
/**
 * Where the page loads again when its view changes, in place of the current address. The join screen replaces
 * its address (`/?join`), so it names its invitation path here: a reload starts the join again, with fresh config
 * and preview.
 */
export function reloadAt(path: string) { reloadPath = path; }

/** The load that this page started: at its own address ("same"), or at the page of a changed view ("view"). */
let leaving: "same" | "view" | undefined;
/** Start a load once. The page of a changed view also replaces a reload at the old address, and never the reverse. */
function load(next: "same" | "view") {
  if (leaving === "view" || leaving === next) return;
  leaving = next;
  if (reloadPath) location.replace(reloadPath);
  else if (next === "view") location.assign("/");
  else location.reload();
}

/**
 * Load the page again at its address: a request found that the page state is out of date. The cause can be another
 * session of the same account, so the address stays.
 */
export const reloadForView = () => load("same");

/**
 * Open the page of a view that started, changed, or ended, in this tab or in another one: the overview, without the
 * project and the workspace of the old address. On the join screen: its invitation, so a join starts again with fresh
 * config and preview. The tab that changes the view also gets its own notice (`announceView`) and can get a refusal
 * of an old request: neither may put the old address back.
 */
export const openChangedView = () => load("view");

/** Tell the other tabs that the view is now `state`. */
export function announceView(state: string) {
  try {
    const channel = new BroadcastChannel(CHANNEL);
    channel.postMessage(state);
    channel.close();
  } catch { /* No BroadcastChannel: the other tabs load again at their next request. */ }
}

// Kept here, so the browser does not collect the channel while the page listens.
let listening: BroadcastChannel | undefined;

/** Open the changed view in this tab when a tab changes the view. */
export function watchView() {
  if (!site.viewState || listening) return;
  // Browser Back can show this page again as it was when it left: it must be able to load again.
  addEventListener("pageshow", (event) => { if (event.persisted) leaving = undefined; });
  try {
    listening = new BroadcastChannel(CHANNEL);
    listening.onmessage = (event) => {
      if (event.data !== site.viewState) openChangedView();
    };
  } catch { /* See announceView. */ }
}
