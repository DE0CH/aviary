import { describe, expect, it, vi } from "vitest";

vi.mock("react-native-unistyles", () => ({
  StyleSheet: { create: (fn: unknown) => fn },
  withUnistyles: (c: unknown) => c,
}));
vi.mock("lucide-react-native", () => ({
  ChevronDown: () => null,
  ChevronUp: () => null,
  Circle: () => null,
  CircleCheck: () => null,
  CircleDot: () => null,
  CircleMinus: () => null,
  CircleX: () => null,
}));

import { summarizeSteps } from "./index";

describe("summarizeSteps", () => {
  it("tracks active step title, completed count, and progress percentage", () => {
    const summary = summarizeSteps([
      { text: "A", status: "completed", completed: true },
      { text: "B", status: "skipped", completed: false },
      { text: "C", status: "in_progress", completed: false },
      { text: "D", status: "pending", completed: false },
    ]);
    expect(summary).toEqual({
      completed: 1,
      finished: 2,
      total: 4,
      progressPct: 50,
      status: "in_progress",
      activeTitle: "C",
      allDone: false,
    });
  });

  it("marks failed when no step is in progress and one failed", () => {
    const summary = summarizeSteps([
      { text: "A", status: "completed", completed: true },
      { text: "B", status: "failed", completed: false },
    ]);
    expect(summary.status).toBe("failed");
    expect(summary.allDone).toBe(false);
  });

  it("marks allDone when every step is completed or skipped", () => {
    const summary = summarizeSteps([
      { text: "A", status: "completed", completed: true },
      { text: "B", status: "skipped", completed: false },
    ]);
    expect(summary.allDone).toBe(true);
    expect(summary.status).toBe("completed");
    expect(summary.progressPct).toBe(100);
  });
});
