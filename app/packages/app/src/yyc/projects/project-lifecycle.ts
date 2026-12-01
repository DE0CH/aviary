/**
 * Pure lifecycle rules for deleting, restoring, and permanently purging personal projects.
 * Shared by both `ProjectHomeScreen` and `SidebarProjectsSection` so dialogs and navigation
 * redirects stay consistent everywhere.
 */
import type { YycProject } from "./projects-api";

export interface ProjectConfirmCopy {
  title: string;
  message: string;
  confirmLabel: string;
  cancelLabel: string;
  destructive: true;
}

/** Confirmation copy for moving a project (and its conversations, memory, and files) into Recently deleted. */
export function buildDeleteProjectConfirm(project: Pick<YycProject, "name">): ProjectConfirmCopy {
  return {
    title: `刪除專案「${project.name}」？`,
    message:
      "此專案（連同其對話、共享記憶與檔案）將會移至「最近刪除」，並保留 30 天，期間可隨時完整還原。",
    confirmLabel: "移至最近刪除",
    cancelLabel: "取消",
    destructive: true,
  };
}

/** Confirmation copy for permanently purging a project from Recently deleted. */
export function buildPurgeProjectConfirm(
  project: Pick<YycProject, "name" | "conversationCount">,
): ProjectConfirmCopy {
  const count = project.conversationCount ?? 0;
  const chatsPart = count > 0 ? `及 ${count} 個對話` : "";
  return {
    title: `永久刪除專案「${project.name}」？`,
    message: `此專案、其共享記憶、檔案${chatsPart}將會永久刪除，無法還原。`,
    confirmLabel: "永久刪除",
    cancelLabel: "取消",
    destructive: true,
  };
}

/**
 * Whether deleting `deletedProjectId` leaves the current screen pointing at the deleted project
 * (either `/projects/<id>` itself, or any conversation belonging to that project).
 */
export function shouldRedirectAfterProjectDelete(input: {
  deletedProjectId: string;
  pathname: string | null | undefined;
  activeWorkspaceProjectId: string | null | undefined;
}): boolean {
  if (!input.deletedProjectId) return false;
  if (input.activeWorkspaceProjectId === input.deletedProjectId) {
    return true;
  }
  const match = /^\/projects\/([^/]+)/.exec(input.pathname ?? "");
  if (!match) return false;
  try {
    return decodeURIComponent(match[1]) === input.deletedProjectId;
  } catch {
    return match[1] === input.deletedProjectId;
  }
}
