import {
  Fragment,
  type ReactElement,
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  FlatList,
  Platform,
  View,
  type LayoutChangeEvent,
  type ListRenderItemInfo,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
  type ViewStyle,
} from "react-native";
import { withUnistyles } from "react-native-unistyles";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import type { StreamItem } from "@/types/stream";
import type { Theme } from "@/styles/theme";
import { useStableEvent } from "@/hooks/use-stable-event";
import { useKeyboardStreamInset } from "@/keyboard/shift";
import { shouldAnimateNativeScrollToBottom } from "./native-scroll-animation";
import { useRevisedHistoryRows } from "./history-row-revision";
import { useBottomAnchorController } from "./bottom-anchor-controller";
import { useScrollKeyboardDismiss } from "./scroll-keyboard-dismiss/use-scroll-keyboard-dismiss";
import type { StreamRenderInput, StreamStrategy, StreamViewportHandle } from "./strategy";
import {
  createStreamStrategy,
  isNearBottomForStreamRenderStrategy,
  resolveBottomAnchorTransportBehavior,
} from "./strategy";
import {
  abandonHistoryStartPaginationRequest,
  createHistoryStartPaginationState,
  evaluateHistoryStartPagination,
  isHistoryStartLoadingOperation,
  rearmHistoryStartPagination,
  settleHistoryStartPagination,
  type HistoryStartPaginationInput,
  type HistoryStartPaginationTransition,
} from "./history-start-pagination";
import { useStreamTopOverlayInset } from "./top-overlay";
import { EaseHeight } from "@/components/ui/ease-height";
import { nextAnchoredScrollOffset } from "@/components/ui/ease-height-motion";
import Animated, {
  scrollTo,
  useAnimatedRef,
  useScrollViewOffset,
  useSharedValue,
} from "react-native-reanimated";
import { RowAnchorContext, type RowAnchor } from "./row-anchor";
import {
  createHistoryStartSettleScheduler,
  type HistoryStartSettleScheduler,
} from "./history-start-settle-scheduler";

const DEFAULT_MAINTAIN_VISIBLE_CONTENT_POSITION = Object.freeze({
  minIndexForVisible: 0,
  autoscrollToTopThreshold: 0,
});

const ThemedLoadingSpinner = withUnistyles(LoadingSpinner);
const foregroundMutedColorMapping = (theme: Theme) => ({
  color: theme.colors.foregroundMuted,
});
const historyStartSlotStyle: ViewStyle = {
  alignItems: "center",
  justifyContent: "center",
  height: 32,
  flexShrink: 0,
};
const HISTORY_START_SETTLE_FRAMES = 2;
const NATIVE_STREAM_WINDOW_SIZE = 7;

function keyExtractor(item: { id: string }): string {
  return item.id;
}

