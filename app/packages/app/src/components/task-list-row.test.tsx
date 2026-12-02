/**
 * @vitest-environment jsdom
 */
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const { theme } = vi.hoisted(() => ({
  theme: {
    spacing: { 2: 8 },
    fontSize: { sm: 13, base: 14 },
    fontWeight: { medium: "500" },
    borderRadius: { sm: 4 },
    colors: {
      foreground: "#foreground",
      foregroundMuted: "#muted",
      foregroundExtraMuted: "#extra-muted",
      surface2: "#surface2",
      statusDotRunning: "#running",
      statusSuccess: "#success",
      statusDanger: "#danger",
      statusDangerTint: "#danger-tint",
    },
  },
}));

vi.mock("react-native", () => ({
  View: ({ children, ...props }: React.PropsWithChildren<Record<string, unknown>>) =>
    React.createElement("div", props, children),
  Text: ({
    children,
    style,
  }: React.PropsWithChildren<{ style?: Record<string, unknown> | Record<string, unknown>[] }>) => {
    const list = Array.isArray(style) ? style : style ? [style] : [];
    const resolvedStyle = Object.assign({}, ...list.filter(Boolean));
    return React.createElement(
      "span",
      {
        "data-color": resolvedStyle.color,
        "data-decoration": resolvedStyle.textDecorationLine,
      },
      children,
    );
  },
}));

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string) =>
      key === "message.todo.status.skipped"
        ? "Skipped"
        : key === "message.todo.status.failed"
          ? "Failed"
          : key,
  }),
}));

vi.mock("react-native-unistyles", () => ({
  StyleSheet: {
    create: (factory: (value: typeof theme) => unknown) => factory(theme),
  },
  withUnistyles:
    (Component: React.ComponentType<Record<string, unknown>>) =>
    ({ uniProps, ...props }: Record<string, unknown>) => {
      const themedProps = (uniProps as (value: typeof theme) => Record<string, unknown>)(theme);
      return React.createElement(Component, { ...props, ...themedProps });
    },
}));

vi.mock("lucide-react-native", () => {
  const createIcon = (name: string) => (props: Record<string, unknown>) =>
    React.createElement("span", { ...props, "data-icon": name });
  return {
    Circle: createIcon("Circle"),
    CircleCheck: createIcon("CircleCheck"),
    CircleDot: createIcon("CircleDot"),
    CircleMinus: createIcon("CircleMinus"),
    CircleX: createIcon("CircleX"),
  };
});

vi.stubGlobal("React", React);
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

import { TaskListRow } from "./task-list-row";

const pendingTask = { text: "Queued", completed: false } as const;
const runningTask = {
  text: "Run checks",
  activeForm: "Running checks",
  completed: false,
  status: "in_progress",
} as const;
const completedTask = { text: "Finished", completed: true, status: "completed" } as const;
const skippedTask = { text: "Skipped step", completed: false, status: "skipped" } as const;
const failedTask = { text: "Failed step", completed: false, status: "failed" } as const;

describe("TaskListRow", () => {
  let container: HTMLElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  it("keeps a pending task's ring quieter than its label, so it does not read as a checkbox", () => {
    act(() => root.render(<TaskListRow task={pendingTask} />));

    expect(container.querySelector('[data-icon="Circle"]')?.getAttribute("color")).toBe(
      "#extra-muted",
    );
    expect(container.querySelector("[data-color]")?.getAttribute("data-color")).toBe("#muted");
  });

  it("foregrounds only the running task with the running blue circle dot", () => {
    act(() => root.render(<TaskListRow task={runningTask} />));

    expect(container.textContent).toBe("Running checks");
    expect(container.querySelector('[data-icon="CircleDot"]')?.getAttribute("color")).toBe(
      "#running",
    );
    expect(container.querySelector("[data-color]")?.getAttribute("data-color")).toBe("#foreground");
  });

  it("renders completed tasks with a success circle check and strikethrough text", () => {
    act(() => root.render(<TaskListRow task={completedTask} />));

    expect(container.querySelector('[data-icon="CircleCheck"]')?.getAttribute("color")).toBe(
      "#success",
    );
    const text = container.querySelector("[data-color]");
    expect(text?.getAttribute("data-color")).toBe("#extra-muted");
    expect(text?.getAttribute("data-decoration")).toBe("line-through");
  });

  it("renders skipped and failed Antigravity steps with distinct icons and tags", () => {
    act(() => root.render(<TaskListRow task={skippedTask} />));
    expect(container.querySelector('[data-icon="CircleMinus"]')?.getAttribute("color")).toBe(
      "#extra-muted",
    );
    expect(container.textContent).toContain("Skipped");

    act(() => root.render(<TaskListRow task={failedTask} />));
    expect(container.querySelector('[data-icon="CircleX"]')?.getAttribute("color")).toBe("#danger");
    expect(container.textContent).toContain("Failed");
  });
});
