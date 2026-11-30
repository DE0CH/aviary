/**
 * Pure detection of AI tool calls that update `/project/MEMORY.md` or `/project/AGENTS.md`.
 * Kept free of React Native imports so unit tests run directly in Node/Vitest.
 */

export interface ProjectMemoryCall {
  kind: "memory" | "instructions";
  filePath: string;
  summary: string | null;
}

const MEMORY_PATH_RE = /(?:^|\/)project\/MEMORY\.md$/i;
const AGENTS_PATH_RE = /(?:^|\/)project\/AGENTS\.md$/i;
const SHELL_WRITE_MEMORY_RE =
  /(?:>>?|tee\b[^|;\n]*|cat\b[^|;\n]*>|python3?\b[^;\n]*open\(|mv\b[^;\n]*|cp\b[^;\n]*)[^\n]*\/project\/MEMORY\.md\b/;
const SHELL_WRITE_AGENTS_RE =
  /(?:>>?|tee\b[^|;\n]*|cat\b[^|;\n]*>|python3?\b[^;\n]*open\(|mv\b[^;\n]*|cp\b[^;\n]*)[^\n]*\/project\/AGENTS\.md\b/;

function firstMeaningfulLine(text: string | null | undefined): string | null {
  if (typeof text !== "string") return null;
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim().replace(/^[-*#>\s]+/, "").trim();
    if (line.length >= 2) {
      return line.length > 90 ? `${line.slice(0, 87)}…` : line;
    }
  }
  return null;
}

/**
 * Reads a Paseo tool call `detail` object and returns a `ProjectMemoryCall` when the AI
 * wrote or edited `/project/MEMORY.md` or `/project/AGENTS.md`. Returns null otherwise.
 */
export function readProjectMemoryCall(detail: unknown): ProjectMemoryCall | null {
  if (!detail || typeof detail !== "object") return null;
  const d = detail as {
    type?: unknown;
    filePath?: unknown;
    path?: unknown;
    newString?: unknown;
    content?: unknown;
    command?: unknown;
  };

  if (d.type === "write" || d.type === "edit") {
    const filePath =
      typeof d.filePath === "string"
        ? d.filePath
        : typeof d.path === "string"
          ? d.path
          : null;
    if (!filePath) return null;
    if (MEMORY_PATH_RE.test(filePath)) {
      const summary = firstMeaningfulLine(
        typeof d.newString === "string"
          ? d.newString
          : typeof d.content === "string"
            ? d.content
            : null,
      );
      return { kind: "memory", filePath, summary };
    }
    if (AGENTS_PATH_RE.test(filePath)) {
      const summary = firstMeaningfulLine(
        typeof d.newString === "string"
          ? d.newString
          : typeof d.content === "string"
            ? d.content
            : null,
      );
      return { kind: "instructions", filePath, summary };
    }
    return null;
  }

  if (d.type === "shell" && typeof d.command === "string") {
    if (SHELL_WRITE_MEMORY_RE.test(d.command)) {
      return { kind: "memory", filePath: "/project/MEMORY.md", summary: null };
    }
    if (SHELL_WRITE_AGENTS_RE.test(d.command)) {
      return { kind: "instructions", filePath: "/project/AGENTS.md", summary: null };
    }
  }

  return null;
}

/**
 * Whether a tool call detail updates `/project/MEMORY.md` or `/project/AGENTS.md`:
 * such calls stay visible as a compact non-folded card in the chat timeline.
 */
export function isProjectMemoryCallDetail(detail: unknown): boolean {
  return readProjectMemoryCall(detail) !== null;
}
