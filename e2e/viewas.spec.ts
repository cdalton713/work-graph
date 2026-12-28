import { expect, type BrowserContext, type Page } from "@playwright/test";
import { adminUrl, serviceUrl } from "./support/ports.ts";
import { test } from "./support/screens.ts";

// An admin's view (README "View as another account"). The address of a page belongs to the view that opened it: the
// project of one account is not a project of another. Each start, change, and return of a view opens the overview.
type Person = { account: string; name: string; email: string };
const pat: Person = { account: "pat", name: "Pat", email: "pat@example.com" };
const grace: Person = { account: "grace", name: "Grace", email: "grace@example.com" };
const projectAddress = "/?workspace=example&project=project";

/**
 * The preview service has no admin, so the test gives its page one: the config names an admin and the view, and the
 * routes of a view answer as the server does. The data stays Ada's: the address is what the tests check.
 */
async function adminViews(context: BrowserContext) {
  let viewing: Person | null = null;
  await context.route(serviceUrl() + "/api/config", async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...await response.json(), admin: true, ...(viewing && { viewAs: viewing, readOnly: true }) } });
  });
  await context.route(serviceUrl() + "/api/admin/view-as", (route) => {
    const request = route.request();
    if (request.method() === "GET") {
      return route.fulfill({ json: {
        workspaces: [{ id: "example", name: "Example", accounts: [pat, grace].map(({ account, ...person }) => ({ id: account, ...person })) }],
        viewAs: viewing, viewState: request.headers()["x-wg-view"],
      } });
    }
    viewing = request.method() === "POST" ? [pat, grace].find(({ account }) => account === request.postDataJSON().account)! : null;
    // Each view has its own page state, which the tab announces to the other tabs.
    return route.fulfill({ json: { viewAs: viewing, viewState: `view of ${viewing?.account ?? "self"}` } });
  });
}

const banner = (page: Page) => page.locator(".view-as-banner");
const openedProject = (page: Page) => page.locator(".service-app .bar").getByRole("button", { name: /Example project/ });
const overviewProject = (page: Page) => page.locator(".overview .ov-title").getByText("Example project", { exact: true });
const openProject = async (page: Page) => {
  await page.goto(serviceUrl() + projectAddress);
  await expect(page).toHaveURL(serviceUrl() + projectAddress);
};
const pick = async (page: Page, trigger: string, name: string) => {
  await page.getByRole("button", { name: trigger }).click();
  await page.getByRole("option", { name }).click();
};

test("a start, a change, and a return of a view open the overview, not the project of the other account", async ({ page, context }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  await adminViews(context);
  await page.goto(`${serviceUrl()}/auth/login?as=ada&next=${encodeURIComponent(projectAddress)}`);
  await expect(openedProject(page)).toBeVisible();

  // Start: the address of Ada's project does not go into Pat's view.
  await pick(page, "View as", "Pat");
  await expect(banner(page)).toContainText("Viewing as Pat");
  await expect(page).toHaveURL(serviceUrl() + "/");
  await expect(overviewProject(page)).toBeVisible();

  // Change: the same for the address of a project in Pat's view.
  await openProject(page);
  await expect(banner(page)).toContainText("Viewing as Pat");
  await pick(page, "Change", "Grace");
  await expect(banner(page)).toContainText("Viewing as Grace");
  await expect(page).toHaveURL(serviceUrl() + "/");

  // Return: the admin's own overview.
  await openProject(page);
  await expect(banner(page)).toContainText("Viewing as Grace");
  await page.getByRole("button", { name: "Return to yourself" }).click();
  await expect(banner(page)).toHaveCount(0);
  await expect(page).toHaveURL(serviceUrl() + "/");
  await expect(overviewProject(page)).toBeVisible();
});

test("another tab on a project opens the overview when the view starts", async ({ page, context }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  await adminViews(context);
  await page.goto(`${serviceUrl()}/auth/login?as=ada&next=/`);
  await expect(overviewProject(page)).toBeVisible();
  const other = await context.newPage();
  await other.goto(serviceUrl() + projectAddress);
  await expect(openedProject(other)).toBeVisible();

  await pick(page, "View as", "Pat");
  await expect(banner(page)).toContainText("Viewing as Pat");
  await expect(banner(other)).toContainText("Viewing as Pat");
  await expect(other).toHaveURL(serviceUrl() + "/");
});

/** Ada's project in the admin preview, in two tabs of one session. Ada is an admin, and the views are the server's own. */
async function adminTabs(page: Page, context: BrowserContext) {
  await page.goto(adminUrl() + `/auth/login?as=ada&next=${encodeURIComponent(projectAddress)}`);
  await expect(openedProject(page)).toBeVisible();
  const other = await context.newPage();
  await other.goto(adminUrl() + projectAddress);
  await expect(openedProject(other)).toBeVisible();
  return other;
}
/**
 * The same account (or `account`) signs in again: a new session for each tab of the browser. It goes past the pages, so that no page
 * of the old session can cut it short with a load of its own.
 */
