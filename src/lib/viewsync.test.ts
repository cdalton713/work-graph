import { afterEach, expect, it, vi } from "vitest";
import { site } from "./site";
import { announceView, viewHeaders, watchView } from "./viewsync";

afterEach(() => { vi.unstubAllGlobals(); site.viewState = undefined; });

it("names the page's view in each request of an admin's page, and nothing on other pages", () => {
  expect(viewHeaders()).toEqual({});
  site.viewState = "self";
  expect(viewHeaders()).toEqual({ "x-wg-view": "self" });
});

it("loads a tab again when another tab changes the view", async () => {
  const reload = vi.fn();
  vi.stubGlobal("location", { reload });
  site.viewState = "self";
  watchView();
  announceView("self");
  await new Promise((resolve) => setTimeout(resolve, 20));
  expect(reload).not.toHaveBeenCalled();
  announceView("grant");
  await vi.waitFor(() => expect(reload).toHaveBeenCalledTimes(1));
});
