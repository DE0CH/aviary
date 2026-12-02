import { describe, expect, it } from "vitest";

import {
  buildLineDiff,
  parseUnifiedDiff,
  extractTaskEntriesFromToolCall,
} from "./tool-call-parsers";

describe("tool-call-parsers", () => {
  it("builds line diff for text changes", () => {
    const diff = buildLineDiff("old\nline\n", "new\nline\n");

    expect(diff.some((entry) => entry.type === "remove")).toBe(true);
    expect(diff.some((entry) => entry.type === "add")).toBe(true);
  });

  it("parses unified diff", () => {
    const parsed = parseUnifiedDiff("@@\n-old\n+new\n");

    expect(parsed.find((entry) => entry.type === "remove")?.content).toBe("-old");
    expect(parsed.find((entry) => entry.type === "add")?.content).toBe("+new");
  });

  it("extracts TodoWrite task entries", () => {
    const tasks = extractTaskEntriesFromToolCall("TodoWrite", {
      todos: [
        { content: "Task 1", status: "pending" },
        { content: "Task 2", status: "completed" },
      ],
    });

    expect(tasks?.map((task) => task.text)).toEqual(["Task 1", "Task 2"]);
    expect(tasks?.map((task) => task.completed)).toEqual([false, true]);
  });

  it("extracts Antigravity update_steps entries from arrays and JSON-encoded strings", () => {
    const fromArray = extractTaskEntriesFromToolCall("update_steps", {
      steps: [
        { title: "Step 1", status: "done" },
        { title: "Step 2", status: "in_progress" },
        { title: "Step 3", status: "skipped" },
        { title: "Step 4", status: "failed" },
        { title: "Step 5", status: "pending" },
      ],
    });
    expect(fromArray).toEqual([
      { text: "Step 1", status: "completed", completed: true },
      { text: "Step 2", status: "in_progress", completed: false },
      { text: "Step 3", status: "skipped", completed: false },
      { text: "Step 4", status: "failed", completed: false },
      { text: "Step 5", status: "pending", completed: false },
    ]);

    const fromJson = extractTaskEntriesFromToolCall("update_steps", {
      steps: JSON.stringify([{ title: "Encoded step", status: "done" }]),
    });
    expect(fromJson).toEqual([{ text: "Encoded step", status: "completed", completed: true }]);
  });
});