async function signInAgain(context: BrowserContext, account = "ada") {
  const response = await context.request.get(adminUrl() + `/auth/login?as=${account}`, { maxRedirects: 0 });
  expect(response.status()).toBe(302);
}
/** The body of the first refusal of an old page state in the page. The page leaves at the refusal: the route keeps it. */
async function firstRefusal(page: Page): Promise<() => Promise<unknown>> {
  let refused!: (body: unknown) => void;
  const body = new Promise((resolve) => { refused = resolve; });
  await page.route(adminUrl() + "/api/**", async (route) => {
    const response = await route.fetch();
    if (response.status() === 409) refused(await response.json());
    await route.fulfill({ response }).catch(() => undefined);
  });
  return async () => {
    // The page reads its project again, as at each poll, unless a request of its own was already refused.
    await page.bringToFront();
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange"))).catch(() => undefined);
    return body;
  };
}

/**
 * Pick Grace in the page, and hold the answer of the server: the server starts the view, and the page sends no notice
 * until `answer`. The hold starts after the picker has its accounts. The other requests of the page wait until
 * `releasePolls`, so a poll of its own cannot take it to the overview before its answer sends the notice.
 */
async function holdViewChange(page: Page) {
  const at = (path: string) => adminUrl() + path;
  await page.getByRole("button", { name: "View as" }).click();
  await expect(page.getByRole("option", { name: "Grace" })).toBeVisible();
  let committed!: () => void;
  const started = new Promise<void>((resolve) => { committed = resolve; });
  let answer!: () => void;
  const answered = new Promise<void>((resolve) => { answer = resolve; });
  let releasePolls!: () => void;
  const polls = new Promise<void>((resolve) => { releasePolls = resolve; });
  let fulfilled = false;
  let delivered!: () => void;
  let failed!: (error: unknown) => void;
  const done = new Promise<void>((resolve, reject) => { delivered = resolve; failed = reject; });
  await page.route(at("/api/**"), async (route) => {
    if (route.request().url() !== at("/api/admin/view-as") || route.request().method() !== "POST") {
      await polls;
      return route.fallback().catch(() => undefined);
    }
    const response = await route.fetch();
    committed();
    await answered;
    await route.fulfill({ response }).then(() => { fulfilled = true; delivered(); }, failed);
  });
  await page.getByRole("option", { name: "Grace" }).click();
  await started;
  return { answer: async () => { answer(); await done; }, releasePolls, fulfilled: () => fulfilled };
}
/** Note each notice of a view change that the page gets. */
const recordNotices = (page: Page) => page.evaluate(() => {
  const notices: unknown[] = (window as unknown as { notices: unknown[] }).notices = [];
  new BroadcastChannel("wg-view-as").onmessage = (event) => notices.push(event.data);
});
const notices = (page: Page) => page.evaluate(() => (window as unknown as { notices: unknown[] }).notices.length);

