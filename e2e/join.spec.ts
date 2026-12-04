import { expect } from "@playwright/test";
import { serviceUrl } from "./support/ports.ts";
import { test } from "./support/screens.ts";

// The join screen replaces its address (`/?join`) and keeps the invitation in memory. A change of the account or the
// view during the preview must load the invitation again, with a fresh config and preview, and send no stale confirm.
test("a view change during the join preview keeps the invitation and sends no stale confirm", async ({ page, context }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  const invitation = "/join/" + "a".repeat(43);
  let state = "first";
  const configs: string[] = [];
  const previews: string[] = [];
  const confirms: (string | undefined)[] = [];
  await context.route(serviceUrl() + "/api/config", (route) => {
    configs.push(state);
    return route.fulfill({ json: { auth: true, signIn: "linear", user: { email: "ada@example.com" }, viewState: state } });
  });
  await context.route(serviceUrl() + "/api/join", (route) => {
    const request = route.request();
    const sent = request.headers()["x-wg-view"];
    if (request.postDataJSON().confirm !== true) {
      previews.push(sent!);
      return route.fulfill({ json: { project: "Atlas", owner: "Bea", role: "collaborator" } });
    }
    confirms.push(sent);
    if (sent !== state) return route.fulfill({ status: 409, json: { error: "This page shows another view. Load it again.", code: "view_changed" } });
    return route.fulfill({ json: { project: "Atlas", role: "collaborator" } });
  });

  // Another tab signs in to another account during the preview: this tab loads the invitation again.
  await page.goto(serviceUrl() + invitation);
  await expect(page.getByText("Bea invited you to join as a collaborator.")).toBeVisible();
  await expect(page).toHaveURL(serviceUrl() + "/?join");
  state = "second";
  const other = await context.newPage();
  await other.goto(serviceUrl() + "/manifest.json");
  await other.evaluate((next) => {
    const channel = new BroadcastChannel("wg-view-as");
    channel.postMessage(next);
    channel.close();
  }, state);
  await expect.poll(() => previews).toEqual(["first", "second"]);
  await expect(page.getByText("Bea invited you to join as a collaborator.")).toBeVisible();
  await expect(page).toHaveURL(serviceUrl() + "/?join");
  expect(confirms).toEqual([]);

  // The account changes again without a notice: the confirm of the old page state is refused, and the page loads the
  // invitation again. Only the confirm after the fresh preview joins.
  state = "third";
  await page.getByRole("button", { name: "Join" }).click();
  await expect.poll(() => previews).toEqual(["first", "second", "third"]);
  await expect(page.getByRole("button", { name: "Join" })).toBeEnabled();
  expect(confirms).toEqual(["second"]);
  await page.getByRole("button", { name: "Join" }).click();
  await expect(page.getByText("You joined as a collaborator.")).toBeVisible();
  expect(confirms).toEqual(["second", "third"]);
  expect(configs).toEqual(["first", "second", "third"]);
});

