/**
 * @vitest-environment jsdom
 */
import React, { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { StreamItem } from "@/types/stream";
import type { StreamRenderInput, StreamSegmentRenderers, StreamViewportHandle } from "./strategy";
import { useRowAnchor, type RowAnchor } from "./row-anchor";

const nativeState = vi.hoisted(() => ({
  scrollToOffsetCalls: [] as { offset: number; animated?: boolean }[],
  lastFlatListProps: null as Record<string, unknown> | null,
  lastRowAnchor: null as RowAnchor | null,
  sharedValues: [] as { value: unknown }[],
  scrollOffsetSV: { value: 0 },
}));

vi.mock("react-native", () => ({
  Platform: { OS: "ios" },
  View: ({ children, testID }: React.PropsWithChildren<{ testID?: string }>) =>
    React.createElement("div", { "data-testid": testID }, children),
  FlatList: React.forwardRef(function MockFlatList(
    props: Record<string, unknown>,
    ref: React.ForwardedRef<unknown>,
  ) {
    nativeState.lastFlatListProps = props;
    React.useImperativeHandle(ref, () => ({
      scrollToOffset(params: { offset: number; animated?: boolean }) {
        nativeState.scrollToOffsetCalls.push(params);
      },
    }));
    const header = props.ListHeaderComponent as React.ReactNode;
    return React.createElement("div", { "data-testid": props.testID as string }, header);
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
  useKeyboardShift: () => ({ shift: 0 }),
  useKeyboardStreamInset: () => ({
    contentContainerPaddingBottom: 0,
    contentInset: undefined,
  }),
}));

vi.mock("@/components/ui/ease-height", () => ({
  EaseHeight: ({ children }: React.PropsWithChildren) =>
    React.createElement(React.Fragment, null, children),
}));

vi.mock("react-native-reanimated", () => {
  const FlatList = React.forwardRef(function MockAnimatedFlatList(
    props: Record<string, unknown>,
    ref: React.ForwardedRef<unknown>,
  ) {
    nativeState.lastFlatListProps = props;
    React.useImperativeHandle(ref, () => ({
      scrollToOffset(params: { offset: number; animated?: boolean }) {
        nativeState.scrollToOffsetCalls.push(params);
      },
    }));
    const header = props.ListHeaderComponent as React.ReactNode;
    return React.createElement("div", { "data-testid": props.testID as string }, header);
  });

  return {
    default: { FlatList },
    scrollTo: vi.fn(),
    useAnimatedRef: () => {
      const ref = React.useRef<((node: unknown) => void) & { current: unknown } | null>(null);
      if (!ref.current) {
        const fn = ((node: unknown) => {
          fn.current = node;
        }) as ((node: unknown) => void) & { current: unknown };
        fn.current = null;
        ref.current = fn;
      }
      return ref.current;
    },
    useScrollViewOffset: () => {
      const [sv] = React.useState(() => {
        nativeState.scrollOffsetSV = { value: 0 };
        return nativeState.scrollOffsetSV;
      });
      return sv;
    },
    useSharedValue: <T,>(initial: T) => {
      const [sv] = React.useState(() => {
        const created = { value: initial };
        nativeState.sharedValues.push(created);
        return created;
      });
      return sv;
    },
  };
});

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

function RowAnchorCapture() {
  nativeState.lastRowAnchor = useRowAnchor();
  return null;
}

function createRenderers(): StreamSegmentRenderers {
  return {
    renderHistoryVirtualizedRow: (item) => React.createElement("div", null, item.id),
    renderHistoryMountedRow: (item) => React.createElement("div", null, item.id),
    renderLiveHeadRow: (item) => React.createElement("div", null, item.id),
    renderLiveAuxiliary: () => React.createElement(RowAnchorCapture),
  };
}

function createBaseInput(
  overrides?: Partial<StreamRenderInput>,
): StreamRenderInput {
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

describe("createNativeStreamStrategy", () => {
  let container: HTMLElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    nativeState.scrollToOffsetCalls = [];
    nativeState.lastFlatListProps = null;
    nativeState.lastRowAnchor = null;
    nativeState.sharedValues = [];
    nativeState.scrollOffsetSV = { value: 0 };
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
          // Cap updates so a regression fails fast instead of hanging act().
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
      expect(nativeState.scrollToOffsetCalls).toHaveLength(1);
      expect(nearBottomCalls).toEqual([true]);
    } finally {
      errorSpy.mockRestore();
    }
  });

  it("does not re-run prepareForStickyContentChange or churn viewportRef on unrelated re-renders", () => {
    const strategy = createNativeStreamStrategy();
    const viewportRef = { current: null as StreamViewportHandle | null };
    const onNearBottomChange = vi.fn();
    const baseInput = createBaseInput({ viewportRef, onNearBottomChange });

    act(() => {
      root.render(<>{strategy.render(baseInput)}</>);
    });

    expect(nativeState.scrollToOffsetCalls).toHaveLength(1);
    const initialHandle = viewportRef.current;
    expect(initialHandle).not.toBeNull();

    // Toggling row anchoring re-renders NativeStreamViewport without changing historyRows/liveHead.
    // It must NOT fire prepareForStickyContentChange -> scrollToBottom or replace viewportRef.
    act(() => {
      nativeState.lastRowAnchor?.beginAnchor();
    });
    expect(nativeState.scrollToOffsetCalls).toHaveLength(1);
    expect(viewportRef.current).toBe(initialHandle);

    act(() => {
      nativeState.lastRowAnchor?.endAnchor();
    });
    expect(nativeState.scrollToOffsetCalls).toHaveLength(1);
    expect(viewportRef.current).toBe(initialHandle);

    // Re-rendering with a new liveHead item DOES trigger sticky bottom scroll,
    // without emitting redundant onNearBottomChange(true) updates.
    act(() => {
      root.render(
        <>
          {strategy.render({
            ...baseInput,
            segments: {
              ...baseInput.segments,
              liveHead: [...baseInput.segments.liveHead, userMessage(3)],
            },
          })}
        </>,
      );
    });
    expect(nativeState.scrollToOffsetCalls).toHaveLength(2);
    expect(onNearBottomChange).toHaveBeenCalledTimes(1);
    expect(onNearBottomChange).toHaveBeenCalledWith(true);
  });

  it("deduplicates repeated near-bottom notifications but reports real transitions and agent switches", () => {
    const strategy = createNativeStreamStrategy();
    const onNearBottomChange = vi.fn();
    const baseInput = createBaseInput({ onNearBottomChange });

    act(() => {
      root.render(<>{strategy.render(baseInput)}</>);
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(1);
    expect(onNearBottomChange).toHaveBeenLastCalledWith(true);

    const onScroll = nativeState.lastFlatListProps?.onScroll as
      | ((event: {
          nativeEvent: {
            contentOffset: { x: number; y: number };
            contentSize: { width: number; height: number };
            layoutMeasurement: { width: number; height: number };
          };
        }) => void)
      | undefined;

    const scrollEvent = (y: number) => ({
      nativeEvent: {
        contentOffset: { x: 0, y },
        contentSize: { width: 390, height: 1200 },
        layoutMeasurement: { width: 390, height: 700 },
      },
    });

    // Repeated near-bottom scroll frames do not spam parent state updates
    act(() => {
      onScroll?.(scrollEvent(0));
      onScroll?.(scrollEvent(4));
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(1);

    // Scrolling away notifies once with false
    act(() => {
      onScroll?.(scrollEvent(120));
      onScroll?.(scrollEvent(180));
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(2);
    expect(onNearBottomChange).toHaveBeenLastCalledWith(false);

    // Returning near bottom notifies once with true
    act(() => {
      onScroll?.(scrollEvent(0));
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(3);
    expect(onNearBottomChange).toHaveBeenLastCalledWith(true);

    // Switching agents resets the deduplication tracker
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
    expect(onNearBottomChange).toHaveBeenCalledTimes(4);
    expect(onNearBottomChange).toHaveBeenLastCalledWith(true);
  });

  it("keeps viewportRef stable and avoids spurious prepareForStickyContentChange across mode transitions", () => {
    const strategy = createNativeStreamStrategy();
    const viewportRef = { current: null as StreamViewportHandle | null };
    const baseInput = createBaseInput({ viewportRef });

    act(() => {
      root.render(<>{strategy.render(baseInput)}</>);
    });

    const initialHandle = viewportRef.current;
    expect(initialHandle).not.toBeNull();
    expect(nativeState.scrollToOffsetCalls).toHaveLength(1);

    // Detaching updates bottomAnchorController.mode, which must not churn viewportRef
    // or spuriously invoke prepareForStickyContentChange.
    act(() => {
      viewportRef.current?.stopFollowing("opened-details");
    });
    expect(viewportRef.current).toBe(initialHandle);
    expect(nativeState.scrollToOffsetCalls).toHaveLength(1);
  });

  it("clears stuck dragging state, seeds anchorOffset on UI thread, and aligns scrollTo by 1 frame", async () => {
    const reanimated = await import("react-native-reanimated");
    const scrollToSpy = vi.mocked(reanimated.scrollTo);
    scrollToSpy.mockClear();
    const flushRaf = () =>
      act(async () => {
        await new Promise((resolve) => requestAnimationFrame(() => resolve(undefined)));
      });

    const strategy = createNativeStreamStrategy();
    const baseInput = createBaseInput();
    act(() => {
      root.render(<>{strategy.render(baseInput)}</>);
    });

    const onScrollBeginDrag = nativeState.lastFlatListProps?.onScrollBeginDrag as (e: unknown) => void;
    const onScroll = nativeState.lastFlatListProps?.onScroll as (e: unknown) => void;
    const onMomentumScrollBegin = nativeState.lastFlatListProps?.onMomentumScrollBegin as () => void;
    const onLayout = nativeState.lastFlatListProps?.onLayout as (e: unknown) => void;
    const onContentSizeChange = nativeState.lastFlatListProps?.onContentSizeChange as (
      w: number,
      h: number,
    ) => void;

    act(() => {
      onLayout({ nativeEvent: { layout: { width: 390, height: 700 } } });
      onContentSizeChange(390, 2000);
      // User drags to y=420 and enters momentum, then taps a thinking block before onMomentumScrollEnd fires.
      onScrollBeginDrag({
        timeStamp: 100,
        nativeEvent: { contentOffset: { x: 0, y: 100 }, contentSize: { width: 390, height: 2000 }, layoutMeasurement: { width: 390, height: 700 } },
      });
      // UI thread scrollOffset tracks live at 420 even if JS scrollOffsetYRef lags at 380.
      nativeState.scrollOffsetSV.value = 420;
      onScroll({
        timeStamp: 150,
        nativeEvent: { contentOffset: { x: 0, y: 380 }, contentSize: { width: 390, height: 2000 }, layoutMeasurement: { width: 390, height: 700 } },
      });
      onMomentumScrollBegin();
    });

    // Non-tap beginAnchor (e.g. remount/relayout during active drag) must NOT clear the drag guard.
    act(() => {
      nativeState.lastRowAnchor?.beginAnchor();
      nativeState.lastRowAnchor?.keepTop(50);
      nativeState.lastRowAnchor?.endAnchor();
    });
    await flushRaf();
    expect(scrollToSpy).not.toHaveBeenCalled();

    // Explicit user tap clears stuck momentum and seeds anchorOffset from live UI-thread scrollOffset (420).
    // scrollTo is deferred by 1 frame so it lands in lockstep with Fabric's ShadowTree height commit.
    act(() => {
      nativeState.lastRowAnchor?.beginAnchor({ userTap: true });
      nativeState.lastRowAnchor?.keepTop(50);
    });
    expect(scrollToSpy).not.toHaveBeenCalled();
    await flushRaf();
    expect(scrollToSpy).toHaveBeenCalledTimes(1);
    expect(scrollToSpy).toHaveBeenLastCalledWith(expect.anything(), 0, 470, false);

    // keepTopUnlessAtBottom anchors when scrolled up (> 8), and stays at 0 when at the bottom (<= 8).
    act(() => {
      nativeState.lastRowAnchor?.keepTopUnlessAtBottom(30);
    });
    await flushRaf();
    expect(scrollToSpy).toHaveBeenLastCalledWith(expect.anything(), 0, 500, false);

    act(() => {
      nativeState.lastRowAnchor?.endAnchor();
      nativeState.scrollOffsetSV.value = 0;
      onScroll({
        timeStamp: 200,
        nativeEvent: { contentOffset: { x: 0, y: 0 }, contentSize: { width: 390, height: 2080 }, layoutMeasurement: { width: 390, height: 700 } },
      });
      nativeState.lastRowAnchor?.beginAnchor({ userTap: true });
      nativeState.lastRowAnchor?.keepTopUnlessAtBottom(40);
    });
    await flushRaf();
    // No extra scrollTo when at offset 0 for revealInPlace
    expect(scrollToSpy).toHaveBeenCalledTimes(2);
  });

  it("avoids rubber-band overscroll on short flexGrow:1 lists and defers near-bottom updates while anchoring", async () => {
    const reanimated = await import("react-native-reanimated");
    const scrollToSpy = vi.mocked(reanimated.scrollTo);
    scrollToSpy.mockClear();
    const flushRaf = () =>
      act(async () => {
        await new Promise((resolve) => requestAnimationFrame(() => resolve(undefined)));
      });

    const onNearBottomChange = vi.fn();
    const strategy = createNativeStreamStrategy();
    const baseInput = createBaseInput({ onNearBottomChange });
    act(() => {
      root.render(<>{strategy.render(baseInput)}</>);
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(1);
    expect(onNearBottomChange).toHaveBeenLastCalledWith(true);

    const onLayout = nativeState.lastFlatListProps?.onLayout as (e: unknown) => void;
    const onContentSizeChange = nativeState.lastFlatListProps?.onContentSizeChange as (w: number, h: number) => void;
    const onScroll = nativeState.lastFlatListProps?.onScroll as (e: unknown) => void;

    // Short conversation: flexGrow:1 reports contentHeight === viewportHeight (700)
    act(() => {
      onLayout({ nativeEvent: { layout: { width: 390, height: 700 } } });
      onContentSizeChange(390, 700);
      nativeState.scrollOffsetSV.value = 0;
      nativeState.lastRowAnchor?.beginAnchor({ userTap: true });
      nativeState.lastRowAnchor?.keepTop(180);
    });
    await flushRaf();
    // Must NOT blindly add +180 to flexGrow-inflated 700 and drive scrollTo(0, 180)
    expect(scrollToSpy).not.toHaveBeenCalled();

    // Mid-spring scroll events must defer onNearBottomChange until endAnchor() releases
    act(() => {
      onScroll({
        timeStamp: 300,
        nativeEvent: {
          contentOffset: { x: 0, y: 120 },
          contentSize: { width: 390, height: 1200 },
          layoutMeasurement: { width: 390, height: 700 },
        },
      });
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(1);

    act(() => {
      nativeState.lastRowAnchor?.endAnchor();
    });
    expect(onNearBottomChange).toHaveBeenCalledTimes(2);
    expect(onNearBottomChange).toHaveBeenLastCalledWith(false);
  });
});
