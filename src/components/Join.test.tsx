import { describe, expect, it } from "vitest";
import { memberText, projectPath } from "./Join";

describe("join", () => {
  it("opens the joined project on the page", () => {
    expect(projectPath({ workspace: "shared:4f1c", projectId: "45ea7cf6" })).toBe("/?workspace=shared%3A4f1c&project=45ea7cf6");
    expect(projectPath({ workspace: "work", projectId: "project" })).toBe("/?workspace=work&project=project");
  });

  it("tells an owner or a member that the link is already joined", () => {
    expect(memberText("owner")).toBe("You own this project.");
    expect(memberText("viewer")).toBe("You already joined this project as a viewer.");
    expect(memberText("collaborator")).toBe("You already joined this project as a collaborator.");
  });
});
