// The page state (server/admin.ts `pageStates`) binds a page to the signed-in session and to what it shows: the
// account itself or an admin's view (components/ViewAs.tsx). A view belongs to the session, so it changes in each open
// tab at once. A tab that changes it tells the others, and they load again. The server also refuses a request whose
// page state is out of date (`x-wg-view`), so a tab that missed the notice loads again at its next request.
import { site } from "./site.ts";

const CHANNEL = "wg-view-as";

let ready: Promise<unknown> = Promise.resolve();
/** Requests that must name the page state wait for `config`, the page config that holds it. */
export function waitForPage(config: Promise<unknown>) { ready = config.catch(() => undefined); }
export const pageReady = () => ready;

/** The header that names the page state (the session and the view of this page), for each API request. */
export const viewHeaders = (): Record<string, string> => site.viewState ? { "x-wg-view": site.viewState } : {};

let reloading = false;
let reloadPath: string | null = null;
/**
 * Where the page loads again when its view changes, in place of the current address. The join screen replaces
 * its address (`/?join`), so it names its invitation path here: a reload starts the join again, with fresh config
 * and preview.
 */
export function reloadAt(path: string) { reloadPath = path; }

/** Load the page again, once: its view changed. */
export function reloadForView() {
  if (reloading) return;
  reloading = true;
  if (reloadPath) location.replace(reloadPath);
  else location.reload();
}

/**
 * Open the page after this tab started, changed, or ended a view: the overview, or the join screen's invitation, so a
 * join starts again with fresh config and preview.
 */
export function openChangedView() {
  if (reloadPath) location.replace(reloadPath);
  else location.assign("/");
}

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

/** Load this tab again when another tab changes the view. */
export function watchView() {
  if (!site.viewState || listening) return;
  try {
    listening = new BroadcastChannel(CHANNEL);
    listening.onmessage = (event) => {
      if (event.data !== site.viewState) reloadForView();
    };
  } catch { /* See announceView. */ }
}
