/**
 * REST client for YYC AI personal and isolated projects (`/api/jarvis/projects*`).
 * Kept lightweight and framework-free so both components and unit tests can import it.
 */
import { accessHeaders } from "@/yyc/access-token";
import { api, ApiError, apiUrl } from "@/yyc/api";

export interface YycProject {
  id: string;
  name: string;
  createdAt: string;
  updatedAt: string;
  deletedAt?: string | null;
  purgeAt?: string | null;
  conversationCount?: number;
  isolated?: boolean;
  searchSpaceId?: string | null;
}

export interface ProjectFileEntry {
  name: string;
  type: "file" | "dir" | string;
  size: number | null;
  mtime?: string;
}

export interface ProjectFilesList {
  entries: ProjectFileEntry[];
  truncated?: boolean;
  nextCursor?: string | null;
}

export async function listProjects(): Promise<YycProject[]> {
  const res = await api<{ projects?: YycProject[] }>("/api/jarvis/projects");
  return res?.projects ?? [];
}

export async function listDeletedProjects(): Promise<YycProject[]> {
  const res = await api<{ projects?: YycProject[] }>("/api/jarvis/projects?state=deleted");
  return res?.projects ?? [];
}

export async function createProject(
  name: string,
  options?: { isolated?: boolean },
): Promise<YycProject> {
  return api<YycProject>("/api/jarvis/projects", {
    method: "POST",
    body: JSON.stringify({ name, isolated: Boolean(options?.isolated) }),
  });
}

export async function renameProject(projectId: string, name: string): Promise<YycProject> {
  return api<YycProject>(`/api/jarvis/projects/${encodeURIComponent(projectId)}`, {
    method: "PATCH",
    body: JSON.stringify({ name }),
  });
}

/** Soft-delete a project (and its active conversations) into Recently deleted (30-day retention). */
export async function deleteProject(projectId: string): Promise<YycProject> {
  return api<YycProject>(`/api/jarvis/projects/${encodeURIComponent(projectId)}/delete`, {
    method: "POST",
  });
}

/** Restore a soft-deleted project (and conversations deleted with it) out of Recently deleted. */
export async function restoreProject(projectId: string): Promise<YycProject> {
  return api<YycProject>(`/api/jarvis/projects/${encodeURIComponent(projectId)}/restore`, {
    method: "POST",
  });
}

/** Permanently purge a project in Recently deleted (and its conversations, shares, and files). */
export async function purgeProject(projectId: string): Promise<void> {
  await api<null>(`/api/jarvis/projects/${encodeURIComponent(projectId)}`, {
    method: "DELETE",
  });
}

export async function listProjectFiles(
  projectId: string,
  path?: string,
): Promise<ProjectFilesList> {
  const params = new URLSearchParams();
  if (path) params.set("path", path);
  const qs = params.toString();
  const res = await api<ProjectFilesList>(
    `/api/jarvis/projects/${encodeURIComponent(projectId)}/files${qs ? `?${qs}` : ""}`,
  );
  return {
    entries: res?.entries ?? [],
    truncated: res?.truncated,
    nextCursor: res?.nextCursor ?? null,
  };
}

export function projectFileRawUrl(projectId: string, path: string, inline = false): string {
  const params = new URLSearchParams({ path });
  if (inline) params.set("inline", "1");
  return apiUrl(`/api/jarvis/projects/${encodeURIComponent(projectId)}/files/raw?${params.toString()}`);
}

export async function readProjectTextFile(
  projectId: string,
  path: string,
): Promise<string | null> {
  const response = await fetch(projectFileRawUrl(projectId, path, true), {
    credentials: "include",
    headers: { ...accessHeaders() },
  });
  if (response.status === 404) return null;
  if (!response.ok) {
    throw new ApiError(`HTTP ${response.status}`, response.status, null);
  }
  return response.text();
}

export async function writeProjectTextFile(
  projectId: string,
  path: string,
  content: string,
): Promise<void> {
  const response = await fetch(projectFileRawUrl(projectId, path, false), {
    method: "PUT",
    credentials: "include",
    headers: {
      "content-type": "text/markdown; charset=utf-8",
      ...accessHeaders(),
    },
    body: content,
  });
  if (!response.ok) {
    let message = `HTTP ${response.status}`;
    let code: string | null = null;
    try {
      const body = (await response.json()) as { error?: { message?: string; code?: string } };
      if (body?.error?.message) message = body.error.message;
      if (body?.error?.code) code = body.error.code;
    } catch {
      // ignore non-json error bodies
    }
    throw new ApiError(message, response.status, code);
  }
}

export async function uploadProjectFile(
  projectId: string,
  path: string,
  file: Blob,
  contentType?: string,
): Promise<void> {
  const response = await fetch(projectFileRawUrl(projectId, path, false), {
    method: "PUT",
    credentials: "include",
    headers: {
      "content-type": contentType || file.type || "application/octet-stream",
      ...accessHeaders(),
    },
    body: file,
  });
  if (!response.ok) {
    let message = `HTTP ${response.status}`;
    let code: string | null = null;
    try {
      const body = (await response.json()) as { error?: { message?: string; code?: string } };
      if (body?.error?.message) message = body.error.message;
      if (body?.error?.code) code = body.error.code;
    } catch {
      // ignore non-json error bodies
    }
    throw new ApiError(message, response.status, code);
  }
}

export async function deleteProjectFile(projectId: string, path: string): Promise<void> {
  const response = await fetch(projectFileRawUrl(projectId, path, false), {
    method: "DELETE",
    credentials: "include",
    headers: { ...accessHeaders() },
  });
  if (response.status === 404) return;
  if (!response.ok) {
    throw new ApiError(`HTTP ${response.status}`, response.status, null);
  }
}

export interface ProjectShareLink {
  id: string;
  url: string;
  createdAt: string;
}

export interface ProjectShareView {
  id: string;
  name: string;
  ownerName: string;
  isOwner: boolean;
  createdAt: string;
  instructions?: string | null;
  memory?: string | null;
  files: ProjectFileEntry[];
}

export async function listProjectShares(projectId: string): Promise<ProjectShareLink[]> {
  const res = await api<{ shares?: ProjectShareLink[] }>(
    `/api/jarvis/projects/${encodeURIComponent(projectId)}/shares`,
  );
  return res?.shares ?? [];
}

export async function createProjectShare(projectId: string): Promise<ProjectShareLink> {
  return api<ProjectShareLink>(
    `/api/jarvis/projects/${encodeURIComponent(projectId)}/shares`,
    { method: "POST" },
  );
}

export async function getProjectShare(shareId: string): Promise<ProjectShareView> {
  return api<ProjectShareView>(`/api/jarvis/project-shares/${encodeURIComponent(shareId)}`);
}

export async function revokeProjectShare(shareId: string): Promise<void> {
  await api<null>(`/api/jarvis/project-shares/${encodeURIComponent(shareId)}`, {
    method: "DELETE",
  });
}

export async function copyProjectShare(shareId: string): Promise<YycProject> {
  return api<YycProject>(`/api/jarvis/project-shares/${encodeURIComponent(shareId)}/copy`, {
    method: "POST",
  });
}

export function projectShareFileRawUrl(shareId: string, path: string, inline = false): string {
  const params = new URLSearchParams({ path });
  if (inline) params.set("inline", "1");
  return apiUrl(
    `/api/jarvis/project-shares/${encodeURIComponent(shareId)}/files/raw?${params.toString()}`,
  );
}

export function projectTusEndpoint(projectId: string): string {
  return apiUrl(`/api/jarvis/projects/${encodeURIComponent(projectId)}/uploads`);
}