test("Return to yourself on the join screen keeps the invitation and waits for a fresh confirm", async ({ page, context }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  const invitation = "/join/" + "b".repeat(43);
  const ada = { account: "ada", name: "Ada", email: "ada@example.com" };
  let viewing = true;
  const previews: string[] = [];
  const confirms: string[] = [];
  const returns: string[] = [];
  await context.route(serviceUrl() + "/api/config", (route) => route.fulfill({ json: {
    auth: true, signIn: "linear", user: { email: "admin@example.com" }, admin: true,
    ...(viewing ? { viewAs: ada, readOnly: true, viewState: "view" } : { viewState: "self" }),
  } }));
  await context.route(serviceUrl() + "/api/admin/view-as", (route) => {
    const request = route.request();
    if (request.method() === "GET") return route.fulfill({ json: { workspaces: [], viewAs: viewing ? ada : null, viewState: viewing ? "view" : "self" } });
    returns.push(request.headers()["x-wg-view"]);
    viewing = false;
    return route.fulfill({ json: { viewAs: null, viewState: "self" } });
  });
  await context.route(serviceUrl() + "/api/join", (route) => {
    const request = route.request();
    const sent = request.headers()["x-wg-view"];
    if (sent === "view") {
      return route.fulfill({ status: 403, json: { error: "View as is read-only. Return to your own account to make changes." } });
    }
    if (request.postDataJSON().confirm === true) {
      confirms.push(sent);
      return route.fulfill({ json: { project: "Atlas", role: "collaborator" } });
    }
    previews.push(sent);
    return route.fulfill({ json: { project: "Atlas", owner: "Bea", role: "collaborator" } });
  });

  // No BroadcastChannel: the tab's own view notice cannot reload it, so only the banner's navigation counts.
  await page.addInitScript(() => { Reflect.deleteProperty(window, "BroadcastChannel"); });
  // An admin in a view opens an invitation: the view is read-only, so the page asks them to return.
  await page.goto(serviceUrl() + invitation);
  await expect(page.getByText(/View as is read-only/)).toBeVisible();
  await page.getByRole("button", { name: "Return to yourself" }).click();

  // The page opens the invitation again, as the admin, and waits for the admin to join.
  await expect(page.getByText("Bea invited you to join as a collaborator.")).toBeVisible();
  await expect(page).toHaveURL(serviceUrl() + "/?join");
  await expect(page.getByRole("button", { name: "Return to yourself" })).toHaveCount(0);
  expect(returns).toEqual(["view"]);
  expect(previews).toEqual(["self"]);
  expect(confirms).toEqual([]);
  await page.getByRole("button", { name: "Join" }).click();
  await expect(page.getByText("You joined as a collaborator.")).toBeVisible();
  expect(confirms).toEqual(["self"]);
});

test("the join opens the project, and a member opens it again without a second join", async ({ page, context }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  const invitation = "/join/" + "c".repeat(43);
  let member = false;
  const confirms: boolean[] = [];
  await context.route(serviceUrl() + "/api/config", (route) => route.fulfill({ json: {
    auth: true, signIn: "linear", user: { email: "ada@example.com" }, viewState: "self",
  } }));
  await context.route(serviceUrl() + "/api/join", (route) => {
    const confirm = route.request().postDataJSON().confirm === true;
    if (confirm) {
      confirms.push(true);
      member = true;
      return route.fulfill({ json: { project: "Atlas", role: "viewer", workspace: "shared:m1", projectId: "atlas" } });
    }
    return route.fulfill({ json: { project: "Atlas", owner: "Bea", role: "viewer",
      ...(member ? { member: { role: "viewer", workspace: "shared:m1", projectId: "atlas" } } : {}) } });
  });

  await page.goto(serviceUrl() + invitation);
  await page.getByRole("button", { name: "Join" }).click();
  await expect(page).toHaveURL(serviceUrl() + "/?workspace=shared%3Am1&project=atlas");
  expect(confirms).toEqual([true]);

  await page.goto(serviceUrl() + invitation);
  await expect(page.getByText("You already joined this project as a viewer.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Join" })).toHaveCount(0);
  await page.getByRole("button", { name: "Open project" }).click();
  await expect(page).toHaveURL(serviceUrl() + "/?workspace=shared%3Am1&project=atlas");
  expect(confirms).toEqual([true]);
});

