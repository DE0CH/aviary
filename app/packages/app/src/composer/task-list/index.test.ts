/**
 * @vitest-environment jsdom
 */
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const easeState = vi.hoisted(() => ({
  props: [] as Array<{
    pin?: string;
    curve?: string;
    fromZero?: boolean;
    leaving?: boolean;
    onLeft?: () => void;
  }>,
}));

vi.mock("react-native", () => ({
  Pressable: ({
    children,
    onPress,
    testID,
  }: React.PropsWithChildren<{ onPress?: () => void; testID?: string }>) =>
    React.createElement(
      "button",
      { "data-testid": testID, onClick: onPress },
      typeof children === "function" ? (children as (s: { pressed: boolean }) => React.ReactNode)({ pressed: false }) : children,
    ),
  ScrollView: ({ children, testID }: React.PropsWithChildren<{ testID?: string }>) =>
    React.createElement("div", { "data-testid": testID }, children),
  Text: ({ children }: React.PropsWithChildren) => React.createElement("span", null, children),
  View: ({ children, testID }: React.PropsWithChildren<{ testID?: string }>) =>
    React.createElement("div", { "data-testid": testID }, children),
}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (k: string) => k }),
}));
vi.mock("@/constants/platform", () => ({
  isWeb: false,
}));
vi.mock("@/components/ui/ease-height", () => ({
  EaseHeight: (
    props: React.PropsWithChildren<{
      pin?: string;
      curve?: string;
      fromZero?: boolean;
      leaving?: boolean;
      onLeft?: () => void;
    }>,
  ) => {
    easeState.props.push({
      pin: props.pin,
      curve: props.curve,
      fromZero: props.fromZero,
      leaving: props.leaving,
      onLeft: props.onLeft,
    });
    return React.createElement("div", { "data-testid": "ease-height" }, props.children);
  },
}));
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

vi.stubGlobal("React", React);
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

import { AgentTaskList, summarizeSteps } from "./index";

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

describe("AgentTaskList drawer animation", () => {
  let container: HTMLElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    easeState.props = [];
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  it("eases the checklist drawer open and keeps it mounted while closing until onLeft fires", () => {
    const tasks = [
      { id: "1", text: "Step one", status: "completed" as const, completed: true },
      { id: "2", text: "Step two", status: "in_progress" as const, completed: false },
    ];

    act(() => {
      root.render(React.createElement(AgentTaskList, { tasks }));
    });
    expect(container.querySelector('[data-testid="agent-task-list-drawer"]')).toBeNull();

    const header = container.querySelector('[data-testid="agent-task-list-header"]') as HTMLButtonElement;
    // Open drawer
    act(() => {
      header.click();
    });
    expect(container.querySelector('[data-testid="agent-task-list-drawer"]')).not.toBeNull();
    expect(easeState.props.at(-1)).toMatchObject({
      pin: "bottom",
      curve: "open",
      fromZero: true,
      leaving: false,
    });

    // Close drawer: stays mounted with leaving=true until EaseHeight invokes onLeft
    act(() => {
      header.click();
    });
    expect(container.querySelector('[data-testid="agent-task-list-drawer"]')).not.toBeNull();
    expect(easeState.props.at(-1)).toMatchObject({ leaving: true });

    const onLeft = easeState.props.at(-1)?.onLeft;
    act(() => {
      onLeft?.();
    });
    expect(container.querySelector('[data-testid="agent-task-list-drawer"]')).toBeNull();
  });
});
