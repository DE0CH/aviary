/**
 * @vitest-environment jsdom
 */
import React, { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { StreamItem } from "@/types/stream";
import type { StreamRenderInput, StreamSegmentRenderers, StreamViewportHandle } from "./strategy";

const nativeState = vi.hoisted(() => ({
  scrollToBottomCalls: [] as boolean[],
  stopFollowingCalls: 0,
  startJitterProbeCalls: [] as string[],
  stopJitterProbeCalls: 0,
  lastProps: null as Record<string, unknown> | null,
  siteOrigin: "https://ai.yyc-internal.com" as string | null,
}));

vi.mock("react-native", () => ({
  Platform: { OS: "ios" },
  View: ({ children, testID }: React.PropsWithChildren<{ testID?: string }>) =>
    React.createElement("div", { "data-testid": testID }, children),
}));

vi.mock("@getpaseo/chat-scroll-view", () => ({
  ChatScrollView: React.forwardRef(function MockChatScrollView(
    props: Record<string, unknown> & { children?: React.ReactNode },
    ref: React.ForwardedRef<unknown>,
  ) {
    nativeState.lastProps = props;
    React.useImperativeHandle(ref, () => ({
      scrollToBottom(animated = false) {
        nativeState.scrollToBottomCalls.push(animated);
      },
      stopFollowing() {
        nativeState.stopFollowingCalls += 1;
      },
      scrollToOffset() {},
      async startJitterProbe(targetTestId: string) {
        nativeState.startJitterProbeCalls.push(targetTestId);
      },
      async stopJitterProbe() {
        nativeState.stopJitterProbeCalls += 1;
        return {
          targetId: "tool-call-badge",
          found: true,
          frameCount: 30,
          initialY: 320,
          minY: 320,
          maxY: 320,
          maxFrameToFrameDriftPt: 0,
          maxTotalDriftPt: 0,
          maxOffsetDriftPt: 0,
        };
      },
    }));
    return React.createElement(
      "div",
      { "data-testid": props.testID as string },
      props.children,
    );
  }),
}));

vi.mock("react-native-unistyles", () => ({
  StyleSheet: { create: () => ({}) },
  withUnistyles: (Component: React.ComponentType) => Component,
}));

vi.mock("@/components/ui/loading-spinner", () => ({
  LoadingSpinner: () => React.createElement("span", null, "loading"),
}));

vi.mock("@/keyboard/shift", () => ({
  useKeyboardShift: () => ({ shift: { value: 0 } }),
  useKeyboardStreamInset: () => ({ topInset: 0 }),
}));

vi.mock("@/yyc/site", () => ({
  siteOrigin: () => nativeState.siteOrigin,
}));

vi.mock("@/components/ui/ease-height", () => ({
  EaseHeight: ({ children }: React.PropsWithChildren) =>
    React.createElement(React.Fragment, null, children),
}));

vi.stubGlobal("React", React);
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

import { createNativeStreamStrategy } from "./strategy-native";

function userMessage(index: number): Extract<StreamItem, { kind: "user_message" }> {
  return {
    kind: "user_message",
    id: `message-${index}`,
    text: `Message ${index}`,
    timestamp: new Date(`2026-12-04T00:00:${String(index % 60).padStart(2, "0")}.000Z`),
  };
}

function createRenderers(): StreamSegmentRenderers {
  return {
    renderHistoryVirtualizedRow: (item) => React.createElement("div", { "data-row": item.id }, item.id),
    renderHistoryMountedRow: (item) => React.createElement("div", { "data-row": item.id }, item.id),
    renderLiveHeadRow: (item) => React.createElement("div", { "data-row": item.id }, item.id),
    renderLiveAuxiliary: () => React.createElement("div", { "data-testid": "live-aux" }),
  };
}

function createBaseInput(overrides?: Partial<StreamRenderInput>): StreamRenderInput {
  const viewportRef = { current: null as StreamViewportHandle | null };
  return {
    agentId: "agent-1",
    segments: {
      historyVirtualized: [],
      historyMounted: [userMessage(1)],
      liveHead: [userMessage(2)],
    },
    boundary: {
      hasMountedHistory: true,
      hasVirtualizedHistory: false,
      hasLiveHead: true,
    },
    renderers: createRenderers(),
    listEmptyComponent: null,
    viewportRef,
    routeBottomAnchorRequest: null,
    isAuthoritativeHistoryReady: true,
    onNearBottomChange: vi.fn(),
    onNearHistoryStart: () => false,
    isLoadingOlderHistory: false,
    hasOlderHistory: false,
    olderHistoryProgressKey: null,
    scrollEnabled: true,
    listStyle: undefined,
    baseListContentContainerStyle: undefined,
    forwardListContentContainerStyle: undefined,
    contentMaxWidth: 720,
    ...overrides,
  };
}

describe("createNativeStreamStrategy (top-down ChatScrollView)", () => {
  let container: HTMLElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    nativeState.scrollToBottomCalls = [];
    nativeState.stopFollowingCalls = 0;
    nativeState.startJitterProbeCalls = [];
    nativeState.stopJitterProbeCalls = 0;
    nativeState.lastProps = null;
    nativeState.siteOrigin = "https://ai.yyc-internal.com";
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  it("does not enter a Maximum update depth loop when onNearBottomChange updates parent state", () => {
    const strategy = createNativeStreamStrategy();
    const baseInput = createBaseInput();
    const nearBottomCalls: boolean[] = [];
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});

    try {
      function Host() {
        const [, setNearBottomRecord] = useState<{ value: boolean }>(() => ({ value: true }));
        const onNearBottomChange = React.useCallback((next: boolean) => {
          nearBottomCalls.push(next);
          if (nearBottomCalls.length <= 60) {
            setNearBottomRecord({ value: next });
          }
        }, []);

        return <>{strategy.render({ ...baseInput, onNearBottomChange })}</>;
      }

      act(() => {
        root.render(<Host />);
      });

      expect(errorSpy).not.toHaveBeenCalled();
      expect(nearBottomCalls).toEqual([true]);
    } finally {
      errorSpy.mockRestore();
    }
  });

  it("renders rows in natural chronological top-down order inside chat-row-list", () => {
    const strategy = createNativeStreamStrategy();
    const baseInput = createBaseInput({
      segments: {
        historyVirtualized: [],
        historyMounted: [userMessage(1), userMessage(2)],
        liveHead: [userMessage(3)],
      },
    });

    act(() => {
      root.render(<>{strategy.render(baseInput)}</>);
    });

    const rowList = container.querySelector('[data-testid="chat-row-list"]');
    expect(rowList).not.toBeNull();
    const rowIds = Array.from(rowList!.querySelectorAll("[data-row]")).map((el) =>
      el.getAttribute("data-row"),
    );
    expect(rowIds).toEqual(["message-1", "message-2", "message-3"]);
  });

  it("synchronously bumps detachEpoch and calls native stopFollowing without replacing viewportRef", () => {
    const strategy = createNativeStreamStrategy();
    const viewportRef = { current: null as StreamViewportHandle | null };
    const baseInput = createBaseInput({ viewportRef });

    act(() => {
      root.render(<>{strategy.render(baseInput)}</>);
    });

    const initialHandle = viewportRef.current;
    expect(initialHandle).not.toBeNull();
    expect(nativeState.lastProps?.detachEpoch).toBe(0);

    act(() => {
      viewportRef.current?.stopFollowing("opened-details");
    });

    expect(viewportRef.current).toBe(initialHandle);
    expect(nativeState.stopFollowingCalls).toBe(1);
    expect(nativeState.lastProps?.detachEpoch).toBe(1);
    // Does not start jitter probe on production sites
    expect(nativeState.startJitterProbeCalls).toEqual([]);
  });

  it("bumps followEpoch and invokes native scrollToBottom for manual jumps and route entry", () => {
    const strategy = createNativeStreamStrategy();
    const viewportRef = { current: null as StreamViewportHandle | null };
    const baseInput = createBaseInput({ viewportRef });

    act(() => {
      root.render(<>{strategy.render(baseInput)}</>);
    });

    expect(nativeState.lastProps?.followEpoch).toBe(0);

    act(() => {
      viewportRef.current?.scrollToBottom("jump-to-bottom");
    });
    expect(nativeState.lastProps?.followEpoch).toBe(1);
    expect(nativeState.lastProps?.followAnimated).toBe(true);
    expect(nativeState.scrollToBottomCalls).toEqual([true]);

    act(() => {
      root.render(
        <>
          {strategy.render({
            ...baseInput,
            routeBottomAnchorRequest: {
              agentId: "agent-1",
              reason: "resume",
              requestKey: "resume-1",
            },
          })}
        </>,
      );
    });
    expect(nativeState.lastProps?.followEpoch).toBe(2);
    expect(nativeState.lastProps?.followAnimated).toBe(false);
    expect(nativeState.scrollToBottomCalls).toEqual([true, false]);
  });

  it("deduplicates near-bottom transitions from native top-down scroll events and resets on agent switch", () => {
    const strategy = createNativeStreamStrategy();
    const onNearBottomChange = vi.fn();
    const baseInput = createBaseInput({ onNearBottomChange });

    act(() => {
      root.render(<>{strategy.render(baseInput)}</>);
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(1);
    expect(onNearBottomChange).toHaveBeenLastCalledWith(true);

    const onScroll = nativeState.lastProps?.onScroll as
      | ((event: {
          timeStamp: number;
          nativeEvent: {
            contentOffset: { x: number; y: number };
            contentSize: { width: number; height: number };
            layoutMeasurement: { width: number; height: number };
            timestamp: number;
          };
        }) => void)
      | undefined;

    const scrollEvent = (y: number) => ({
      timeStamp: 1000,
      nativeEvent: {
        contentOffset: { x: 0, y },
        contentSize: { width: 390, height: 1200 },
        layoutMeasurement: { width: 390, height: 700 },
        timestamp: 1000,
      },
    });

    // At bottom (maxOffsetY = 500): stays near bottom without spamming
    act(() => {
      onScroll?.(scrollEvent(500));
      onScroll?.(scrollEvent(490));
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(1);

    // Scrolled up away from bottom (offsetY = 300, distance = 200 > 32)
    act(() => {
      onScroll?.(scrollEvent(300));
      onScroll?.(scrollEvent(200));
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(2);
    expect(onNearBottomChange).toHaveBeenLastCalledWith(false);

    // Back near bottom
    act(() => {
      onScroll?.(scrollEvent(495));
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(3);
    expect(onNearBottomChange).toHaveBeenLastCalledWith(true);

    // Switching agents passes the new sessionKey and resets near-bottom tracking
    act(() => {
      root.render(
        <>
          {strategy.render({
            ...baseInput,
            agentId: "agent-2",
            segments: {
              ...baseInput.segments,
              liveHead: [userMessage(10)],
            },
          })}
        </>,
      );
    });
    expect(nativeState.lastProps?.sessionKey).toBe("agent-2");
    expect(onNearBottomChange).toHaveBeenCalledTimes(4);
    expect(onNearBottomChange).toHaveBeenLastCalledWith(true);
  });

  it("triggers older-history pagination when scrolled near the visual top (offsetY <= 96)", async () => {
    const onNearHistoryStart = vi.fn(() => true);
    const strategy = createNativeStreamStrategy();
    const baseInput = createBaseInput({
      hasOlderHistory: true,
      olderHistoryProgressKey: "page-1",
      onNearHistoryStart,
    });

    act(() => {
      root.render(<>{strategy.render(baseInput)}</>);
    });
    await act(async () => {
      await new Promise((resolve) => requestAnimationFrame(() => resolve(undefined)));
    });

    const onScrollBeginDrag = nativeState.lastProps?.onScrollBeginDrag as (e: unknown) => void;
    const onScroll = nativeState.lastProps?.onScroll as (e: unknown) => void;

    const eventAt = (y: number) => ({
      timeStamp: 1000,
      nativeEvent: {
        contentOffset: { x: 0, y },
        contentSize: { width: 390, height: 2000 },
        layoutMeasurement: { width: 390, height: 700 },
        timestamp: 1000,
      },
    });

    act(() => {
      onScrollBeginDrag(eventAt(400));
      onScroll(eventAt(400));
    });
    expect(onNearHistoryStart).not.toHaveBeenCalled();

    act(() => {
      onScroll(eventAt(40));
    });
    expect(onNearHistoryStart).toHaveBeenCalledTimes(1);
  });
});
