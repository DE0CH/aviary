import {
  Fragment,
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Platform, View, type ViewStyle } from "react-native";
import { withUnistyles } from "react-native-unistyles";
import {
  ChatScrollView,
  type ChatScrollEvent,
  type ChatScrollViewHandle,
} from "@getpaseo/chat-scroll-view";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import type { StreamItem } from "@/types/stream";
import type { Theme } from "@/styles/theme";
import { useStableEvent } from "@/hooks/use-stable-event";
import { useKeyboardStreamInset } from "@/keyboard/shift";
import { siteOrigin } from "@/yyc/site";
import { useRevisedHistoryRows } from "./history-row-revision";
import { useScrollKeyboardDismiss } from "./scroll-keyboard-dismiss/use-scroll-keyboard-dismiss";
import type { StreamRenderInput, StreamStrategy, StreamViewportHandle } from "./strategy";
import { createStreamStrategy } from "./strategy";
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
import {
  createHistoryStartSettleScheduler,
  type HistoryStartSettleScheduler,
} from "./history-start-settle-scheduler";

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
const NEAR_BOTTOM_THRESHOLD = 32;
const TOP_PADDING_BASE = 16;
const WALK_JITTER_PROBE_DURATION_MS = 650;

function isLoopbackWalkSite(origin: string | null): origin is string {
  return Boolean(origin && origin.startsWith("http://127.0.0.1:"));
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
    onNearBottomChange,
    onNearHistoryStart,
    isLoadingOlderHistory,
    hasOlderHistory,
    olderHistoryProgressKey,
    scrollEnabled,
    listStyle,
    baseListContentContainerStyle,
    forwardListContentContainerStyle,
  } = props;
  const { renderHistoryMountedRow, renderLiveHeadRow, renderLiveAuxiliary } = renderers;

  const chatScrollRef = useRef<ChatScrollViewHandle | null>(null);
  const scrollKeyboardDismiss = useScrollKeyboardDismiss();
  const streamKeyboardInset = useKeyboardStreamInset();
  const topOverlayInset = useStreamTopOverlayInset();

  const [viewportHeight, setViewportHeight] = useState(0);

  const metricsRef = useRef({
    contentHeight: 0,
    viewportWidth: 0,
    viewportHeight: 0,
    offsetY: 0,
    viewportMeasured: false,
    contentMeasured: false,
  });
  const lastReportedNearBottomRef = useRef<boolean | null>(null);
  const lastRouteRequestKeyRef = useRef<string | null>(null);
  const historyStartReadyRef = useRef(false);
  const [historyStartPaginationState, setHistoryStartPaginationState] = useState(
    createHistoryStartPaginationState,
  );
  const historyStartPaginationStateRef = useRef(historyStartPaginationState);
  const historyStartSettleSchedulerRef = useRef<HistoryStartSettleScheduler | null>(null);
  const walkProbeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const historyItems = useMemo(() => {
    if (segments.historyVirtualized.length === 0) {
      return segments.historyMounted;
    }
    return [...segments.historyVirtualized, ...segments.historyMounted];
  }, [segments.historyMounted, segments.historyVirtualized]);
  const historyRows = useRevisedHistoryRows(historyItems, historyRowRevision);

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

  const getHistoryStartPaginationInput = useStableEvent((): HistoryStartPaginationInput => {
    const metrics = metricsRef.current;
    const minOffsetY = Platform.OS === "ios" ? -streamKeyboardInset.topInset : 0;
    return {
      distanceFromHistoryStart: Math.max(0, metrics.offsetY - minOffsetY),
      hasOlderHistory,
      isLoadingOlderHistory,
      isReady: historyStartReadyRef.current && metrics.viewportMeasured && metrics.contentMeasured,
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

  // Reset per-conversation tracking on conversation switch. Native ChatScrollView resets
  // pinnedToBottom=true synchronously when sessionKey changes.
  useEffect(() => {
    metricsRef.current = {
      contentHeight: 0,
      viewportWidth: 0,
      viewportHeight: 0,
      offsetY: 0,
      viewportMeasured: false,
      contentMeasured: false,
    };
    lastReportedNearBottomRef.current = null;
    lastRouteRequestKeyRef.current = null;
    historyStartReadyRef.current = false;
    reportNearBottomChange(true);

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
      historyStartSettleSchedulerRef.current?.cancel();
      historyStartSettleSchedulerRef.current = null;
      if (walkProbeTimerRef.current !== null) {
        clearTimeout(walkProbeTimerRef.current);
        walkProbeTimerRef.current = null;
      }
    };
  }, [agentId, evaluateHistoryStart, reportNearBottomChange]);

  // Honor route-level initial-entry / resume requests by arming native bottom-pinning.
  useEffect(() => {
    if (!routeBottomAnchorRequest || routeBottomAnchorRequest.agentId !== agentId) {
      return;
    }
    if (lastRouteRequestKeyRef.current === routeBottomAnchorRequest.requestKey) {
      return;
    }
    lastRouteRequestKeyRef.current = routeBottomAnchorRequest.requestKey;
    chatScrollRef.current?.scrollToBottom(false);
    reportNearBottomChange(true);
  }, [agentId, reportNearBottomChange, routeBottomAnchorRequest]);

  // In CI simulator walk builds (YYC_SITE=http://127.0.0.1:*), sample native CADisplayLink /
  // Choreographer frames while a tool call opens/closes so the walk asserts 0 pt mid-animation jitter.
  const triggerWalkJitterProbeIfLoopback = useCallback(() => {
    const origin = siteOrigin();
    if (!isLoopbackWalkSite(origin)) {
      return;
    }
    const handle = chatScrollRef.current;
    if (!handle) {
      return;
    }
    if (walkProbeTimerRef.current !== null) {
      clearTimeout(walkProbeTimerRef.current);
      walkProbeTimerRef.current = null;
    }
    void handle.startJitterProbe("tool-call-badge");
    walkProbeTimerRef.current = setTimeout(() => {
      walkProbeTimerRef.current = null;
      void handle.stopJitterProbe().then((report) => {
        void fetch(`${origin}/__walk/jitter`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(report),
        }).catch(() => {});
      });
    }, WALK_JITTER_PROBE_DURATION_MS);
  }, []);

  useEffect(() => {
    const handle: StreamViewportHandle = {
      scrollToBottom: (reason = "jump-to-bottom") => {
        const animated = reason === "jump-to-bottom";
        chatScrollRef.current?.scrollToBottom(animated);
        reportNearBottomChange(true);
      },
      prepareForViewportChange: () => {
        // Native ChatScrollView reconciles viewport and keyboard changes synchronously in
        // layoutSubviews() / onLayout.
      },
      stopFollowing: (hint) => {
        chatScrollRef.current?.stopFollowing();
        if (hint === "opened-details") {
          triggerWalkJitterProbeIfLoopback();
        }
      },
    };
    viewportRef.current = handle;
    return () => {
      if (viewportRef.current === handle) {
        viewportRef.current = null;
      }
    };
  }, [reportNearBottomChange, triggerWalkJitterProbeIfLoopback, viewportRef]);

  const handlePinnedToBottomChange = useStableEvent((pinned: boolean) => {
    reportNearBottomChange(pinned);
  });

  const handleScroll = useStableEvent((event: ChatScrollEvent) => {
    const { contentOffset, contentSize, layoutMeasurement } = event.nativeEvent;
    scrollKeyboardDismiss.onScroll(event);
    metricsRef.current = {
      contentHeight: Math.max(0, contentSize.height),
      viewportWidth: Math.max(0, layoutMeasurement.width),
      viewportHeight: Math.max(0, layoutMeasurement.height),
      offsetY: contentOffset.y,
      viewportMeasured: true,
      contentMeasured: true,
    };
    evaluateHistoryStart();
  });

  const handleScrollBeginDrag = useStableEvent((event: ChatScrollEvent) => {
    scrollKeyboardDismiss.onScrollBeginDrag(event);
    const rearmed = rearmHistoryStartPagination(historyStartPaginationStateRef.current);
    if (rearmed !== historyStartPaginationStateRef.current) {
      historyStartPaginationStateRef.current = rearmed;
      setHistoryStartPaginationState(rearmed);
      evaluateHistoryStart();
    }
  });

  const handleScrollEndDrag = useStableEvent((event: ChatScrollEvent) => {
    scrollKeyboardDismiss.onScrollEndDrag(event);
  });

  const handleLayout = useStableEvent(
    (event: { nativeEvent: { layout: { width: number; height: number } } }) => {
      const nextW = Math.max(0, event.nativeEvent.layout.width);
      const nextH = Math.max(0, event.nativeEvent.layout.height);
      metricsRef.current = {
        ...metricsRef.current,
        viewportWidth: nextW,
        viewportHeight: nextH,
        viewportMeasured: true,
      };
      setViewportHeight((prev) => (Math.abs(prev - nextH) > 0.5 ? nextH : prev));
      evaluateHistoryStart();
    },
  );

  const handleContentSizeChange = useStableEvent((_width: number, height: number) => {
    metricsRef.current = {
      ...metricsRef.current,
      contentHeight: Math.max(0, height),
      contentMeasured: true,
    };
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

  // Rows mounted in the first commit for this conversation were already there; later rows
  // arrive while the person watches and ease in from zero (LiveRow).
  const watchingRef = useRef(false);
  useEffect(() => {
    watchingRef.current = true;
    return () => {
      watchingRef.current = false;
    };
  }, [agentId]);

  const liveAuxiliary = useMemo(() => {
    void liveHeadRowRevision;
    return renderLiveAuxiliary();
  }, [liveHeadRowRevision, renderLiveAuxiliary]);

  const liveHeadRows = useMemo(() => {
    void liveHeadRowRevision;
    return segments.liveHead.map((item, index) => (
      <View key={item.id} collapsable={false}>
        <LiveRow kind={item.kind} watching={watchingRef}>
          {renderLiveHeadRow(item, index, segments.liveHead)}
        </LiveRow>
      </View>
    ));
  }, [liveHeadRowRevision, renderLiveHeadRow, segments.liveHead]);

  // Progressive tail-first cold mount: render only the bottom 15 history rows on Frame 1 of a cold
  // conversation switch so the drawer/navigation animation stays 60/120fps, then hydrate older rows
  // in chunks of 20 across idle frames while ChatScrollView's prepend anchor keeps scroll steady.
  const INITIAL_TAIL_ROWS = 15;
  const HYDRATE_CHUNK_ROWS = 20;
  const [hydratedTailCount, setHydratedTailCount] = useState<number>(INITIAL_TAIL_ROWS);
  const hydratedAgentRef = useRef<string | undefined>(agentId);
  if (hydratedAgentRef.current !== agentId) {
    hydratedAgentRef.current = agentId;
    if (hydratedTailCount !== INITIAL_TAIL_ROWS) {
      setHydratedTailCount(INITIAL_TAIL_ROWS);
    }
  }
  useEffect(() => {
    if (hydratedTailCount >= historyRows.length) return undefined;
    const raf = requestAnimationFrame(() => {
      setHydratedTailCount((prev) => Math.min(historyRows.length, prev + HYDRATE_CHUNK_ROWS));
    });
    return () => cancelAnimationFrame(raf);
  }, [agentId, historyRows.length, hydratedTailCount]);

  const visibleHistoryStart = Math.max(0, historyRows.length - hydratedTailCount);
  const renderedHistoryRows = useMemo(
    () =>
      historyRows.slice(visibleHistoryStart).map((item, sliceIdx) => {
        const index = visibleHistoryStart + sliceIdx;
        return (
          <View key={item.id} collapsable={false}>
            {renderHistoryMountedRow(item, index, historyItems)}
          </View>
        );
      }),
    [historyItems, historyRows, renderHistoryMountedRow, visibleHistoryStart],
  );

  const allRows = useMemo(
    () => [...renderedHistoryRows, ...liveHeadRows],
    [liveHeadRows, renderedHistoryRows],
  );

  const shouldRenderEmpty =
    segments.liveHead.length === 0 &&
    !liveAuxiliary &&
    !boundary.hasMountedHistory &&
    !boundary.hasVirtualizedHistory &&
    Boolean(listEmptyComponent);

  const contentContainerStyle = useMemo(
    () => [
      baseListContentContainerStyle,
      forwardListContentContainerStyle,
      {
        paddingTop: topOverlayInset + TOP_PADDING_BASE,
        flexGrow: shouldRenderEmpty ? 1 : 0,
        minHeight: shouldRenderEmpty && viewportHeight > 0 ? viewportHeight : undefined,
      },
    ],
    [
      baseListContentContainerStyle,
      forwardListContentContainerStyle,
      shouldRenderEmpty,
      topOverlayInset,
      viewportHeight,
    ],
  );

  const historyHeaderContent = useMemo(() => {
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

  return (
    <ChatScrollView
      ref={chatScrollRef}
      sessionKey={agentId}
      topInset={streamKeyboardInset.topInset}
      bottomInset={0}
      nearBottomThreshold={NEAR_BOTTOM_THRESHOLD}
      scrollEnabled={scrollEnabled}
      showsVerticalScrollIndicator
      testID="agent-chat-scroll"
      nativeID="agent-chat-scroll-native"
      style={listStyle}
      contentContainerStyle={contentContainerStyle}
      onLayout={handleLayout}
      onScroll={handleScroll}
      onScrollBeginDrag={handleScrollBeginDrag}
      onScrollEndDrag={handleScrollEndDrag}
      onPinnedToBottomChange={handlePinnedToBottomChange}
      onContentSizeChange={handleContentSizeChange}
    >
      {historyHeaderContent}
      <View testID="chat-row-list" collapsable={false}>
        {allRows}
      </View>
      {liveAuxiliary}
      {shouldRenderEmpty ? listEmptyComponent : null}
    </ChatScrollView>
  );
}

export function createNativeStreamStrategy(): StreamStrategy {
  const strategy = createStreamStrategy({
    render: (renderInput) => <NativeStreamViewport {...renderInput} strategy={strategy} />,
    orderTailReverse: false,
    orderHeadReverse: false,
    assistantTurnTraversalStep: -1,
    edgeSlot: "footer",
    historyLiveBoundaryEdge: "last",
    liveHeadHistoryBoundaryEdge: "first",
    frameChildOrder: "content-then-footer",
    flatListInverted: false,
    overlayScrollbarInverted: false,
    maintainVisibleContentPosition: undefined,
    bottomAnchorTransportBehavior: {
      verificationDelayFrames: 0,
      verificationRetryMode: "rescroll",
    },
    disableParentScrollOnInlineDetailsExpansion: false,
    anchorBottomOnContentSizeChange: false,
    animateManualScrollToBottom: true,
    useVirtualizedList: false,
    isNearBottom: (input) => {
      const distanceFromBottom = Math.max(
        0,
        input.contentHeight - (input.offsetY + input.viewportHeight),
      );
      return distanceFromBottom <= input.threshold;
    },
    getBottomOffset: (metrics) => Math.max(0, metrics.contentHeight - metrics.viewportHeight),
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
  // them in an outer EaseHeight would layer two springs on the same item.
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
