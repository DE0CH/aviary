import { describe, expect, it } from "vitest";
import {
  buildDeleteProjectConfirm,
  buildPurgeProjectConfirm,
  shouldRedirectAfterProjectDelete,
} from "./project-lifecycle";

describe("project-lifecycle", () => {
  it("explains 30-day Trash retention and full restore on soft delete", () => {
    const copy = buildDeleteProjectConfirm({ name: "品牌發布會" });
    expect(copy.title).toContain("品牌發布會");
    expect(copy.message).toContain("最近刪除");
    expect(copy.message).toContain("30 天");
    expect(copy.message).toContain("還原");
    expect(copy.message).not.toContain("原有對話會保留");
    expect(copy.destructive).toBe(true);
  });

  it("mentions conversation count on permanent purge when non-zero", () => {
    expect(buildPurgeProjectConfirm({ name: "A", conversationCount: 3 }).message).toContain("3 個對話");
    expect(buildPurgeProjectConfirm({ name: "A", conversationCount: 0 }).message).not.toContain("0 個對話");
  });

  it("redirects when deleting the currently viewed project page or any conversation inside it", () => {
    expect(
      shouldRedirectAfterProjectDelete({
        deletedProjectId: "proj-1",
        pathname: "/projects/proj-1",
        activeWorkspaceProjectId: null,
      }),
    ).toBe(true);
    expect(
      shouldRedirectAfterProjectDelete({
        deletedProjectId: "proj-1",
        pathname: "/host/s1/workspace/w1",
        activeWorkspaceProjectId: "proj-1",
      }),
    ).toBe(true);
    expect(
      shouldRedirectAfterProjectDelete({
        deletedProjectId: "proj-1",
        pathname: "/projects/proj-2",
        activeWorkspaceProjectId: "proj-2",
      }),
    ).toBe(false);
    expect(
      shouldRedirectAfterProjectDelete({
        deletedProjectId: "proj-1",
        pathname: "/new",
        activeWorkspaceProjectId: null,
      }),
    ).toBe(false);
  });
});
