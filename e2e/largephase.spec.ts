import { expect, type Page, type TestInfo } from "@playwright/test";
import { test } from "./support/screens.ts";

async function open(page: Page, info: TestInfo, path: string) {
  await page.addInitScript(() => localStorage.setItem("wg-board", "off"));
  await page.goto(path);
  if (info.project.name.startsWith("phone-") && !path.includes("issue=")) {
    await page.getByRole("group", { name: "Project view" }).getByRole("button", { name: "Graph" }).tap();
  }
}

test.describe("a large phase", () => {
  test.beforeEach(async ({ page }, info) => {
    await open(page, info, "/?project=large");
    await expect(page.locator(".react-flow__controls")).toBeVisible();
  });

  test("the layout worker lays out a large phase with canceled nodes", async ({ page }) => {
    // The first view starts on the issue in progress. The canvas renders only the nodes in view.
    await expect(page.locator('.react-flow__node[data-id="issue-101"]')).toBeVisible();
    await expect(page.getByText("Could not lay out the graph")).toHaveCount(0);
  });

  test("a narrow phase keeps its count in view and shows the whole name on the label", async ({ page }) => {
    const name = "Phase 1: credentials and cleanup (after thaw)";
    const plate = page.locator('.react-flow__node[data-id="plate:phase:narrow"] .plate');
    await expect(plate.locator(".plate-label")).toHaveAttribute("title", name);
    // One live issue; the canceled issue of the phase is not in the count.
    await expect(plate.locator(".plate-count")).toHaveText("0/1");
    const outer = (await plate.boundingBox())!;
    const count = (await plate.locator(".plate-count").boundingBox())!;
    expect(count.width).toBeGreaterThan(0);
    expect(count.x + count.width).toBeLessThanOrEqual(outer.x + outer.width + 0.5);
  });
});

test("a canceled issue with a wait label is canceled, and the panel offers no answer", async ({ page }, info) => {
  await open(page, info, "/?project=large&issue=WG-131");
  const panel = page.locator(".panel");
  await expect(panel.getByText("WG-131").first()).toBeVisible();
  await expect(panel.getByRole("button", { name: "Answer", exact: true })).toHaveCount(0);
  await expect(panel.getByText("Needs Ada")).toHaveCount(0);
});

test("the first view opens on the live phase, not on a wide grid of canceled issues", async ({ page }, info) => {
  await open(page, info, "/?project=finished");
  await expect(page.locator(".react-flow__controls")).toBeVisible();
  await expect(page.locator('.react-flow__node[data-id="plate:phase:built"]')).toBeInViewport();
});
