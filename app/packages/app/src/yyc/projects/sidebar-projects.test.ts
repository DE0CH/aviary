import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import type { TFunction } from "i18next";
import { buildSidebarProjection } from "@/components/sidebar/sidebar-projection";
import type {
  SidebarProjectEntry,
  SidebarWorkspaceEntry,
} from "@/hooks/use-sidebar-workspaces-list";

const t = ((key: string) => key) as unknown as TFunction;

function makeWorkspace(overrides: Partial<SidebarWorkspaceEntry> & { workspaceId: string }): SidebarWorkspaceEntry {
  const workspaceKey = `srv:${overrides.workspaceId}`;
  return {
    serverId: "srv",
    workspaceKey,
    projectViewKey: "srv:prj_conversations",
    projectId: "prj_conversations",
    projectName: "Conversations",
    name: overrides.title ?? overrides.workspaceId,
    title: overrides.title ?? overrides.workspaceId,
    currentBranch: null,
    statusBucket: "done",
    statusEnteredAt: new Date("2026-11-30T06:00:00Z"),
    lastUserMessageAt: new Date("2026-11-30T06:00:00Z"),
    isCreating: false,
    isUnread: false,
    labels: [],
    scripts: [],
    ...overrides,
  } as SidebarWorkspaceEntry;
}

describe("SidebarProjectsSection bug regressions & parity", () => {
  it("keeps pinned project chats in 已置頂 while hiding unpinned project chats from standalone list", () => {
    const pinnedProjectChat = makeWorkspace({
      workspaceId: "c1",
      title: "VIP 晚宴",
      aviaryProjectId: "proj-1",
    });
    const unpinnedProjectChat = makeWorkspace({
      workspaceId: "c2",
      title: "音響安排",
      aviaryProjectId: "proj-1",
    });
    const standaloneChat = makeWorkspace({
      workspaceId: "c3",
      title: "獨立對話",
    });

    const entries = new Map<string, SidebarWorkspaceEntry>([
      [pinnedProjectChat.workspaceKey, pinnedProjectChat],
      [unpinnedProjectChat.workspaceKey, unpinnedProjectChat],
      [standaloneChat.workspaceKey, standaloneChat],
    ]);

    const projects: SidebarProjectEntry[] = [
      {
        viewKey: "srv:prj_conversations",
        serverId: "srv",
        projectId: "prj_conversations",
        name: "Conversations",
        hosts: [],
        workspaces: [pinnedProjectChat, unpinnedProjectChat, standaloneChat],
      } as unknown as SidebarProjectEntry,
    ];

    const projection = buildSidebarProjection({
      projects,
      pinnedKeys: {
        pinnedWorkspaceKeys: [pinnedProjectChat.workspaceKey],
        pinnedAtByKey: {},
      },
      pinnedWorkspaceOrder: [pinnedProjectChat.workspaceKey],
      workspaceEntriesByKey: entries,
      projectNamesByViewKey: new Map([["srv:prj_conversations", "Conversations"]]),
      groupMode: "status",
      pinnedCollapsed: false,
      collapsedProjectKeys: new Set(),
      collapsedWorkspaceGroupKeys: new Set(),
      hideProjectWorkspaces: true,
      t,
    });

    // Pinned project chat MUST appear in 已置頂
    expect(projection.pinnedGroups.pinnedChats.map((w) => w.workspaceId)).toEqual(["c1"]);
    // Standalone list MUST contain c3 only (neither c1 nor c2)
    const standaloneIds = projection.workspaceGroups.flatMap((g) => g.rows.map((r) => r.workspaceId));
    expect(standaloneIds).toEqual(["c3"]);
  });

  it("folder three-dots trigger must not wrap a nested Pressable (which swallows clicks)", () => {
    const src = fs.readFileSync(
      path.resolve(__dirname, "sidebar-projects-section.tsx"),
      "utf8",
    );
    const triggerMatch = /<DropdownMenuTrigger[\s\S]*?<\/DropdownMenuTrigger>/.exec(src);
    expect(triggerMatch, "expected a DropdownMenuTrigger for folder three-dots menu").not.toBeNull();
    expect(triggerMatch![0]).not.toContain("<Pressable");
    expect(triggerMatch![0]).toContain("sidebar-project-menu-");
  });

  it("folder menu exposes Share Project alongside Rename and Delete", () => {
    const src = fs.readFileSync(
      path.resolve(__dirname, "sidebar-projects-section.tsx"),
      "utf8",
    );
    expect(src).toContain("分享專案");
    expect(src).toContain("重新命名");
    expect(src).toContain("刪除專案");
  });

  it("nested conversations in a project include the three-dots workspace menu (Rename / Pin / Share / Delete)", () => {
    const src = fs.readFileSync(
      path.resolve(__dirname, "sidebar-projects-section.tsx"),
      "utf8",
    );
    expect(src).toContain("SidebarWorkspaceMenu");
    expect(src).toContain("SidebarWorkspaceContextMenu");
    expect(src).toContain("WorkspaceRenameModal");
  });

  it("matches normal sidebar typography & row height (SidebarSectionHeader, density.rowHeight, fontSize.base, SIDEBAR_ROW_LINE_HEIGHT)", () => {
    const src = fs.readFileSync(
      path.resolve(__dirname, "sidebar-projects-section.tsx"),
      "utf8",
    );
    expect(src).toContain("SidebarSectionHeader");
    expect(src).toContain("density.rowHeight");
    expect(src).toContain("SIDEBAR_ROW_LINE_HEIGHT");
    // Folder title must use theme.fontSize.base (14px), not theme.fontSize.sm (12px)
    const folderNameBlock = /folderName:\s*\{[\s\S]*?\}/.exec(src)?.[0] ?? "";
    expect(folderNameBlock).toContain("theme.fontSize.base");
  });

  it("renders nested project chats with SidebarWorkspaceRowContent and trailing action slot so three-dots align identically to normal chats on mobile and desktop", () => {
    const src = fs.readFileSync(
      path.resolve(__dirname, "sidebar-projects-section.tsx"),
      "utf8",
    );
    // SidebarWorkspaceMenu applies marginTop: { xs: -12, md: 0 } and marginRight: { xs: -20, md: -7 }
    // assuming it sits inside SidebarWorkspaceRowContent + SidebarWorkspaceTrailingActionSlot +
    // SidebarWorkspaceTrailingActionOverlay with paddingRight: theme.spacing[3].
    expect(src).toContain("SidebarWorkspaceRowContent");
    expect(src).toContain("SidebarWorkspaceTrailingActionSlot");
    expect(src).toContain("SidebarWorkspaceTrailingActionOverlay");
    expect(src).toContain("resolveTrailingActionVisibility");
    expect(src).toContain("sidebarWorkspaceRowStyles.rowIndented");
    expect(src).toContain("paddingRight: theme.spacing[3]");
    const nestedRowBlock = /nestedRow:\s*\{[\s\S]*?\}/.exec(src)?.[0] ?? "";
    expect(nestedRowBlock).toContain('justifyContent: "center"');
  });
});
