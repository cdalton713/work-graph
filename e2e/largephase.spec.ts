import { expect } from "@playwright/test";
import { test } from "./support/screens.ts";

test.beforeEach(async ({ page }, info) => {
  await page.addInitScript(() => localStorage.setItem("wg-board", "off"));
  await page.goto("/?project=large");
  if (info.project.name.startsWith("phone-")) {
    await page.getByRole("group", { name: "Project view" }).getByRole("button", { name: "Graph" }).tap();
  }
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
  const outer = (await plate.boundingBox())!;
  const count = (await plate.locator(".plate-count").boundingBox())!;
  expect(count.width).toBeGreaterThan(0);
  expect(count.x + count.width).toBeLessThanOrEqual(outer.x + outer.width + 0.5);
});
