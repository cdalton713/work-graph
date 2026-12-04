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
