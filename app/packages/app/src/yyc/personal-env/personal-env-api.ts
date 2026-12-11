/**
 * REST client for per-person Personal Environment (`/api/jarvis/user-env*`).
 * Framework-free so both React Native components and unit tests can import it.
 */
import { api } from "@/yyc/api";

export interface UserEnv {
  claudeMd: string;
  skills: Record<string, string>;
  revision: number;
  updatedAt?: string | null;
}

export interface UserEnvRevision {
  revision: number;
  claudeMd: string;
  skills: Record<string, string>;
  updatedAt: string;
}

const SKILL_NAME_RE = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/;

export function isValidSkillName(name: string): boolean {
  return SKILL_NAME_RE.test(name);
}

export async function getUserEnv(): Promise<UserEnv> {
  return api<UserEnv>("/api/jarvis/user-env");
}

export async function saveUserEnv(claudeMd: string, skills: Record<string, string>): Promise<UserEnv> {
  return api<UserEnv>("/api/jarvis/user-env", {
    method: "PUT",
    body: JSON.stringify({ claudeMd, skills }),
  });
}

export async function listUserEnvRevisions(limit = 20): Promise<UserEnvRevision[]> {
  const res = await api<{ revisions?: UserEnvRevision[] }>(
    `/api/jarvis/user-env/revisions?limit=${encodeURIComponent(String(limit))}`,
  );
  return res?.revisions ?? [];
}

export async function revertUserEnv(revision: number): Promise<UserEnv> {
  return api<UserEnv>("/api/jarvis/user-env/revert", {
    method: "POST",
    body: JSON.stringify({ revision }),
  });
}
