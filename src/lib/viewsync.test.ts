import { afterEach, expect, it, vi } from "vitest";
import { site } from "./site";
import { announceView, viewHeaders, watchView } from "./viewsync";

afterEach(() => { vi.unstubAllGlobals(); site.viewState = undefined; });

it("names the page state in each request of a page that has one, and nothing before it", () => {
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

it("sends the join only with the page state of the config, and loads again when the state changed", async () => {
  vi.resetModules();
  const sync = await import("./viewsync");
  const { site: freshSite } = await import("./site");
  const { joinProject } = await import("../api");
  const reload = vi.fn();
  vi.stubGlobal("location", { reload });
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
  expect(reload).toHaveBeenCalledTimes(1);
});
