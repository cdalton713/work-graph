import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { site } from "./site";
import { viewHeaders } from "./viewsync";

// Each test has its own page: a fresh module, its own `location`, and channels that close after the test. The
// channels are real ones, so a page also gets the notice that it sends itself, as in a browser.
const RealChannel = globalThis.BroadcastChannel;
const channels: BroadcastChannel[] = [];
beforeEach(() => {
  vi.stubGlobal("BroadcastChannel", class extends RealChannel {
    constructor(name: string) { super(name); channels.push(this); }
  });
});
afterEach(() => {
  for (const channel of channels.splice(0)) channel.close();
  vi.unstubAllGlobals();
  site.viewState = undefined;
});

const PROJECT = "https://example.com/?workspace=example&project=project";
/** The address of a reload at the project that expects the view `view`. */
const marked = (view: string) => `${PROJECT}&wg-view=${view}`;

/** A page that shows the page state `self` and watches for a change of the view. */
async function watchingPage() {
  vi.resetModules();
  // A reload at the page's own address is a `replace` with the marker of the view that it expects.
  const location = { href: PROJECT, assign: vi.fn(), replace: vi.fn() };
  vi.stubGlobal("location", location);
  let shown: ((event: { persisted: boolean }) => void) | undefined;
  vi.stubGlobal("addEventListener", (type: string, handler: typeof shown) => { if (type === "pageshow") shown = handler; });
  const sync = await import("./viewsync");
  (await import("./site")).site.viewState = "self";
  sync.watchView();
  return { sync, location, show: (persisted: boolean) => shown!({ persisted }) };
}
const delivered = () => new Promise((resolve) => setTimeout(resolve, 20));
/** A request of the page that the server refuses: its page state is out of date, and the session views `viewAs`. */
async function refusedRequest(viewAs: string | null) {
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({
    error: "This page shows another view. Load it again.", code: "view_changed", viewAs,
  }), { status: 409 })));
  const { viewAsApi } = await import("../api");
  await expect(viewAsApi.list()).rejects.toThrow(/another view/);
}

it("names the page state in each request of a page that has one, and nothing before it", () => {
  expect(viewHeaders()).toEqual({});
  site.viewState = "self";
  expect(viewHeaders()).toEqual({ "x-wg-view": "self" });
});

it("opens the overview in a tab when another tab changes the view", async () => {
  const { sync, location } = await watchingPage();
  sync.announceView("self");
  await delivered();
  expect(location.assign).not.toHaveBeenCalled();
  sync.announceView("grant");
  await vi.waitFor(() => expect(location.assign).toHaveBeenCalledTimes(1));
  // The address of the old view has a project that the new view may not have: no reload at that address.
  expect(location.assign).toHaveBeenCalledWith("/");
  expect(location.replace).not.toHaveBeenCalled();
});

it("opens the overview once in the tab that changes the view, and does not load the old address again", async () => {
  const { sync, location } = await watchingPage();
  // The tab starts a view (components/ViewAs.tsx): it tells the other tabs and opens the overview.
  sync.announceView("grant");
  sync.openChangedView();
  // Its own notice comes back, and the server refuses a request that it sent before the change.
  await delivered();
  await refusedRequest("grace");
  expect(location.assign.mock.calls).toEqual([["/"]]);
  expect(location.replace).not.toHaveBeenCalled();
});

it("opens the overview at a refusal for another view, before the tab that changed the view sends its notice", async () => {
  // The server committed the change of another tab, and this tab's next request names the old page state. Its address
  // names a project of the old view: the page does not load it again.
  const { sync, location } = await watchingPage();
  await refusedRequest("grace");
  expect(location.assign.mock.calls).toEqual([["/"]]);
  // The notice of the other tab comes late, and the page is already on its way to the overview.
  sync.announceView("grant");
  await delivered();
  expect(location.assign.mock.calls).toEqual([["/"]]);
  expect(location.replace).not.toHaveBeenCalled();
});