test("an invitee without a team opens the shared project after the join, and sets up a team later", async ({ page }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  const invitation = "/join/" + "d".repeat(43);
  const shared = { id: "shared:m2", name: "Atlas", owner: "Bea", role: "collaborator", projectId: "atlas" };
  await page.route("**/api/account", async (route) => {
    const response = await route.fetch();
    const account = await response.json();
    await route.fulfill({ response, json: { ...account, onboarding: {
      name: true, workspaces: true, teams: false, token: false, connected: false, skipped: false,
    } } });
  });
  await page.route("**/api/join", (route) => route.fulfill({ json: route.request().postDataJSON().confirm === true
    ? { project: "Atlas", role: "collaborator", workspace: shared.id, projectId: "atlas" }
    : { project: "Atlas", owner: "Bea", role: "collaborator" } }));
  await page.goto(serviceUrl() + "/auth/login?as=ada&next=" + encodeURIComponent(invitation));
  await page.getByRole("button", { name: "Join" }).click();

  // The shared project needs no team of the invitee's own: the page opens it in place of the setup guide.
  await expect(page).toHaveURL(serviceUrl() + "/?workspace=shared%3Am2&project=atlas");
  await expect(page.getByRole("navigation", { name: "Setup steps" })).toHaveCount(0);
  await expect(page.locator(".bar").first()).toBeVisible();
  // The overview needs the invitee's own team, so the setup guide shows there.
  await page.goto(serviceUrl() + "/");
  await expect(page.getByRole("navigation", { name: "Setup steps" })).toBeVisible();
});

/** Signs in as an invitee whose account setup is open, and joins the shared project Atlas. No reload after the join. */
async function joinWithOpenSetup(page: import("@playwright/test").Page, token: string, teams: boolean) {
  await page.route("**/api/account", async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    const response = await route.fetch();
    const account = await response.json();
    await route.fulfill({ response, json: { ...account, onboarding: {
      name: true, workspaces: true, teams, token: false, connected: false, skipped: account.onboarding.skipped && teams,
    } } });
  });
  await page.route("**/api/join", (route) => route.fulfill({ json: route.request().postDataJSON().confirm === true
    ? { project: "Atlas", role: "collaborator", workspace: "shared:m3", projectId: "atlas" }
    : { project: "Atlas", owner: "Bea", role: "collaborator" } }));
  await page.goto(serviceUrl() + "/auth/login?as=ada&next=" + encodeURIComponent("/join/" + token.repeat(43)));
  await page.getByRole("button", { name: "Join" }).click();
  await expect(page).toHaveURL(serviceUrl() + "/?workspace=shared%3Am3&project=atlas");
  await expect(page.getByRole("navigation", { name: "Setup steps" })).toHaveCount(0);
}

test("the setup guide that an invitee opens from Settings returns to the shared project", async ({ page }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  await joinWithOpenSetup(page, "e", true);
  await page.locator(".service-app .bar").getByRole("button", { name: "Settings" }).click();
  await page.getByRole("button", { name: "Open setup guide" }).click();
  await expect(page.getByRole("navigation", { name: "Setup steps" })).toBeVisible();
  await page.getByRole("button", { name: "Skip for now" }).click();
  // The end of the guide keeps the shared address and opens the project, not the overview.
  await expect(page).toHaveURL(serviceUrl() + "/?workspace=shared%3Am3&project=atlas");
  await expect(page.getByRole("navigation", { name: "Setup steps" })).toHaveCount(0);
  await expect(page.locator(".service-app .bar")).toBeVisible();
});

test("the overview from a shared project shows the setup guide to an invitee without a team", async ({ page }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  await joinWithOpenSetup(page, "f", false);
  await page.locator(".service-app .bar").getByRole("button", { name: /Overview/ }).click();
  // The project page changes the address; the account screens follow it, with no reload, and the overview needs a team.
  await expect(page).toHaveURL(serviceUrl() + "/?");
  await expect(page.getByRole("navigation", { name: "Setup steps" })).toBeVisible();
  // Back in the browser history: the shared project opens again in place of the guide.
  await page.goBack();
  await expect(page).toHaveURL(serviceUrl() + "/?workspace=shared%3Am3&project=atlas");
  await expect(page.getByRole("navigation", { name: "Setup steps" })).toHaveCount(0);
});

