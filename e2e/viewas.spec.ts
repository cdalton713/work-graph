import { expect, type BrowserContext, type Page } from "@playwright/test";
import { serviceUrl } from "./support/ports.ts";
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
