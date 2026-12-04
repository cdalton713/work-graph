import { describe, expect, it } from "vitest";
import { opensSharedProject } from "./App";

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
