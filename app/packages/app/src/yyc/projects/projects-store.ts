/**
 * Personal projects store and real-time `yyc.project_update` sync handler.
 * Follows the same pattern as `yyc/sandbox-status.ts`.
 */
import { create } from "zustand";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import type { YycProject } from "./projects-api";

export interface ProjectUpdatePayload {
  kind?: "upsert" | "remove";
  project?: YycProject;
  projectId?: string;
}

interface ProjectsState {
  projects: YycProject[];
  loaded: boolean;
  loading: boolean;
  /** Expanded folder IDs in the Option A left sidebar. */
  expandedIds: Record<string, boolean>;
  /** Monotonic revision bumped when `/project/MEMORY.md` or `/project/AGENTS.md` is updated so open panels refresh. */
  memoryRevision: number;
  refresh: () => Promise<void>;
  upsert: (project: YycProject) => void;
  removeLocal: (projectId: string) => void;
  toggleExpanded: (projectId: string) => void;
  setExpanded: (projectId: string, expanded: boolean) => void;
  bumpMemoryRevision: () => void;
  create: (name: string, options?: { isolated?: boolean }) => Promise<YycProject>;
  rename: (projectId: string, name: string) => Promise<YycProject>;
  remove: (projectId: string) => Promise<void>;
  restore: (projectId: string) => Promise<YycProject>;
}

function sortProjects(items: YycProject[]): YycProject[] {
  return [...items].sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
}

export const useProjectsStore = create<ProjectsState>((set, get) => ({
  projects: [],
  loaded: false,
  loading: false,
  expandedIds: {},
  memoryRevision: 0,
  refresh: async () => {
    if (get().loading) return;
    set({ loading: true });
    try {
      const { listProjects } = await import("./projects-api");
      const items = await listProjects();
      set({ projects: sortProjects(items), loaded: true, loading: false });
    } catch {
      set({ loading: false });
    }
  },
  upsert: (project) =>
    set((state) => {
      const exists = state.projects.some((p) => p.id === project.id);
      const next = exists
        ? state.projects.map((p) => (p.id === project.id ? { ...p, ...project } : p))
        : [project, ...state.projects];
      return { projects: sortProjects(next), loaded: true };
    }),
  removeLocal: (projectId) =>
    set((state) => {
      const next = state.projects.filter((p) => p.id !== projectId);
      if (next.length === state.projects.length) return state;
      const expanded = { ...state.expandedIds };
      delete expanded[projectId];
      return { projects: next, expandedIds: expanded };
    }),
  toggleExpanded: (projectId) =>
    set((state) => ({
      expandedIds: {
        ...state.expandedIds,
        [projectId]: !state.expandedIds[projectId],
      },
    })),
  setExpanded: (projectId, expanded) =>
    set((state) =>
      state.expandedIds[projectId] === expanded
        ? state
        : { expandedIds: { ...state.expandedIds, [projectId]: expanded } },
    ),
  bumpMemoryRevision: () => set((state) => ({ memoryRevision: state.memoryRevision + 1 })),
  create: async (name, options) => {
    const { createProject } = await import("./projects-api");
    const project = await createProject(name, options);
    get().upsert(project);
    get().setExpanded(project.id, true);
    return project;
  },
  rename: async (projectId, name) => {
    const { renameProject } = await import("./projects-api");
    const project = await renameProject(projectId, name);
    get().upsert(project);
    return project;
  },
  remove: async (projectId) => {
    const { deleteProject } = await import("./projects-api");
    await deleteProject(projectId);
    get().removeLocal(projectId);
  },
  restore: async (projectId) => {
    const { restoreProject } = await import("./projects-api");
    const project = await restoreProject(projectId);
    get().upsert(project);
    get().setExpanded(project.id, true);
    return project;
  },
}));

export function applyProjectUpdate(payload: ProjectUpdatePayload): void {
  const store = useProjectsStore.getState();
  if (payload.kind === "remove" && payload.projectId) {
    store.removeLocal(payload.projectId);
    return;
  }
  if (payload.project) {
    if (payload.project.deletedAt) {
      store.removeLocal(payload.project.id);
    } else {
      store.upsert(payload.project);
    }
  }
}

export function mountProjectUpdateHandler(client: DaemonClient): () => void {
  const unsubscribe = client.on("yyc.project_update", (message) => {
    applyProjectUpdate(message.payload);
  });
  return () => {
    unsubscribe();
  };
}