function NativeStreamViewport(props: StreamRenderInput & { strategy: StreamStrategy }) {
  const {
    agentId,
    segments,
    historyRowRevision,
    liveHeadRowRevision,
    boundary,
    renderers,
    listEmptyComponent,
    viewportRef,
    routeBottomAnchorRequest,
    isAuthoritativeHistoryReady,
    onNearBottomChange,
    onNearHistoryStart,
    isLoadingOlderHistory,
    hasOlderHistory,
    olderHistoryProgressKey,
    scrollEnabled,
    listStyle,
    baseListContentContainerStyle,
    strategy,
  } = props;
  const { renderHistoryMountedRow, renderLiveHeadRow, renderLiveAuxiliary } = renderers;
  const flatListRef = useRef<FlatList<StreamItem>>(null);
  // the same list for the UI thread: a row that grows keeps its top still (row-anchor.tsx)
  const animatedListRef = useAnimatedRef<FlatList<StreamItem>>();
  const scrollOffset = useScrollViewOffset(animatedListRef);
  const anchorOffset = useSharedValue<number | null>(null);
  const scrollGenSV = useSharedValue(0);
  const isUserDraggingSV = useSharedValue(false);
  const contentHeightSV = useSharedValue(0);
  const viewportHeightSV = useSharedValue(0);
  const activeAnchorsRef = useRef(0);
  const pendingNearBottomRef = useRef<boolean | null>(null);
  const [isRowAnchoring, setIsRowAnchoring] = useState(false);
  const setListRef = useCallback(
    (list: FlatList<StreamItem> | null) => {
      flatListRef.current = list;
      animatedListRef(list);
    },
    [animatedListRef],
  );
  const streamViewportMetricsRef = useRef({
    containerKey: "native-virtualized",
    contentHeight: 0,
    viewportWidth: 0,
    viewportHeight: 0,
    offsetY: 0,
    viewportMeasuredForKey: null as string | null,
    contentMeasuredForKey: null as string | null,
  });
  const scrollOffsetYRef = useRef(0);
  const isUserScrollActiveRef = useRef(false);
  const scrollKeyboardDismiss = useScrollKeyboardDismiss();
  const streamKeyboardInset = useKeyboardStreamInset();
  const userScrollEndFrameIdRef = useRef<number | null>(null);
  const programmaticScrollEventBudgetRef = useRef(0);
  const isNativeViewportSettlingRef = useRef(false);
  const nativeViewportSettlingFrameIdRef = useRef<number | null>(null);
  const historyStartReadyRef = useRef(false);
  const [historyStartPaginationState, setHistoryStartPaginationState] = useState(
    createHistoryStartPaginationState,
  );
  const historyStartPaginationStateRef = useRef(historyStartPaginationState);
  const historyStartSettleSchedulerRef = useRef<HistoryStartSettleScheduler | null>(null);

  const historyItems = useMemo(() => {
    if (segments.historyVirtualized.length === 0) {
      return segments.historyMounted;
    }
    return [...segments.historyVirtualized, ...segments.historyMounted];
  }, [segments.historyMounted, segments.historyVirtualized]);
  const historyRows = useRevisedHistoryRows(historyItems, historyRowRevision);
  const getHistoryStartPaginationInput = useStableEvent((): HistoryStartPaginationInput => {
    const metrics = streamViewportMetricsRef.current;
    const hasMeasuredViewport =
      metrics.viewportMeasuredForKey === metrics.containerKey &&
      metrics.contentMeasuredForKey === metrics.containerKey;
    return {
      distanceFromHistoryStart: metrics.contentHeight - metrics.viewportHeight - metrics.offsetY,
      hasOlderHistory,
      isLoadingOlderHistory,
      isReady: historyStartReadyRef.current && hasMeasuredViewport,
      progressKey: olderHistoryProgressKey,
    };
  });
  const applyHistoryStartPaginationTransition = useStableEvent(
    (transition: HistoryStartPaginationTransition) => {
      const previousState = historyStartPaginationStateRef.current;
      historyStartPaginationStateRef.current = transition.state;
      if (transition.state !== previousState) {
        setHistoryStartPaginationState(transition.state);
      }
      if (transition.shouldLoad) {
        const requestedProgressKey = olderHistoryProgressKey;
        if (requestedProgressKey === null) {
          return;
        }
        void (async () => {
          const started = await onNearHistoryStart();
          if (started === true) {
            return;
          }
          applyHistoryStartPaginationTransition({
            state: abandonHistoryStartPaginationRequest(
              historyStartPaginationStateRef.current,
              requestedProgressKey,
            ),
            shouldLoad: false,
          });
        })();
      }
    },
  );
  const evaluateHistoryStart = useStableEvent(() => {
    const transition = evaluateHistoryStartPagination(
      historyStartPaginationStateRef.current,
      getHistoryStartPaginationInput(),
    );
    applyHistoryStartPaginationTransition(transition);
  });
  const scheduleHistoryStartSettle = useStableEvent(() => {
    let scheduler = historyStartSettleSchedulerRef.current;
    if (!scheduler) {
      scheduler = createHistoryStartSettleScheduler({
        settleFrames: HISTORY_START_SETTLE_FRAMES,
        requestFrame: requestAnimationFrame,
        cancelFrame: cancelAnimationFrame,
        isSettling: () => historyStartPaginationStateRef.current.status === "settling",
        isLoading: () => getHistoryStartPaginationInput().isLoadingOlderHistory,
        onSettle: () => {
          const transition = settleHistoryStartPagination(
            historyStartPaginationStateRef.current,
            getHistoryStartPaginationInput(),
          );
          applyHistoryStartPaginationTransition(transition);
        },
      });
      historyStartSettleSchedulerRef.current = scheduler;
    }
    scheduler.schedule();
  });

  const clearNativeViewportSettling = useCallback(() => {
    if (nativeViewportSettlingFrameIdRef.current !== null) {
      cancelAnimationFrame(nativeViewportSettlingFrameIdRef.current);
      nativeViewportSettlingFrameIdRef.current = null;
    }
  }, []);

  const clearPendingUserScrollEnd = useCallback(() => {
    if (userScrollEndFrameIdRef.current !== null) {
      cancelAnimationFrame(userScrollEndFrameIdRef.current);
      userScrollEndFrameIdRef.current = null;
    }
  }, []);

  const markNativeViewportSettling = useCallback(() => {
    clearNativeViewportSettling();
    isNativeViewportSettlingRef.current = true;
    let remainingFrames = 4;
    const tick = () => {
      if (remainingFrames <= 0) {
        nativeViewportSettlingFrameIdRef.current = null;
        isNativeViewportSettlingRef.current = false;
        return;
      }
      remainingFrames -= 1;
      nativeViewportSettlingFrameIdRef.current = requestAnimationFrame(tick);
    };
    nativeViewportSettlingFrameIdRef.current = requestAnimationFrame(tick);
  }, [clearNativeViewportSettling]);

  const getBottomAnchorTransportBehavior = useCallback(
    () =>
      resolveBottomAnchorTransportBehavior({
        strategy,
        isViewportSettling: isNativeViewportSettlingRef.current,
      }),
    [strategy],
  );

  const lastReportedNearBottomRef = useRef<boolean | null>(null);
  const reportNearBottomChange = useCallback(
    (nextNearBottom: boolean) => {
      if (lastReportedNearBottomRef.current === nextNearBottom) {
        return;
      }
      lastReportedNearBottomRef.current = nextNearBottom;
      onNearBottomChange(nextNearBottom);
    },
    [onNearBottomChange],
  );

  const scrollToBottom = useCallback(
    (animated: boolean) => {
      anchorOffset.value = null;
      scrollGenSV.value += 1;
      pendingNearBottomRef.current = null;
      programmaticScrollEventBudgetRef.current = 3;
      flatListRef.current?.scrollToOffset({
        offset: 0,
        animated:
          animated &&
          shouldAnimateNativeScrollToBottom({
            offsetY: scrollOffsetYRef.current,
            viewportHeight: streamViewportMetricsRef.current.viewportHeight,
            windowSize: NATIVE_STREAM_WINDOW_SIZE,
          }),
      });
      scrollOffsetYRef.current = 0;
      streamViewportMetricsRef.current = {
        ...streamViewportMetricsRef.current,
        offsetY: 0,
      };
      reportNearBottomChange(true);
    },
    [anchorOffset, reportNearBottomChange, scrollGenSV],
  );

  const bottomAnchorController = useBottomAnchorController({
    agentId,
    routeRequest: routeBottomAnchorRequest,
    isAuthoritativeHistoryReady,
    renderStrategy: "inverted-stream",
    getTransportBehavior: getBottomAnchorTransportBehavior,
    getMeasurementState: () => streamViewportMetricsRef.current,
    isNearBottom: () => {
      const metrics = streamViewportMetricsRef.current;
      return isNearBottomForStreamRenderStrategy({
        strategy,
        offsetY: metrics.offsetY,
        threshold: 32,
        contentHeight: metrics.contentHeight,
        viewportHeight: metrics.viewportHeight,
      });
    },
    scrollToBottom,
  });
  const {
    prepareForStickyContentChange,
    prepareForStickyViewportChange,
    requestLocalAnchor,
    stopFollowing,
  } = bottomAnchorController;
  // Android's maintainVisibleContentPosition ignores the list inversion transform and
  // fights the controller's offset-zero correction while the live header grows.
  // Also pause it on iOS while a row is actively animating open/closed under rowAnchor.keepTop:
  // otherwise iOS's RCTScrollViewComponentView double-adjusts contentOffset.y for rows in
  // ListHeaderComponent (segments.liveHead) or partially below the fold.
  const maintainVisibleContentPosition =
    isRowAnchoring || (Platform.OS === "android" && bottomAnchorController.mode === "sticky-bottom")
      ? undefined
      : DEFAULT_MAINTAIN_VISIBLE_CONTENT_POSITION;
  const topOverlayInset = useStreamTopOverlayInset();
  // The list is inverted, so its content's bottom padding is the visual top.
  const listContentContainerStyle = useMemo(
    () => [
      baseListContentContainerStyle,
      {
        paddingBottom: streamKeyboardInset.contentContainerPaddingBottom + topOverlayInset,
      },
    ],
    [
      baseListContentContainerStyle,
      streamKeyboardInset.contentContainerPaddingBottom,
      topOverlayInset,
    ],
  );
  const listInsetProps = useMemo(
    () =>
      streamKeyboardInset.contentInset
        ? {
            automaticallyAdjustContentInsets: false,
            automaticallyAdjustsScrollIndicatorInsets: false,
            contentInsetAdjustmentBehavior: "never" as const,
            contentInset: streamKeyboardInset.contentInset,
            scrollIndicatorInsets: streamKeyboardInset.contentInset,
          }
        : {},
    [streamKeyboardInset.contentInset],
  );

  useEffect(() => {
    streamViewportMetricsRef.current = {
      containerKey: "native-virtualized",
      contentHeight: 0,
      viewportWidth: 0,
      viewportHeight: 0,
      offsetY: 0,
      viewportMeasuredForKey: null,
      contentMeasuredForKey: null,
    };
    scrollOffsetYRef.current = 0;
    lastReportedNearBottomRef.current = null;
    pendingNearBottomRef.current = null;
    isUserScrollActiveRef.current = false;
    isUserDraggingSV.value = false;
    anchorOffset.value = null;
    scrollGenSV.value += 1;
    contentHeightSV.value = 0;
    viewportHeightSV.value = 0;
    activeAnchorsRef.current = 0;
    setIsRowAnchoring(false);
    clearPendingUserScrollEnd();
    clearNativeViewportSettling();
    isNativeViewportSettlingRef.current = false;
    historyStartReadyRef.current = false;
    if (historyStartPaginationStateRef.current.status !== "dormant") {
      const initialHistoryStartState = createHistoryStartPaginationState();
      historyStartPaginationStateRef.current = initialHistoryStartState;
      setHistoryStartPaginationState(initialHistoryStartState);
    }
    const frame = requestAnimationFrame(() => {
      historyStartReadyRef.current = true;
      evaluateHistoryStart();
    });
    return () => {
      cancelAnimationFrame(frame);
      clearPendingUserScrollEnd();
      historyStartSettleSchedulerRef.current?.cancel();
      historyStartSettleSchedulerRef.current = null;
    };
  }, [
    agentId,
    anchorOffset,
    clearNativeViewportSettling,
    clearPendingUserScrollEnd,
    contentHeightSV,
    evaluateHistoryStart,
    isUserDraggingSV,
    scrollGenSV,
    viewportHeightSV,
  ]);

  useEffect(() => () => clearNativeViewportSettling(), [clearNativeViewportSettling]);

  useEffect(() => {
    prepareForStickyContentChange();
  }, [historyRows, prepareForStickyContentChange, segments.liveHead]);

  useEffect(() => {
    const handle: StreamViewportHandle = {
      scrollToBottom: (reason = "jump-to-bottom") => {
        requestLocalAnchor({
          agentId,
          reason,
        });
      },
      prepareForViewportChange: () => {
        prepareForStickyViewportChange();
        markNativeViewportSettling();
      },
      stopFollowing: (hint) => stopFollowing(hint),
    };
    viewportRef.current = handle;
    return () => {
      if (viewportRef.current === handle) {
        viewportRef.current = null;
      }
    };
  }, [
    agentId,
    markNativeViewportSettling,
    prepareForStickyViewportChange,
    requestLocalAnchor,
    stopFollowing,
    viewportRef,
  ]);

  const isScrollEventNearBottom = useStableEvent(
    (event: NativeSyntheticEvent<NativeScrollEvent>) => {
      const { contentOffset, contentSize, layoutMeasurement } = event.nativeEvent;
      return isNearBottomForStreamRenderStrategy({
        strategy,
        offsetY: contentOffset.y,
        threshold: 32,
        contentHeight: contentSize.height,
        viewportHeight: layoutMeasurement.height,
      });
    },
  );

  const handleScroll = useStableEvent((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const { contentOffset, contentSize, layoutMeasurement } = event.nativeEvent;
    const previousOffsetY = scrollOffsetYRef.current;
    scrollOffsetYRef.current = contentOffset.y;
    scrollKeyboardDismiss.onScroll(event);

    streamViewportMetricsRef.current = {
      contentHeight: Math.max(0, contentSize.height),
      viewportWidth: Math.max(0, layoutMeasurement.width),
      viewportHeight: Math.max(0, layoutMeasurement.height),
      containerKey: "native-virtualized",
      offsetY: contentOffset.y,
      viewportMeasuredForKey: "native-virtualized",
      contentMeasuredForKey: "native-virtualized",
    };

    const nearBottom = isScrollEventNearBottom(event);
    if (activeAnchorsRef.current > 0) {
      pendingNearBottomRef.current = nearBottom;
    } else {
      pendingNearBottomRef.current = null;
      reportNearBottomChange(nearBottom);
    }

    evaluateHistoryStart();

    if (
      !isUserScrollActiveRef.current &&
      (activeAnchorsRef.current > 0 ||
        (programmaticScrollEventBudgetRef.current > 0 && contentOffset.y <= 8))
    ) {
      if (programmaticScrollEventBudgetRef.current > 0) {
        programmaticScrollEventBudgetRef.current -= 1;
      }
    } else {
      programmaticScrollEventBudgetRef.current = 0;
      bottomAnchorController.handleScrollNearBottomChange({
        nextIsNearBottom: nearBottom,
        scrollDelta: contentOffset.y - previousOffsetY,
      });
    }
  });

  const handleScrollBeginDrag = useStableEvent((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    clearPendingUserScrollEnd();
    isUserScrollActiveRef.current = true;
    isUserDraggingSV.value = true;
    anchorOffset.value = null;
    scrollGenSV.value += 1;
    scrollKeyboardDismiss.onScrollBeginDrag(event);
    bottomAnchorController.beginUserScroll();
    const rearmed = rearmHistoryStartPagination(historyStartPaginationStateRef.current);
    if (rearmed !== historyStartPaginationStateRef.current) {
      historyStartPaginationStateRef.current = rearmed;
      setHistoryStartPaginationState(rearmed);
      evaluateHistoryStart();
    }
  });

  // Defer drag end so momentum can take ownership, but capture the terminal
  // gesture position now because layout may move the viewport in the meantime.
  const handleScrollEndDrag = useStableEvent((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const isNearBottom = isScrollEventNearBottom(event);
    scrollKeyboardDismiss.onScrollEndDrag(event);

    clearPendingUserScrollEnd();
    userScrollEndFrameIdRef.current = requestAnimationFrame(() => {
      userScrollEndFrameIdRef.current = null;
      isUserScrollActiveRef.current = false;
      isUserDraggingSV.value = false;
      bottomAnchorController.endUserScroll({ isNearBottom });
    });
  });

  const handleMomentumScrollBegin = useStableEvent(() => {
    clearPendingUserScrollEnd();
  });

  const handleMomentumScrollEnd = useStableEvent(
    (event: NativeSyntheticEvent<NativeScrollEvent>) => {
      // Android can emit momentum-end after a programmatic anchor correction.
      // Only momentum that still owns the user gesture may settle scroll intent.
      if (!isUserScrollActiveRef.current) {
        return;
      }
      const isNearBottom = isScrollEventNearBottom(event);
      clearPendingUserScrollEnd();
      isUserScrollActiveRef.current = false;
      isUserDraggingSV.value = false;
      bottomAnchorController.endUserScroll({ isNearBottom });
    },
  );

  const handleListLayout = useStableEvent((event: LayoutChangeEvent) => {
    const previousViewportWidth = streamViewportMetricsRef.current.viewportWidth;
    const previousViewportHeight = streamViewportMetricsRef.current.viewportHeight;
    const viewportWidth = Math.max(0, event.nativeEvent.layout.width);
    const viewportHeight = Math.max(0, event.nativeEvent.layout.height);
    viewportHeightSV.value = viewportHeight;
    const viewportChanged =
      (previousViewportWidth > 0 && previousViewportWidth !== viewportWidth) ||
      (previousViewportHeight > 0 && previousViewportHeight !== viewportHeight);
    streamViewportMetricsRef.current = {
      ...streamViewportMetricsRef.current,
      containerKey: "native-virtualized",
      viewportWidth,
      viewportHeight,
      viewportMeasuredForKey: "native-virtualized",
    };
    if (viewportChanged) {
      markNativeViewportSettling();
    }
    bottomAnchorController.handleViewportMetricsChange({
      previousViewportWidth,
      viewportWidth,
      previousViewportHeight,
      viewportHeight,
    });
    evaluateHistoryStart();
  });

  const handleContentSizeChange = useStableEvent((_width: number, height: number) => {
    const previousContentHeight = streamViewportMetricsRef.current.contentHeight;
    const nextContentHeight = Math.max(0, height);
    if (
      activeAnchorsRef.current === 0 ||
      (contentHeightSV.value <= viewportHeightSV.value + 1 &&
        nextContentHeight > viewportHeightSV.value + 1)
    ) {
      contentHeightSV.value = nextContentHeight;
    }
    streamViewportMetricsRef.current = {
      ...streamViewportMetricsRef.current,
      containerKey: "native-virtualized",
      contentHeight: nextContentHeight,
      contentMeasuredForKey: "native-virtualized",
    };
    if (activeAnchorsRef.current === 0) {
      bottomAnchorController.handleContentSizeChange({
        previousContentHeight,
        contentHeight: nextContentHeight,
      });
    }
    evaluateHistoryStart();
    if (historyStartPaginationStateRef.current.status === "settling") {
      scheduleHistoryStartSettle();
    }
  });

  useEffect(() => {
    evaluateHistoryStart();
    if (historyStartPaginationStateRef.current.status === "settling") {
      scheduleHistoryStartSettle();
    }
  }, [
    evaluateHistoryStart,
    hasOlderHistory,
    isLoadingOlderHistory,
    olderHistoryProgressKey,
    scheduleHistoryStartSettle,
  ]);

  const renderItem = useStableEvent(
    ({ item, index }: ListRenderItemInfo<StreamItem>): ReactElement | null => {
      const rendered = renderHistoryMountedRow(item, index, historyItems);
      return (rendered ?? null) as ReactElement | null;
    },
  );

  // Rows the list draws in its first commit for this conversation were already there; later ones arrive while the
  // person watches, and rise in (LiveRow).
  const watchingRef = useRef(false);
  useEffect(() => {
    watchingRef.current = true;
    return () => {
      watchingRef.current = false;
    };
  }, [agentId]);

  const rowAnchor = useMemo<RowAnchor>(
    () => ({
      beginAnchor: (options) => {
        activeAnchorsRef.current += 1;
        if (activeAnchorsRef.current === 1) {
          if (options?.userTap) {
            // An explicit tap on an expandable row proves the user is not dragging, even if iOS
            // skipped onMomentumScrollEnd after an interrupted fling. Non-tap mounts/relayouts
            // (e.g. FlatList remounting an already-expanded cell during scroll) must NEVER clear
            // the drag guard or hijack scroll position.
            clearPendingUserScrollEnd();
            isUserScrollActiveRef.current = false;
            isUserDraggingSV.value = false;
          } else if (isUserScrollActiveRef.current) {
            return;
          }
          const metrics = streamViewportMetricsRef.current;
          if (metrics.contentHeight > 0) {
            contentHeightSV.value = metrics.contentHeight;
          }
          if (metrics.viewportHeight > 0) {
            viewportHeightSV.value = metrics.viewportHeight;
          }
          // Leave anchorOffset null so the UI thread seeds it from live scrollOffset.value on the
          // first keepTop/keepTopUnlessAtBottom tick rather than a stale JS scrollOffsetYRef.
          anchorOffset.value = null;
          setIsRowAnchoring(true);
        }
      },
      endAnchor: () => {
        activeAnchorsRef.current = Math.max(0, activeAnchorsRef.current - 1);
        if (activeAnchorsRef.current === 0) {
          anchorOffset.value = null;
          setIsRowAnchoring(false);
          if (pendingNearBottomRef.current !== null) {
            const deferredNearBottom = pendingNearBottomRef.current;
            pendingNearBottomRef.current = null;
            reportNearBottomChange(deferredNearBottom);
          }
        }
      },
      keepTop: (delta: number) => {
        "worklet";
        if (isUserDraggingSV.value) {
          anchorOffset.value = null;
          return;
        }
        const base =
          anchorOffset.value === null ? Math.max(0, scrollOffset.value) : anchorOffset.value;
        // Only track UI-thread height growth when the list already overflows the viewport.
        // On short conversations, contentContainerStyle.flexGrow:1 inflates contentHeight to
        // viewportHeight even while real content is shorter; blindly adding delta would push
        // scrollTo into rubber-band overscroll.
        if (contentHeightSV.value > viewportHeightSV.value + 1) {
          contentHeightSV.value = Math.max(0, contentHeightSV.value + delta);
        }
        const next = nextAnchoredScrollOffset({
          current: base,
          delta,
          contentHeight: contentHeightSV.value,
          viewportHeight: viewportHeightSV.value,
        });
        anchorOffset.value = next;
        if (next !== base) {
          // Reanimated commits height updates to Fabric's ShadowTree on frame T, which mounts on
          // frame T+1. Deferring scrollTo by 1 UI-thread frame keeps contentOffset and row height
          // in lockstep instead of 1 frame out of phase.
          const gen = scrollGenSV.value;
          const target = next;
          requestAnimationFrame(() => {
            "worklet";
            if (isUserDraggingSV.value || scrollGenSV.value !== gen) {
              return;
            }
            scrollTo(animatedListRef, 0, target, false);
          });
        }
      },
      keepTopUnlessAtBottom: (delta: number) => {
        "worklet";
        if (isUserDraggingSV.value) {
          anchorOffset.value = null;
          return;
        }
        const base =
          anchorOffset.value === null ? Math.max(0, scrollOffset.value) : anchorOffset.value;
        if (contentHeightSV.value > viewportHeightSV.value + 1) {
          contentHeightSV.value = Math.max(0, contentHeightSV.value + delta);
        }
        if (base <= 8 && delta > 0) {
          anchorOffset.value = 0;
          return;
        }
        if (base === 0 && delta < 0) {
          anchorOffset.value = 0;
          return;
        }
        const next = nextAnchoredScrollOffset({
          current: base,
          delta,
          contentHeight: contentHeightSV.value,
          viewportHeight: viewportHeightSV.value,
        });
        anchorOffset.value = next;
        if (next !== base) {
          const gen = scrollGenSV.value;
          const target = next;
          requestAnimationFrame(() => {
            "worklet";
            if (isUserDraggingSV.value || scrollGenSV.value !== gen) {
              return;
            }
            scrollTo(animatedListRef, 0, target, false);
          });
        }
      },
    }),
    [
      anchorOffset,
      animatedListRef,
      clearPendingUserScrollEnd,
      contentHeightSV,
      isUserDraggingSV,
      reportNearBottomChange,
      scrollGenSV,
      scrollOffset,
      viewportHeightSV,
    ],
  );

  const liveHeaderContent = useMemo(() => {
    // Stable render events read the latest expansion state; this revision makes
    // the memo invoke them again when that state changes.
    void liveHeadRowRevision;
    const liveHeadRows = segments.liveHead.map((item, index) => (
      <LiveRow key={item.id} kind={item.kind} watching={watchingRef}>
        {renderLiveHeadRow(item, index, segments.liveHead)}
      </LiveRow>
    ));
    const liveAuxiliary = renderLiveAuxiliary();
    if (
      liveHeadRows.length === 0 &&
      !liveAuxiliary &&
      !boundary.hasMountedHistory &&
      !boundary.hasVirtualizedHistory
    ) {
      return (listEmptyComponent ?? null) as ReactElement | null;
    }
    return (
      <Fragment>
        {liveHeadRows}
        {liveAuxiliary}
      </Fragment>
    );
  }, [
    boundary,
    listEmptyComponent,
    liveHeadRowRevision,
    renderLiveAuxiliary,
    renderLiveHeadRow,
    segments.liveHead,
  ]);

  const historyFooterContent = useMemo(() => {
    const isLoadingOperation = isHistoryStartLoadingOperation(historyStartPaginationState);
    return (
      <View style={historyStartSlotStyle} testID="older-history-slot">
        {isLoadingOperation ? (
          <View testID="load-older-history-spinner">
            <ThemedLoadingSpinner size="small" uniProps={foregroundMutedColorMapping} />
          </View>
        ) : null}
      </View>
    );
  }, [historyStartPaginationState]);

  // RN's FlatList strictMode keeps its internal renderItem wrapper stable when
  // data or the live header changes, preserving the row identities above.
  return (
    <RowAnchorContext.Provider value={rowAnchor}>
    <Animated.FlatList
      {...listInsetProps}
      ref={setListRef}
      data={historyRows}
      renderItem={renderItem}
      keyExtractor={keyExtractor}
      strictMode
      testID="agent-chat-scroll"
      nativeID="agent-chat-scroll-native-virtualized"
      ListHeaderComponent={liveHeaderContent ?? undefined}
      ListFooterComponent={historyFooterContent ?? undefined}
      contentContainerStyle={listContentContainerStyle}
      style={listStyle}
      onLayout={handleListLayout}
      onScroll={handleScroll}
      onScrollBeginDrag={handleScrollBeginDrag}
      onScrollEndDrag={handleScrollEndDrag}
      onMomentumScrollBegin={handleMomentumScrollBegin}
      onMomentumScrollEnd={handleMomentumScrollEnd}
      scrollEventThrottle={1}
      onContentSizeChange={handleContentSizeChange}
      maintainVisibleContentPosition={maintainVisibleContentPosition}
      // Tall Markdown rows exhaust a shallow window during flings. Keep the initial
      // render small and batch size modest so cold conversation switches don't mount
      // a tall burst of Markdown rows in a single frame during the drawer slide.
      initialNumToRender={2}
      maxToRenderPerBatch={4}
      windowSize={NATIVE_STREAM_WINDOW_SIZE}
      removeClippedSubviews={false}
      scrollEnabled={scrollEnabled}
      showsVerticalScrollIndicator
      inverted
    />
    </RowAnchorContext.Provider>
  );
}