it("keeps the address at a refusal for the view that the page shows: the account signed in again", async () => {
  const { location } = await watchingPage();
  await refusedRequest(null);
  // It loads again at its address, and the load names the view that it expects.
  expect(location.replace.mock.calls).toEqual([[marked("self")]]);
  expect(location.assign).not.toHaveBeenCalled();
});

it("keeps the address of a page that views an account when the refusal is for the same view", async () => {
  const { location } = await watchingPage();
  (await import("./site")).site.viewAs = { account: "grace", name: "Grace", email: "grace@example.com" };
  await refusedRequest("grace");
  expect(location.replace.mock.calls).toEqual([[marked("grace")]]);
  expect(location.assign).not.toHaveBeenCalled();
});

it("opens the overview after a refused request already started a reload at the old address", async () => {
  const { sync, location } = await watchingPage();
  await refusedRequest(null);
  sync.announceView("grant");
  await vi.waitFor(() => expect(location.assign.mock.calls).toEqual([["/"]]));
  expect(location.replace).toHaveBeenCalledTimes(1);
});

it("loads again a page that browser Back shows as it was when it left", async () => {
  const { sync, location, show } = await watchingPage();
  sync.openChangedView();
  show(false);
  await refusedRequest(null);
  expect(location.replace).not.toHaveBeenCalled();
  // The browser shows the kept page: its page state is old, so the refusal of its next request loads it again.
  show(true);
  await refusedRequest(null);
  expect(location.replace).toHaveBeenCalledTimes(1);
});

it("sends the join only with the page state of the config, and loads again when the state changed", async () => {
  vi.resetModules();
  const sync = await import("./viewsync");
  const { site: freshSite } = await import("./site");
  const { joinProject } = await import("../api");
  const replace = vi.fn();
  vi.stubGlobal("location", { href: PROJECT, replace });
  const sent: (string | undefined)[] = [];
  vi.stubGlobal("fetch", vi.fn(async (_url: string, init: RequestInit) => {
    sent.push((init.headers as Record<string, string>)["x-wg-view"]);
    return new Response(JSON.stringify({ error: "This page shows another view. Load it again.", code: "view_changed" }), { status: 409 });
  }));
  let loaded!: () => void;
  sync.waitForPage(new Promise<void>((resolve) => { loaded = resolve; }));
  const join = joinProject("token", true);
  await new Promise((resolve) => setTimeout(resolve, 20));
  // No request before the config gives the page state.
  expect(sent).toEqual([]);
  freshSite.viewState = "state";
  loaded();
  await expect(join).rejects.toThrow(/another view/);
  expect(sent).toEqual(["state"]);
  expect(replace.mock.calls).toEqual([[marked("self")]]);
});

it("starts the join again at its invitation when the view changes during the preview, and sends no stale confirm", async () => {
  vi.resetModules();
  const sync = await import("./viewsync");
  const { site: freshSite } = await import("./site");
  const { joinProject } = await import("../api");
  const reload = vi.fn();
  const replace = vi.fn();
  vi.stubGlobal("location", { reload, replace });
  const sent: { confirm?: boolean }[] = [];
  vi.stubGlobal("fetch", vi.fn(async (_url: string, init: RequestInit) => {
    sent.push(JSON.parse(init.body as string));
    return new Response(JSON.stringify({ error: "This page shows another view. Load it again.", code: "view_changed" }), { status: 409 });
  }));
  sync.waitForPage(Promise.resolve());
  sync.reloadAt("/join/invitation");
  freshSite.viewState = "state";
  // The preview of an old page state: the page loads the invitation again, and no confirm goes out.
  await expect(joinProject("invitation")).rejects.toThrow(/another view/);
  expect(sent).toEqual([{ token: "invitation" }]);
  expect(replace).toHaveBeenCalledWith("/join/invitation");
  expect(reload).not.toHaveBeenCalled();
});


/**
 * A fresh page at `address` that gets the view `viewAs` (undefined: the account itself) with its config. No storage:
 * the check needs none, and a use of it fails the test. With `refused`, the browser refuses each write of the history.
 */
