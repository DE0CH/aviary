/**
 * Pure model for merging deleted projects and deleted conversations in `最近刪除` (Recently deleted).
 * Separated from React components and API effects so ordering, retention countdown, and search
 * filtering follow a single deterministic rule.
 */
import type { YycProject } from "./projects/projects-api";

export const RETENTION_DAYS = 30;
const DAY_MS = 24 * 60 * 60 * 1000;

export interface DeletedConversationLike {
  serverId: string;
  id: string;
  title?: string | null;
  archivedAt?: Date | null;
}

export type RecentlyDeletedEntry<TAgent extends DeletedConversationLike = DeletedConversationLike> =
  | {
      kind: "project";
      key: string;
      project: YycProject;
      deletedAtMs: number;
      daysLeft: number | null;
    }
  | {
      kind: "conversation";
      key: string;
      agent: TAgent;
      deletedAtMs: number;
      daysLeft: number | null;
    };

export function computeDaysLeft(input: {
  deletedAtMs: number | null;
  purgeAtMs?: number | null;
  nowMs?: number;
}): number | null {
  const now = input.nowMs ?? Date.now();
  const purgeAt =
    input.purgeAtMs != null && Number.isFinite(input.purgeAtMs)
      ? input.purgeAtMs
      : input.deletedAtMs != null && Number.isFinite(input.deletedAtMs)
        ? input.deletedAtMs + RETENTION_DAYS * DAY_MS
        : null;
  if (purgeAt == null) return null;
  return Math.max(0, Math.ceil((purgeAt - now) / DAY_MS));
}

function parseIsoMs(iso: string | null | undefined): number | null {
  if (!iso) return null;
  const ms = Date.parse(iso);
  return Number.isFinite(ms) ? ms : null;
}

/** Merge deleted projects and deleted conversations, newest deleted first, with optional name search on projects. */
export function buildRecentlyDeletedEntries<TAgent extends DeletedConversationLike>(input: {
  projects: readonly YycProject[];
  agents: readonly TAgent[];
  search?: string;
  nowMs?: number;
}): RecentlyDeletedEntry<TAgent>[] {
  const query = (input.search ?? "").trim().toLowerCase();
  const nowMs = input.nowMs ?? Date.now();
  const entries: RecentlyDeletedEntry<TAgent>[] = [];

  for (const project of input.projects) {
    if (query && !project.name.toLowerCase().includes(query)) continue;
    const deletedAtMs = parseIsoMs(project.deletedAt) ?? parseIsoMs(project.updatedAt) ?? 0;
    const purgeAtMs = parseIsoMs(project.purgeAt);
    entries.push({
      kind: "project",
      key: `project:${project.id}`,
      project,
      deletedAtMs,
      daysLeft: computeDaysLeft({
        deletedAtMs: deletedAtMs || null,
        purgeAtMs,
        nowMs,
      }),
    });
  }

  for (const agent of input.agents) {
    const deletedAtMs = agent.archivedAt?.getTime() ?? 0;
    entries.push({
      kind: "conversation",
      key: `conversation:${agent.serverId}:${agent.id}`,
      agent,
      deletedAtMs,
      daysLeft: computeDaysLeft({
        deletedAtMs: agent.archivedAt ? deletedAtMs : null,
        nowMs,
      }),
    });
  }

  entries.sort((a, b) => b.deletedAtMs - a.deletedAtMs);
  return entries;
}

/** Subtitle for a project row in Recently deleted. */
export function formatDeletedProjectMeta(input: {
  conversationCount: number;
  daysLeft: number | null;
}): string {
  const parts: string[] = ["專案"];
  if (input.conversationCount > 0) {
    parts.push(`包含 ${input.conversationCount} 個對話、共享記憶與檔案`);
  } else {
    parts.push("共享記憶與檔案");
  }
  if (input.daysLeft !== null) {
    parts.push(`剩餘 ${input.daysLeft} 天`);
  }
  return parts.join(" · ");
}