export function createNativeStreamStrategy(): StreamStrategy {
  const strategy = createStreamStrategy({
    render: (renderInput) => <NativeStreamViewport {...renderInput} strategy={strategy} />,
    orderTailReverse: true,
    orderHeadReverse: true,
    assistantTurnTraversalStep: 1,
    edgeSlot: "header",
    historyLiveBoundaryEdge: "first",
    liveHeadHistoryBoundaryEdge: "last",
    frameChildOrder: "footer-then-content",
    flatListInverted: true,
    overlayScrollbarInverted: true,
    maintainVisibleContentPosition: DEFAULT_MAINTAIN_VISIBLE_CONTENT_POSITION,
    bottomAnchorTransportBehavior: {
      verificationDelayFrames: 2,
      verificationRetryMode: "recheck",
    },
    disableParentScrollOnInlineDetailsExpansion: false,
    anchorBottomOnContentSizeChange: false,
    animateManualScrollToBottom: true,
    useVirtualizedList: true,
    isNearBottom: (input) => input.offsetY <= input.threshold,
    getBottomOffset: () => 0,
  });
  return strategy;
}

/**
 * A live row (the reply streaming, a step arriving): its height follows its content on a soft spring with the content
 * pinned to its top, so new lines rise into view as the list makes room instead of the list jumping a line at a time
 * (Deyao, 2026-11-20, chosen from mocks). A row that arrives while the person watches rises in from zero; one that
 * was already there shows at its height.
 */
function LiveRow({
  kind,
  watching,
  children,
}: {
  kind: StreamItem["kind"];
  watching: { current: boolean };
  children: ReactNode;
}) {
  const [arrived] = useState(() => watching.current);
  // Tool calls, thoughts and todo lists animate their own details with EaseHeight; wrapping
  // them in an outer EaseHeight keeps position:"absolute" heightManaged on Fabric so closing a
  // live thinking block at the bottom of the list lags on JS onLayout ticks and jumps.
  const selfAnimated = kind === "tool_call" || kind === "thought" || kind === "todo_list";
  if (selfAnimated) {
    return <Fragment>{children}</Fragment>;
  }
  return (
    <EaseHeight pin="top" curve="follow" fromZero={arrived}>
      {children}
    </EaseHeight>
  );
}