async function startPage(address: string, viewAs?: string, refused = false) {
  vi.resetModules();
  const page = { href: new URL(address, "https://example.com").href };
  const url = () => new URL(page.href);
  vi.stubGlobal("location", {
    get href() { return page.href; }, get pathname() { return url().pathname; },
    get search() { return url().search; }, get hash() { return url().hash; },
    replace: (path: string) => { page.href = new URL(path, page.href).href; },
  });
  vi.stubGlobal("history", { state: null, replaceState: (_state: unknown, _title: string, path: string) => {
    if (refused) throw new DOMException("Too many calls to the History API", "SecurityError");
    // As in a browser: an address of another origin is refused.
    const next = new URL(path, page.href);
    if (next.origin !== new URL(page.href).origin) throw new DOMException("Another origin", "SecurityError");
    page.href = next.href;
  } });
  const refuse = () => { throw new Error("no storage"); };
  vi.stubGlobal("sessionStorage", { getItem: refuse, setItem: refuse });
  vi.stubGlobal("localStorage", { getItem: refuse, setItem: refuse });
  const sync = await import("./viewsync");
  sync.takeViewMark();
  const afterStart = page.href;
  const { site: fresh } = await import("./site");
  fresh.viewAs = viewAs ? { account: viewAs, name: viewAs, email: `${viewAs}@example.com` } : undefined;
  const starts = sync.checkViewAddress();
  return { afterStart, address: page.href, starts };
}

it("opens the overview at a load that the view sync started, when the load got another view than it expected", async () => {
  // A refusal for the view that the page shows (a new sign-in) reloads the tab at its project. Before its config
  // comes, another tab starts a view: the reload gets that view, and its notice comes later or never.
  const page = await startPage("/?workspace=example&project=project&wg-view=self", "grace");
  expect(page.afterStart).toBe(PROJECT);
  expect(page.address).toBe("https://example.com/");
});

it("keeps the address of a marked load that got the view it expected, without the marker", async () => {
  expect((await startPage("/?workspace=example&project=project&wg-view=self")).address).toBe(PROJECT);
  expect((await startPage("/?workspace=example&project=project&wg-view=grace#top", "grace")).address).toBe(`${PROJECT}#top`);
});

it("never changes a load that the view sync did not start", async () => {
  // A share link that a tab opens after it showed another view, or after the browser signed in as another account.
  const share = "https://example.com/?workspace=shared%3Am1&project=project";
  expect((await startPage(share)).address).toBe(share);
  expect((await startPage(share, "grace")).address).toBe(share);
});

it("takes the marker out of an address whose path starts with two slashes", async () => {
  // The app answers such a path too. Read as a relative address, the path would name another host.
  const page = await startPage("https://example.com//x?wg-view=self");
  expect(page.afterStart).toBe("https://example.com//x");
  expect(page.address).toBe("https://example.com//x");
  expect((await startPage("https://example.com//x?wg-view=self", "grace")).address).toBe("https://example.com/");
});

it("loads the overview in place of the page when the browser refuses to change the address", async () => {
  const address = "/?workspace=example&project=project&wg-view=self";
  // The load got another view than it expected: the old address must not stay, and the page must not start at it.
  expect(await startPage(address, "grace", true)).toMatchObject({ address: "https://example.com/", starts: false });
  // The load got the view that it expected: the page starts at its address, and no second load happens.
  expect(await startPage(address, undefined, true)).toMatchObject({ address: marked("self"), starts: true });
  // A browser that accepts the change needs no load.
  expect(await startPage(address, "grace")).toMatchObject({ address: "https://example.com/", starts: true });
});

it("starts the page when the address cannot be read", async () => {
  vi.resetModules();
  vi.stubGlobal("location", {});
  const sync = await import("./viewsync");
  expect(() => sync.takeViewMark()).not.toThrow();
  expect(() => sync.checkViewAddress()).not.toThrow();
});