test("the owner opens a shared project after its workspace changed to another team", async ({ page }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  // The list of the workspace has only the projects of its team: the shared project left the list with the team change.
  for (const path of ["**/api/projects", "**/api/overview*"]) {
    await page.route(path, async (route) => {
      const response = await route.fetch();
      const list = await response.json();
      await route.fulfill({ response, json: { ...list, projects: list.projects.filter(({ id }: { id: string }) => id !== "project") } });
    });
  }
  await page.goto(`${serviceUrl()}/auth/login?as=ada&next=${encodeURIComponent("/?workspace=example&project=project")}`);
  await expect(page.locator(".service-app .bar").getByRole("button", { name: /Example project/ })).toBeVisible();
  await expect(page.getByText(/No project/)).toHaveCount(0);
  // A project that the server does not find is still missing.
  await page.goto(serviceUrl() + "/?workspace=example&project=gone");
  await expect(page.getByText('No project "gone"', { exact: false }).first()).toBeVisible();
});

test("the owner's page asks again after a failed confirmation of an unlisted project", async ({ page }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  for (const path of ["**/api/projects", "**/api/overview*"]) {
    await page.route(path, async (route) => {
      const response = await route.fetch();
      const list = await response.json();
      await route.fulfill({ response, json: { ...list, projects: list.projects.filter(({ id }: { id: string }) => id !== "project") } });
    });
  }
  // A rate limit is no answer about the project: the page does not say "No project", and it asks again on focus.
  let failures = 1;
  const asked: number[] = [];
  await page.route("**/api/projects/project/confirm", (route) => {
    asked.push(failures);
    return failures-- > 0 ? route.fulfill({ status: 429, json: { error: "Linear rate limit" } }) : route.fallback();
  });
  await page.goto(`${serviceUrl()}/auth/login?as=ada&next=${encodeURIComponent("/?workspace=example&project=project")}`);
  await expect.poll(() => asked.length).toBe(1);
  await expect(page.getByText(/No project "/)).toHaveCount(0);
  await page.evaluate(() => dispatchEvent(new Event("focus")));
  await expect(page.locator(".service-app .bar").getByRole("button", { name: /Example project/ })).toBeVisible();
  expect(asked.length).toBe(2);
  await expect(page.getByText(/No project "/)).toHaveCount(0);
});

test("browser Back to an unlisted project waits for a fresh confirmation, and shows no graph after access is gone", async ({ page }, info) => {
  test.skip(info.project.name !== "desktop-1440x900");
  for (const path of ["**/api/projects", "**/api/overview*"]) {
    await page.route(path, async (route) => {
      const response = await route.fetch();
      const list = await response.json();
      await route.fulfill({ response, json: { ...list, projects: list.projects.filter(({ id }: { id: string }) => id !== "project") } });
    });
  }
  let revoked = false;
  const graphs: boolean[] = [];
  await page.route("**/api/projects/project/graph*", (route) => { graphs.push(revoked); return route.fallback(); });
  await page.route("**/api/projects/project/confirm", async (route) => {
    if (!revoked) return route.fallback();
    // The answer comes late: the page must not load the graph in the meantime.
    await new Promise(resolve => setTimeout(resolve, 500));
    return route.fulfill({ status: 404, json: { error: "project not found" } });
  });
  await page.goto(`${serviceUrl()}/auth/login?as=ada&next=${encodeURIComponent("/?workspace=example&project=project")}`);
  await expect(page.locator(".service-app .bar").getByRole("button", { name: /Example project/ })).toBeVisible();
  await page.locator(".service-app .bar").getByRole("button", { name: /Overview/ }).click();
  await expect(page).toHaveURL(serviceUrl() + "/?");
  // The account loses access in Linear; the server still has a warm graph of the project.
  revoked = true;
  await page.goBack();
  await expect(page).toHaveURL(serviceUrl() + "/?workspace=example&project=project");
  await expect(page.getByText('No project "project"', { exact: false }).first()).toBeVisible();
  await expect(page.locator(".service-app .bar").getByRole("button", { name: /Example project/ })).toHaveCount(0);
  expect(graphs.filter(Boolean)).toEqual([]);
});
