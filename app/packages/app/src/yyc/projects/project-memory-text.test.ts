import { describe, expect, test } from "vitest";
import { isProjectMemoryCallDetail, readProjectMemoryCall } from "./project-memory-text";

describe("project-memory-text", () => {
  test("detects write/edit to /project/MEMORY.md and extracts summary", () => {
    const detail = {
      type: "write",
      filePath: "/project/MEMORY.md",
      content: "# 專案記憶\n- 場地改為香港會展 3G 廳\n",
    };
    expect(isProjectMemoryCallDetail(detail)).toBe(true);
    expect(readProjectMemoryCall(detail)).toEqual({
      kind: "memory",
      filePath: "/project/MEMORY.md",
      summary: "專案記憶",
    });
  });

  test("detects edit to /project/AGENTS.md as instructions", () => {
    const detail = {
      type: "edit",
      filePath: "/project/AGENTS.md",
      newString: "- 一律用書面繁體中文回覆",
    };
    expect(readProjectMemoryCall(detail)).toEqual({
      kind: "instructions",
      filePath: "/project/AGENTS.md",
      summary: "一律用書面繁體中文回覆",
    });
  });

  test("detects shell redirection writing to /project/MEMORY.md", () => {
    const detail = {
      type: "shell",
      command: "cat <<'EOF' >> /project/MEMORY.md\n- 預算 HK$500,000\nEOF",
    };
    expect(isProjectMemoryCallDetail(detail)).toBe(true);
    expect(readProjectMemoryCall(detail)?.kind).toBe("memory");
  });

  test("ignores reads and writes to unrelated files", () => {
    expect(isProjectMemoryCallDetail({ type: "read", filePath: "/project/MEMORY.md" })).toBe(false);
    expect(isProjectMemoryCallDetail({ type: "write", filePath: "/workspace/MEMORY.md", content: "hi" })).toBe(false);
    expect(isProjectMemoryCallDetail({ type: "shell", command: "cat /project/MEMORY.md" })).toBe(false);
    expect(isProjectMemoryCallDetail(null)).toBe(false);
  });
});
