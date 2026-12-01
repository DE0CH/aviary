import { describe, expect, it } from "vitest";
import {
  buildRecentlyDeletedEntries,
  computeDaysLeft,
  formatDeletedProjectMeta,
} from "./recently-deleted-model";
import type { YycProject } from "./projects/projects-api";

const NOW = Date.parse("2026-12-10T00:00:00.000Z");

function project(id: string, name: string, deletedAt: string, conversationCount = 0): YycProject {
  return {
    id,
    name,
    createdAt: "2026-11-01T00:00:00.000Z",
    updatedAt: deletedAt,
    deletedAt,
    purgeAt: new Date(Date.parse(deletedAt) + 30 * 86_400_000).toISOString(),
    conversationCount,
  };
}

describe("recently-deleted-model", () => {
  it("merges deleted projects and deleted conversations newest-deleted first", () => {
    const entries = buildRecentlyDeletedEntries({
      projects: [
        project("p1", "舊專案", "2026-12-01T00:00:00.000Z", 2),
        project("p2", "新專案", "2026-12-09T00:00:00.000Z", 0),
      ],
      agents: [
        {
          serverId: "s1",
          id: "c1",
          title: "中間對話",
          archivedAt: new Date("2026-12-05T00:00:00.000Z"),
        },
      ],
      nowMs: NOW,
    });
    expect(entries.map((e) => e.key)).toEqual([
      "project:p2",
      "conversation:s1:c1",
      "project:p1",
    ]);
    expect(entries[0]?.daysLeft).toBe(29);
    expect(entries[1]?.daysLeft).toBe(25);
    expect(entries[2]?.daysLeft).toBe(21);
  });

  it("filters deleted projects by search query case-insensitively", () => {
    const entries = buildRecentlyDeletedEntries({
      projects: [
        project("p1", "Brand Launch", "2026-12-09T00:00:00.000Z"),
        project("p2", "新聞整理", "2026-12-08T00:00:00.000Z"),
      ],
      agents: [],
      search: "launch",
      nowMs: NOW,
    });
    expect(entries.map((e) => e.key)).toEqual(["project:p1"]);
  });

  it("formats clear project metadata with conversation count and remaining days", () => {
    expect(formatDeletedProjectMeta({ conversationCount: 3, daysLeft: 28 })).toBe(
      "專案 · 包含 3 個對話、共享記憶與檔案 · 剩餘 28 天",
    );
    expect(formatDeletedProjectMeta({ conversationCount: 0, daysLeft: 30 })).toBe(
      "專案 · 共享記憶與檔案 · 剩餘 30 天",
    );
    expect(computeDaysLeft({ deletedAtMs: null, nowMs: NOW })).toBeNull();
  });
});
