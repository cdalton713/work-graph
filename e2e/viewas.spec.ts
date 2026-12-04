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

test("a tab whose request the server refuses opens the overview before the tab that changed the view answers", async ({ page, context }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  // The admin preview: Ada is an admin, and the views are the server's own. Grace is in another workspace, so her view
  // has no project at the address of Ada's project.
  const at = (path: string) => adminUrl() + path;
  await page.goto(at(`/auth/login?as=ada&next=${encodeURIComponent(projectAddress)}`));
  await expect(openedProject(page)).toBeVisible();
  const other = await context.newPage();
  await other.goto(at(projectAddress));
  await expect(openedProject(other)).toBeVisible();

  // The server starts the view, but its answer to the first tab waits: that tab sends no notice yet.
  let committed!: () => void;
  const started = new Promise<void>((resolve) => { committed = resolve; });
  let answer!: () => void;
  const answered = new Promise<void>((resolve) => { answer = resolve; });
  await page.route(at("/api/admin/view-as"), async (route) => {
    if (route.request().method() !== "POST") return route.fallback();
    const response = await route.fetch();
    committed();
    await answered;
    await route.fulfill({ response });
  });
  await pick(page, "View as", "Grace");
  await started;

  // The other tab reads its project again (as at each poll): the server refuses its old page state.
  await other.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await expect(banner(other)).toContainText("Viewing as Grace");
  await expect(other).toHaveURL(at("/"));

  // The notice comes now, and names the view that the other tab already shows: it stays on the overview.
  answer();
  await expect(banner(page)).toContainText("Viewing as Grace");
  await expect(page).toHaveURL(at("/"));
  await expect(other).toHaveURL(at("/"));
  await expect(other.getByText(/No project "/)).toHaveCount(0);
});
