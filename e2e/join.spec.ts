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
