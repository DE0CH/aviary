import { beforeEach, describe, expect, it } from "vitest";
import { applyProjectUpdate, useProjectsStore } from "./projects-store";

describe("applyProjectUpdate", () => {
  beforeEach(() => {
    useProjectsStore.setState({
      projects: [],
      loaded: false,
      loading: false,
      expandedIds: {},
      memoryRevision: 0,
    });
  });

  it("upserts active projects and removes them on kind=remove or deletedAt", () => {
    applyProjectUpdate({
      kind: "upsert",
      project: {
        id: "p1",
        name: "發佈會",
        createdAt: "2026-12-01T00:00:00.000Z",
        updatedAt: "2026-12-01T00:00:00.000Z",
        conversationCount: 1,
      },
    });
    expect(useProjectsStore.getState().projects.map((p) => p.id)).toEqual(["p1"]);

    applyProjectUpdate({ kind: "remove", projectId: "p1" });
    expect(useProjectsStore.getState().projects).toEqual([]);

    // Restoring emits upsert again
    applyProjectUpdate({
      kind: "upsert",
      project: {
        id: "p1",
        name: "發佈會",
        createdAt: "2026-12-01T00:00:00.000Z",
        updatedAt: "2026-12-01T01:00:00.000Z",
        conversationCount: 1,
      },
    });
    expect(useProjectsStore.getState().projects.map((p) => p.id)).toEqual(["p1"]);

    // Soft-deleted project payload removes from active list
    applyProjectUpdate({
      kind: "upsert",
      project: {
        id: "p1",
        name: "發佈會",
        createdAt: "2026-12-01T00:00:00.000Z",
        updatedAt: "2026-12-01T02:00:00.000Z",
        deletedAt: "2026-12-01T02:00:00.000Z",
      },
    });
    expect(useProjectsStore.getState().projects).toEqual([]);
  });
});