test("a tab whose request the server refuses opens the overview before the tab that changed the view answers", async ({ page, context }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  // Grace is in another workspace, so her view has no project at the address of Ada's project.
  const at = (path: string) => adminUrl() + path;
  const other = await adminTabs(page, context);
  // The other tab can poll as soon as the server commits the view: the test sees its refusal from before that.
  const refusal = await firstRefusal(other);
  const change = await holdViewChange(page);

  // The other tab reads its project again: the server refuses its page state, for Grace's view.
  expect(await refusal()).toMatchObject({ code: "view_changed", viewAs: expect.any(String) });
  await expect(banner(other)).toContainText("Viewing as Grace");
  await expect(other).toHaveURL(at("/"));
  await recordNotices(other);
  // The first tab has not had its answer: it is still on the project, and has sent no notice.
  expect(change.fulfilled()).toBe(false);
  await expect(page).toHaveURL(at(projectAddress));

  // The notice comes now, and names the view that the other tab already shows: it stays on the overview.
  await change.answer();
  await expect.poll(() => notices(other)).toBe(1);
  change.releasePolls();
  await expect(banner(page)).toContainText("Viewing as Grace");
  await expect(page).toHaveURL(at("/"));
  await expect(other).toHaveURL(at("/"));
  await expect(other.getByText(/No project "/)).toHaveCount(0);
});

test("a tab that loads again for a new sign-in opens the overview when the load gets another view", async ({ page, context }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  const at = (path: string) => adminUrl() + path;
  const other = await adminTabs(page, context);
  const refusal = await firstRefusal(other);
  // The config of the other tab's next load waits until the first tab has started the view.
  let asked!: () => void;
  const configAsked = new Promise<void>((resolve) => { asked = resolve; });
  let release!: () => void;
  const released = new Promise<void>((resolve) => { release = resolve; });
  await other.route(at("/api/config"), async (route) => {
    asked();
    await released;
    await route.fallback().catch(() => undefined);
  });

  // A new sign-in of the same account: the refusal of the other tab is for the view that it shows, so it loads again
  // at its project.
  const firstTabRefusal = await firstRefusal(page);
  // The first tab loads again in the new session too, and keeps its project. A poll of its own can start that load at
  // once, so the test waits for it from here.
  const loaded = page.waitForEvent("load");
  await signInAgain(context);
  expect(await refusal()).toMatchObject({ code: "view_changed", viewAs: null });
  await configAsked;
  expect(await firstTabRefusal()).toMatchObject({ code: "view_changed", viewAs: null });
  await loaded;
  await expect(openedProject(page)).toBeVisible();

  // Before that load gets its config, the first tab starts Grace's view, and its notice waits.
  const change = await holdViewChange(page);
  release();
  await expect(banner(other)).toContainText("Viewing as Grace");
  await expect(other).toHaveURL(at("/"));
  await recordNotices(other);

  await change.answer();
  await expect.poll(() => notices(other)).toBe(1);
  change.releasePolls();
  await expect(page).toHaveURL(at("/"));
  await expect(other).toHaveURL(at("/"));
  await expect(other.getByText(/No project "/)).toHaveCount(0);
});

test("a tab keeps its project when the same account signs in again in another tab", async ({ page, context }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  const other = await adminTabs(page, context);
  const refusal = await firstRefusal(other);
  const reloaded = other.waitForEvent("load");
  // A new sign-in replaces the session of both tabs. Nobody changed the view.
  await signInAgain(context);

  expect(await refusal()).toMatchObject({ code: "view_changed", viewAs: null });
  await reloaded;
  // The load named the view that it expected; the address does not keep that marker.
  await expect(other).toHaveURL(adminUrl() + projectAddress);
  await expect(openedProject(other)).toBeVisible();
});

test("a share link keeps its address in a tab that showed a view, after the browser signs in to another account", async ({ page }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  const at = (path: string) => adminUrl() + path;
  await page.goto(at("/auth/login?as=ada&next=/"));
  await pick(page, "View as", "Grace");
  await expect(banner(page)).toContainText("Viewing as Grace");
  await expect(page).toHaveURL(at("/"));
  // The tab leaves, and the browser signs in as Grace, who is no admin. She has a share of Ada's project.
  await page.goto("about:blank");
  await signInAgain(page.context(), "grace");
  const projects = await (await page.context().request.get(at("/api/projects"))).json() as { projects: { id: string; workspace: string }[] };
  const shared = projects.projects.find(({ id, workspace }) => id === "project" && workspace.startsWith("shared:"))!;
  const shareAddress = `/?${new URLSearchParams({ workspace: shared.workspace, project: shared.id })}`;

  // The link is a load that the user starts: it opens the project.
  await page.goto(at(shareAddress));
  await expect(openedProject(page)).toBeVisible();
  await expect(page).toHaveURL(at(shareAddress));
  await expect(banner(page)).toHaveCount(0);
});

test("a load that got another view shows nothing at the old address while the overview loads", async ({ page }) => {
  // The browser refuses to change the marked address, so the page must load the overview (lib/viewsync.ts). Playwright
  // waits for the open load before it reads a page, so the old page reports what it shows.
  await page.addInitScript(() => {
    if (!location.search.includes("wg-view")) return;
    history.replaceState = () => { throw new DOMException("Too many calls to the History API", "SecurityError"); };
    new MutationObserver(() => {
      const text = document.getElementById("root")?.innerText;
      if (text) console.log(`old page shows: ${text}`);
    }).observe(document, { childList: true, subtree: true });
  });
  const seen: string[] = [];
  page.on("console", (message) => { if (message.text().startsWith("old page shows:")) seen.push(message.text()); });
  let waiting = true;
  page.on("request", (request) => {
    if (waiting && /\/api\/(projects|overview)/.test(request.url())) seen.push(request.url());
  });
  // The answer of the overview comes late enough for the old page to render.
  let loads = 0;
  await page.route((url) => url.pathname === "/" && !url.search, async (route) => {
    loads += 1;
    await new Promise((resolve) => setTimeout(resolve, 1000));
    waiting = false;
    await route.fallback();
  });

  // The load expects the view of another account, and its config names the account itself.
  await page.goto("/?project=fixture&wg-view=another");
  await expect(page.locator(".overview")).toBeVisible();
  expect(new URL(page.url()).search).toBe("");
  expect(loads).toBe(1);
  expect(seen).toEqual([]);
});
