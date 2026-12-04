import { describe, expect, it } from "vitest";
import { ApiError } from "./api";
import { confirmUnlisted, opensSharedProject } from "./App";

describe("the setup guide", () => {
  it("waits while the address opens a shared project", () => {
    const opens = (search: string) => opensSharedProject(new URLSearchParams(search));
    expect(opens("workspace=shared%3Am1&project=atlas")).toBe(true);
    expect(opens("workspace=shared%3Am1")).toBe(false);
    expect(opens("workspace=work&project=atlas")).toBe(false);
    expect(opens("project=atlas")).toBe(false);
    expect(opens("")).toBe(false);
  });
});

describe("the confirmation of an unlisted project", () => {
  const found = { id: "p9", name: "Nine", url: "u", workspace: "work" };
  const fails = (error: Error) => () => Promise.reject(error);

  it("opens the project only when the server confirms it for this workspace", async () => {
    expect(await confirmUnlisted(async () => found, "work", "p9")).toBe(found);
    expect(await confirmUnlisted(async () => found, "home", "p9")).toBeNull();
    expect(await confirmUnlisted(async () => found, "work", "p8")).toBeNull();
  });

  it("says that the project is missing only on a final answer", async () => {
    expect(await confirmUnlisted(fails(new ApiError(404, { error: "project not found" })), "work", "p9")).toBeNull();
    expect(await confirmUnlisted(fails(new ApiError(403, { error: "forbidden" })), "work", "p9")).toBeNull();
  });

  it("gives no answer for a failure that can pass, so the page asks again", async () => {
    for (const error of [new ApiError(429, { error: "Linear rate limit" }), new ApiError(502, { error: "Linear: HTTP 500" }),
      new ApiError(503, { error: "unavailable" }), new TypeError("Failed to fetch")]) {
      await expect(confirmUnlisted(fails(error), "work", "p9")).rejects.toBe(error);
    }
  });
});
