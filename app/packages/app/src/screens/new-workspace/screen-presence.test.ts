import { describe, expect, it } from "vitest";
import { isNewWorkspaceScreenActive } from "./screen-presence";

describe("isNewWorkspaceScreenActive", () => {
  it("is active while the screen is mounted and the route is /new", () => {
    expect(isNewWorkspaceScreenActive({ isMounted: true, pathname: "/new" })).toBe(true);
  });

  it("is active while mounted on a project home route matching expectedPathname", () => {
    expect(
      isNewWorkspaceScreenActive({
        isMounted: true,
        pathname: "/projects/proj-1",
        expectedPathname: "/projects/proj-1",
      }),
    ).toBe(true);
  });

  it("is inactive when leaving a project home route for another project or workspace", () => {
    expect(
      isNewWorkspaceScreenActive({
        isMounted: true,
        pathname: "/projects/proj-2",
        expectedPathname: "/projects/proj-1",
      }),
    ).toBe(false);
    expect(
      isNewWorkspaceScreenActive({
        isMounted: true,
        pathname: "/host/workspace/wks_1",
        expectedPathname: "/projects/proj-1",
      }),
    ).toBe(false);
  });

  it("is inactive once the screen has been popped off the stack", () => {
    expect(isNewWorkspaceScreenActive({ isMounted: false, pathname: "/new" })).toBe(false);
  });

  it("is inactive while another route sits on top of the screen", () => {
    expect(isNewWorkspaceScreenActive({ isMounted: true, pathname: "/settings" })).toBe(false);
  });

  it("is inactive on a workspace route", () => {
    expect(isNewWorkspaceScreenActive({ isMounted: true, pathname: "/host/workspace/wks_1" })).toBe(
      false,
    );
  });
});
