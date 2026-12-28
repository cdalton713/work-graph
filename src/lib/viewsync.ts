// The page state (server/admin.ts `pageStates`) binds a page to the signed-in session and to what it shows: the
// account itself or an admin's view (components/ViewAs.tsx). A view belongs to the session, so it changes in each open
// tab at once. A tab that changes it tells the others, and each tab opens the overview: the address of a page names a
// project of the old view, which the new view may not have. The server also refuses a request whose page state is out
// of date (`x-wg-view`), so a tab that missed the notice, or got it late, opens the
// changed view at its next request.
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
  else location.replace(markedAddress());
}

/**
 * Open the page of a view that started, changed, or ended, in this tab or in another one: the overview, without the
 * project and the workspace of the old address. On the join screen: its invitation, so a join starts again with fresh
 * config and preview. The tab that changes the view also gets its own notice (`announceView`) and can get a refusal
 * of an old request: neither may put the old address back.
 */
export const openChangedView = () => load("view");

/**
 * A request that names an out-of-date page state was refused (`view_changed`). The refusal names the account that the
 * session views now (`viewAs`, null for the account itself). Another view: the page opens it, as at the notice of the
 * tab that changed it. The server can commit that change before the tab sends its notice, and a notice that comes after
 * the reload names the view that the page already shows. The same view: the session changed (a new sign-in of the same
 * account in another tab), and the page loads again at its address, which that account can still see.
 */
export function refusedView({ viewAs }: { viewAs?: string | null }) {
  if (viewAs !== undefined && viewAs !== (site.viewAs?.account ?? null)) openChangedView();
  else load("same");
}

/**
 * The marker of a load that this code starts at the page's own address: the view that the load expects (the account of
 * the view, or `self`). Only such a load is checked. A load that the user starts (a link, a share or join link, a copied
 * tab) has no marker, and its address stays.
 */
const MARK = "wg-view";
const shownView = () => site.viewAs?.account ?? "self";
function markedAddress() {
  const url = new URL(location.href);
  url.searchParams.set(MARK, shownView());
  return url.href;
}

let expected: string | null = null;
/**
 * Take the marker out of the address at the start of a page, before the app reads it: the address never keeps it.
 * Call once, before anything else reads the address. It never stops the start of the page.
 */
export function takeViewMark() {
  try {
    const url = new URL(location.href);
    expected = url.searchParams.get(MARK);
    if (expected === null) return;
    url.searchParams.delete(MARK);
    // An absolute address of this origin: a path that starts with two slashes is not read as another host.
    history.replaceState(history.state, "", url.href);
  } catch { /* The page starts in any case. A marker that stays in the address changes nothing that the page shows. */ }
}

/**
 * Keep the address of a marked load only when the load got the view that it expected. The server can commit the change
 * of another tab after a refusal for the page's own view and before the load fetches its config, and the notice of that
 * tab can come after the config: the load then has the new view at the old address, so it opens the overview in place
 * of the address. Called with the config of the load, before the page renders.
 *
 * False: the browser refused to change the address, and a load of the overview replaces this page. The page must not
 * start, because until that load answers it would show the new view at the old address.
 */
export function checkViewAddress(): boolean {
  const wanted = expected;
  expected = null;
  if (wanted === null || wanted === shownView()) return true;
  try {
    history.replaceState(null, "", "/");
    return true;
  } catch {
    // Safari refuses after many writes. "/" has no marker, so this load happens once.
    location.replace("/");
    return false;
  }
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
