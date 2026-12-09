import { isSentFilesCall, openConversationFile, readSentCaption, readSentFiles, SentFilesCards, useConversationFileUrl } from "@/yyc/sent-files";
import { useSummarisingLabel } from "@/yyc/harness-switch-label";
import { parseScheduledMessage, readScheduleCall, ScheduledMessage, ScheduleToolCard } from "@/yyc/schedules";
import { readProjectMemoryCall } from "@/yyc/projects/project-memory-text";
import { ProjectMemoryToolCard } from "@/yyc/projects/project-memory-card";
import { PersonCardView } from "@/yyc/person-cards";
import { EaseHeight } from "@/components/ui/ease-height";
import { useRowAnchor } from "./row-anchor";
import { StopFollowingContext, type StopFollowingHint } from "./stop-following";
import { withLeaving, type Shown } from "@/components/ui/ease-height-motion";
import {
  cardViewWhereAsked,
  readPersonAsk,
  readPersonRead,
  type CardView,
  type PersonCard,
} from "@/yyc/person-cards-text";
import { usePersonCardsAvailable } from "@/yyc/me";
import { ChatFind, ChatFindExpansion } from "@/agent-stream/chat-find";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import React, {
  forwardRef,
  memo,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
  type ComponentProps,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import { cancelOutboxEntry, useOutboxEntries } from "@/yyc/outbox-store";
import {
  View,
  Text,
  Pressable,
  Platform,
  type PressableStateCallbackType,
  type StyleProp,
  type ViewStyle,
} from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { useIsCompactFormFactor } from "@/constants/layout";
import { useMutation } from "@tanstack/react-query";
import Animated, { FadeIn, FadeOut } from "react-native-reanimated";
import { Check, ChevronDown, X } from "lucide-react-native";
import { buildWorkspaceTabPersistenceKey } from "@/workspace-tabs/model";
import { openExplorerSidebarView } from "@/workspace-tabs/explorer-sidebar";
import {
  AssistantMessage,
  SpeakMessage,
  UserMessage,
  Notification,
  ToolCall,
  TodoListCard,
  CompactionMarker,
  MessageOuterSpacingProvider,
  type InlinePathTarget,
} from "@/components/message";
import { PlanCard } from "@/components/plan-card";
import { getStreamItemMessageId, type StreamItem } from "@/types/stream";
import type { PendingMessageSubmission } from "@/composer/submission/model";
import type { TurnPresentation } from "@/timeline/turn-liveness";
import type { PendingPermission } from "@/types/shared";
import type {
  AgentCapabilityFlags,
  AgentPermissionAction,
  AgentPermissionResponse,
} from "@getpaseo/protocol/agent-types";
import type { AgentScreenAgent } from "@/hooks/use-agent-screen-state-machine";
import { useSessionStore } from "@/stores/session-store";
import { useRevealedText } from "@/hooks/use-revealed-text";
import { useFileExplorerActions } from "@/hooks/use-file-explorer-actions";
import { useLoadOlderAgentHistory } from "@/hooks/use-load-older-agent-history";
import { resolveContentMaxWidth, useSettings } from "@/hooks/use-settings";
import type { ToastApi } from "@/components/toast-host";
import { returnToTimelineTail } from "./timeline-tail-navigation";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { ToolCallDetailsContent } from "@/components/tool-call-details";
import { QuestionFormCard } from "@/components/question-form-card";
import { createStreamPresentation } from "./presentation";
import { OverviewToolCallGroupView } from "@/tool-calls/detail-level/overview/view";
import { IndentRail } from "@/components/indent-rail";
import { TurnSummaryLine } from "./turn-collapse/summary-line";
import type { CollapsedTurn } from "./turn-collapse/model";
import { getAssistantMessageSpacing, getGapBetweenStreamItems } from "./spacing";
import { type AgentStreamRenderModel, buildAgentStreamRenderModel } from "./model";
import { resolveStreamRenderStrategy } from "./strategy-resolver";
import { type StreamSegmentRenderers, type StreamViewportHandle } from "./strategy";
import { ChatOutlineRail } from "@/agent-stream/chat-outline/rail";
import { useChatOutline } from "@/agent-stream/chat-outline/use-chat-outline";
import type { ChatOutlinePrompt } from "@/agent-stream/chat-outline/model";
import { useSearchJumpStore } from "@/stores/search-jump-store";
import { getHostRuntimeStore } from "@/runtime/host-runtime";
import { planTimelineTailFetch } from "@/timeline/timeline-sync-plan";
import {
  CompletedTurnFooterRow,
  TurnFooter,
  TURN_FOOTER_BOTTOM_SPACING,
  type AssistantTurnForkHandler,
  type InFlightTurnForkHandler,
  type TurnContentStrategy,
} from "./turn-footer";
import { resolveBottomOverlayTailInset } from "./bottom-overlay-inset";
import { layoutStream, type StreamLayoutItem } from "./layout";
import {
  type BottomAnchorLocalRequest,
  type BottomAnchorRouteRequest,
} from "./bottom-anchor-controller";
import { createAssistantImageOccurrenceKey } from "@/assistant-image/acquisition-cache";
import { AssistantSelectionCopySurface } from "@/assistant-selection-copy/surface";
import { AssistantFileLinkResolverProvider, createInlinePathOpener } from "@/assistant-file-links";
import {
  createWorkspaceFileTabTarget,
  type WorkspaceFileLocation,
  type OpenFileDisposition,
  type WorkspaceFileOpenRequest,
} from "@/workspace/file-open";
import { navigateToWorkspace } from "@/stores/navigation-active-workspace-store";
import { useStableEvent } from "@/hooks/use-stable-event";
import { isWeb } from "@/constants/platform";
import type { Theme } from "@/styles/theme";
import { recordRenderProfileReasons } from "@/utils/render-profiler";
import { useRetainedPanelActive } from "@/components/retained-panel";
import { useStreamHistoryWindow } from "./use-stream-history-window";
import { PluginTimelineItemView, useInstalledTimelineTransform } from "@/plugins/timeline";

const NO_OUTLINE_PROMPTS: ChatOutlinePrompt[] = [];

function renderLiveAuxiliaryNode(input: {
  pendingPermissions: ReactNode;
  turnFooter: ReactNode;
  bottomOverlayInset: number;
}): ReactNode {
  if (!input.pendingPermissions && !input.turnFooter && input.bottomOverlayInset === 0) {
    return null;
  }
  return (
    <>
      {input.turnFooter}
      {input.pendingPermissions ? (
        <View style={stylesheet.contentWrapper}>
          <View style={stylesheet.listHeaderContent}>{input.pendingPermissions}</View>
        </View>
      ) : null}
      {input.bottomOverlayInset > 0 ? (
        <BottomOverlayInset height={input.bottomOverlayInset} />
      ) : null}
    </>
  );
}

function BottomOverlayInset({ height }: { height: number }) {
  const style = useMemo(() => ({ height }), [height]);
  return <View style={style} />;
}

function renderPendingPermissionsNode(input: {
  pendingPermissions: PendingPermission[];
  client: DaemonClient | null;
}): ReactNode {
  return <PendingPermissionCards pendingPermissions={input.pendingPermissions} client={input.client} />;
}

const permissionKey = (permission: PendingPermission) => permission.key;

function AnimatedPermissionCard({
  permission,
  client,
  leaving,
  onLeft,
}: {
  permission: PendingPermission;
  client: DaemonClient | null;
  leaving: boolean;
  onLeft: () => void;
}) {
  const rowAnchor = useRowAnchor();
  const anchoredRef = useRef(false);
  const releaseAnchorRafRef = useRef<number | null>(null);
  const setAnchoredImmediate = useCallback(
    (next: boolean) => {
      if (releaseAnchorRafRef.current !== null) {
        cancelAnimationFrame(releaseAnchorRafRef.current);
        releaseAnchorRafRef.current = null;
      }
      if (anchoredRef.current === next) return;
      anchoredRef.current = next;
      if (next) {
        rowAnchor?.beginAnchor();
      } else {
        rowAnchor?.endAnchor();
      }
    },
    [rowAnchor],
  );
  const handleAnimatingChange = useCallback(
    (next: boolean) => {
      if (next) {
        setAnchoredImmediate(true);
        return;
      }
      if (!anchoredRef.current) return;
      if (releaseAnchorRafRef.current !== null) {
        cancelAnimationFrame(releaseAnchorRafRef.current);
      }
      releaseAnchorRafRef.current = requestAnimationFrame(() => {
        releaseAnchorRafRef.current = null;
        setAnchoredImmediate(false);
      });
    },
    [setAnchoredImmediate],
  );
  useEffect(() => () => setAnchoredImmediate(false), [setAnchoredImmediate]);
  return (
    <EaseHeight
      pin="bottom"
      curve="open"
      fromZero
      leaving={leaving}
      onLeft={onLeft}
      onHeightDelta={rowAnchor?.keepTopUnlessAtBottom}
      onAnimatingChange={rowAnchor ? handleAnimatingChange : undefined}
    >
      <PermissionRequestCard permission={permission} client={client} />
    </EaseHeight>
  );
}

function AnimatedPersonCard({ card, view }: { card: PersonCard; view: CardView | null }) {
  const rowAnchor = useRowAnchor();
  const [mounted, setMounted] = useState(Boolean(view));
  const [retainedView, setRetainedView] = useState<CardView | null>(view);
  if (view && (!mounted || retainedView !== view)) {
    if (!mounted) setMounted(true);
    if (retainedView !== view) setRetainedView(view);
  }
  const viewRef = useRef(view);
  viewRef.current = view;
  const hide = useCallback(() => {
    if (!viewRef.current) setMounted(false);
  }, []);
  const anchoredRef = useRef(false);
  const setAnchored = useCallback(
    (next: boolean) => {
      if (anchoredRef.current === next) return;
      anchoredRef.current = next;
      if (next) {
        rowAnchor?.beginAnchor();
      } else {
        rowAnchor?.endAnchor();
      }
    },
    [rowAnchor],
  );
  useEffect(() => () => setAnchored(false), [setAnchored]);
  const shown = Boolean(view) || (!isWeb && mounted);
  if (!shown || !retainedView) return null;
  return (
    <EaseHeight
      pin="top"
      curve="open"
      leaving={!view}
      onLeft={hide}
      onAnimatingChange={rowAnchor ? setAnchored : undefined}
    >
      <PersonCardView card={card} view={retainedView} />
    </EaseHeight>
  );
}

/**
 * The answer cards at the bottom. On a phone each eases in, eases to its new height when it changes (the next
 * question), and eases out once answered using the same open spring as expandable cards (components/ui/ease-height.tsx);
 * an answered card is kept, frozen, until it has eased out. Web has no motion: it goes at once.
 */
function PendingPermissionCards({
  pendingPermissions,
  client,
}: {
  pendingPermissions: PendingPermission[];
  client: DaemonClient | null;
}) {
  const [shown, setShown] = useState<Shown<PendingPermission>[]>(() =>
    pendingPermissions.map((item) => ({ item, leaving: false })),
  );
  const [lastPending, setLastPending] = useState(pendingPermissions);
  if (lastPending !== pendingPermissions) {
    setLastPending(pendingPermissions);
    setShown((current) => withLeaving(current, pendingPermissions, permissionKey));
  }
  const drop = useStableEvent((key: string) =>
    setShown((current) => current.filter((entry) => !(entry.leaving && entry.item.key === key))),
  );
  if (shown.length === 0) {
    return null;
  }
  return (
    <View style={stylesheet.permissionsContainer}>
      {shown.map(({ item, leaving }) => (
        <AnimatedPermissionCard
          key={item.key}
          permission={item}
          client={client}
          leaving={leaving}
          onLeft={() => drop(item.key)}
        />
      ))}
    </View>
  );
}

/**
 * Where a row sits in an opened turn: its summary line's row, a row inside the turn, or the
 * turn's last row. The rail runs through the gaps between them so the turn reads as one block.
 */
type TurnIndent = "none" | "openedHost" | "nested" | "lastNested";

function renderStreamItemWithTurnFooter(input: {
  content: ReactNode;
  layoutItem: StreamLayoutItem;
  turnIndent: TurnIndent;
  strategy: TurnContentStrategy;
  supportsTimelineCursor: boolean;
  onForkAssistantTurn?: AssistantTurnForkHandler;
}): ReactNode {
  if (!input.content) {
    return null;
  }

  const footerHost = input.layoutItem.completedFooter;
  const footer = footerHost ? (
    <CompletedTurnFooterRow
      strategy={input.strategy}
      items={footerHost.items}
      timing={footerHost.timing}
      startIndex={footerHost.startIndex}
      supportsTimelineCursor={input.supportsTimelineCursor}
      onForkAssistantTurn={input.onForkAssistantTurn}
    />
  ) : null;
  const content = (
    <StreamItemWrapper gapBelow={input.layoutItem.gapBelow} turnIndent={input.turnIndent}>
      {input.content}
    </StreamItemWrapper>
  );

  if (input.layoutItem.frameOrder === "footer-then-content") {
    return (
      <>
        {footer}
        {content}
      </>
    );
  }

  return (
    <>
      {content}
      {footer}
    </>
  );
}

function renderListEmptyComponent(input: {
  renderModel: AgentStreamRenderModel;
  emptyStateStyle: StyleProp<ViewStyle>;
  emptyText: string;
}): ReactNode {
  if (
    input.renderModel.boundary.hasVirtualizedHistory ||
    input.renderModel.boundary.hasMountedHistory ||
    input.renderModel.boundary.hasLiveHead ||
    input.renderModel.auxiliary.pendingPermissions ||
    input.renderModel.auxiliary.turnFooter
  ) {
    return null;
  }

  return (
    <View style={input.emptyStateStyle}>
      <Text style={stylesheet.emptyStateText}>{input.emptyText}</Text>
    </View>
  );
}

// Live and retained rows use the same boundary so completion preserves the message
// subtree, including measured diagrams and selections. FlatList recreates history
// cells with fresh refs and shifted indexes on data changes. This boundary is
// what stops that churn: a row renders again only when its stream item identity, its layout item
// identity, or the renderer itself changes. Item identity is the revision signal the strategy
// already uses (`useRevisedHistoryRows` clones items whose content or display state changed).
const StreamRow = memo(function StreamRow({
  layoutItem,
  renderStreamItem,
}: {
  item: StreamItem;
  layoutItem: StreamLayoutItem;
  renderStreamItem: (layoutItem: StreamLayoutItem) => ReactNode;
}) {
  // React Compiler elides the unused `item` prop from its memo cache, which would drop
  // `useRevisedHistoryRows` identity-busting updates when `layoutItem` stays identical.
  "use no memo";
  return <>{renderStreamItem(layoutItem)}</>;
});

function renderStreamRow(input: {
  item: StreamItem;
  layoutItemById: Map<string, StreamLayoutItem>;
  renderStreamItem: (layoutItem: StreamLayoutItem) => ReactNode;
}): ReactNode {
  const layoutItem = input.layoutItemById.get(input.item.id);
  if (!layoutItem) {
    return null;
  }
  return (
    <StreamRow
      item={input.item}
      layoutItem={layoutItem}
      renderStreamItem={input.renderStreamItem}
    />
  );
}

export interface AgentStreamViewHandle {
  scrollToBottom(reason?: BottomAnchorLocalRequest["reason"]): void;
  prepareForViewportChange(): void;
}

export interface AgentStreamViewProps {
  agentId: string;
  serverId?: string;
  context: AgentScreenAgent;
  streamItems: StreamItem[];
  streamHead?: StreamItem[];
  pendingPermissions: Map<string, PendingPermission>;
  pendingMessageSubmissions?: readonly PendingMessageSubmission[];
  turnPresentation: TurnPresentation;
  routeBottomAnchorRequest?: BottomAnchorRouteRequest | null;
  isAuthoritativeHistoryReady?: boolean;
  /** Tail space required by a transparent overlay rendered at the bottom edge. */
  bottomOverlayTailClearance?: number;
  /** Bottom offset required for controls floating above that overlay. */
  bottomOverlayControlClearance?: number;
  toast?: ToastApi | null;
  onOpenWorkspaceFile?: (request: WorkspaceFileOpenRequest) => void;
  readOnly?: boolean;
  historyPagination?: {
    hasOlder: boolean;
    isLoadingOlder: boolean;
    progressKey: string | null;
    onLoadOlder: () => boolean | Promise<boolean>;
  };
}

const AGENT_CAPABILITY_FLAG_KEYS: (keyof AgentCapabilityFlags)[] = [
  "supportsStreaming",
  "supportsSessionPersistence",
  "supportsDynamicModes",
  "supportsMcpServers",
  "supportsReasoningStream",
  "supportsToolInvocations",
  "supportsRewindConversation",
  "supportsRewindFiles",
  "supportsRewindBoth",
];

const EMPTY_STREAM_HEAD: StreamItem[] = [];

function useRetainedValue<T>(value: T, active: boolean): T {
  const retainedRef = useRef(value);
  if (active) {
    retainedRef.current = value;
  }
  return active ? value : retainedRef.current;
}
const EMPTY_PENDING_MESSAGE_SUBMISSIONS: readonly PendingMessageSubmission[] = [];
/** How many pages are fetched by themselves to reach the prompt of a turn folded at the top of the loaded history. */
const HEADLESS_TURN_MAX_LOADS = 40;

const GROUPED_TOOL_CALL_DETAIL_MAX_HEIGHT = 200;

function resolveBottomOverlayControlOffset(clearance: number | undefined): number {
  return Math.max(16, clearance ?? 0);
}

const AgentStreamViewComponent = forwardRef<AgentStreamViewHandle, AgentStreamViewProps>(
  function AgentStreamView(
    {
      agentId,
      serverId,
      context,
      streamItems,
      streamHead: providedStreamHead,
      pendingPermissions,
      pendingMessageSubmissions = EMPTY_PENDING_MESSAGE_SUBMISSIONS,
      turnPresentation,
      routeBottomAnchorRequest = null,
      isAuthoritativeHistoryReady = true,
      bottomOverlayTailClearance = 0,
      bottomOverlayControlClearance,
      toast,
      onOpenWorkspaceFile,
      readOnly = false,
      historyPagination,
    },
    ref,
  ) {
    const { t } = useTranslation();
    const autoExpandReasoning = useSettings((settings) => settings.autoExpandReasoning);
    const chatDisplay = useSettings((settings) => settings.chatDisplay);
    const chatOutlineEnabled = useSettings((settings) => settings.chatOutlineEnabled);
    const contentMaxWidth = useSettings(resolveContentMaxWidth);
    const viewportRef = useRef<StreamViewportHandle | null>(null);
    const pendingClientMessageIds = useMemo(
      () => new Set(pendingMessageSubmissions.map((submission) => submission.clientMessageId)),
      [pendingMessageSubmissions],
    );
    // the outbox's messages not sent yet can be taken back (yyc/outbox-store.ts)
    const outboxEntries = useOutboxEntries(serverId ?? context.serverId ?? "", agentId);
    const cancellableIds = useMemo(
      () => new Set(outboxEntries.filter((e) => e.deliveredAtMs === undefined).map((e) => e.id)),
      [outboxEntries],
    );
    const isMobile = useIsCompactFormFactor();
    const streamRenderStrategy = useMemo(
      () =>
        resolveStreamRenderStrategy({
          platform: Platform.OS,
          isMobileBreakpoint: isMobile,
        }),
      [isMobile],
    );
    const [isNearBottom, setIsNearBottom] = useState(true);
    const [expandedInlineToolCallIds, setExpandedInlineToolCallIds] = useState<Set<string>>(
      new Set(),
    );
    const [expandedToolCallGroupIds, setExpandedToolCallGroupIds] = useState<Set<string>>(
      new Set(),
    );
    const [expandedTurnHostIds, setExpandedTurnHostIds] = useState<ReadonlySet<string>>(new Set());

    // Get serverId (fallback to agent's serverId if not provided)
    const resolvedServerId = serverId ?? context.serverId ?? "";
    const transformTimelineItem = useInstalledTimelineTransform(resolvedServerId);

    const client = useSessionStore((state) => state.sessions[resolvedServerId]?.client ?? null);
    const sessionStreamHead = useSessionStore((state) =>
      state.sessions[resolvedServerId]?.agentStreamHead?.get(agentId),
    );
    const streamHead = providedStreamHead ?? sessionStreamHead;
    const supportsAgentForkContextCursor = useSessionStore(
      (state) =>
        state.sessions[resolvedServerId]?.serverInfo?.features?.agentForkContextCursor === true,
    );
    const supportsChatOutline = useSessionStore(
      (state) =>
        state.sessions[resolvedServerId]?.serverInfo?.features?.agentTimelinePromptIndex === true,
    );
    const timelineEpoch = useSessionStore(
      (state) => state.sessions[resolvedServerId]?.agentTimelineCursor.get(agentId)?.epoch ?? null,
    );
    const isTimelineDetached = useSessionStore(
      (state) => state.sessions[resolvedServerId]?.agentTimelineHasNewer.get(agentId) === true,
    );

    const workspaceRoot = context.cwd?.trim() || "";
    const { revealDirectory } = useFileExplorerActions({
      serverId: resolvedServerId,
      workspaceId: context.workspaceId,
      workspaceRoot,
    });
    const agentHistoryPagination = useLoadOlderAgentHistory({
      serverId: resolvedServerId,
      agentId,
      toast,
    });
    const {
      isLoadingOlder: remoteIsLoadingOlder,
      hasOlder: remoteHasOlder,
      progressKey: remoteProgressKey,
      loadOlder: loadRemoteOlder,
    } = historyPagination
      ? {
          isLoadingOlder: historyPagination.isLoadingOlder,
          hasOlder: historyPagination.hasOlder,
          progressKey: historyPagination.progressKey,
          loadOlder: historyPagination.onLoadOlder,
        }
      : agentHistoryPagination;
    // Keep entry/exit animations off on Android due to RN dispatchDraw crashes
    // tracked in react-native-reanimated#8422.
    const shouldDisableEntryExitAnimations = Platform.OS === "android";
    const scrollIndicatorFadeIn = shouldDisableEntryExitAnimations
      ? undefined
      : FadeIn.duration(200);
    const scrollIndicatorFadeOut = shouldDisableEntryExitAnimations
      ? undefined
      : FadeOut.duration(200);

    // Preserve user-toggled thought expansion across liveHead -> historyRows lane migration on native.
    const thoughtExpandedRef = useRef<Map<string, boolean>>(new Map());

    useEffect(() => {
      setIsNearBottom(true);
      setExpandedInlineToolCallIds(new Set());
      setExpandedToolCallGroupIds(new Set());
      setExpandedTurnHostIds(new Set());
      thoughtExpandedRef.current.clear();
    }, [agentId]);

    const isActive = useRetainedPanelActive();
    const openInlineFile = useStableEvent(
      (location: WorkspaceFileLocation, disposition: OpenFileDisposition) => {
        if (onOpenWorkspaceFile) {
          onOpenWorkspaceFile({ location, disposition });
        } else if (context.workspaceId) {
          navigateToWorkspace({
            serverId: resolvedServerId,
            workspaceId: context.workspaceId,
            target: createWorkspaceFileTabTarget(location),
          });
        }
      },
    );
    const openInlineDirectory = useStableEvent((directoryPath: string) => {
      void revealDirectory(directoryPath);
      openExplorerSidebarView({
        isCompact: isMobile,
        workspaceKey: buildWorkspaceTabPersistenceKey({
          serverId: resolvedServerId,
          workspaceId: context.workspaceId ?? "",
        }),
        view: "files",
      });
    });
    // A file the reply names is downloaded from the conversation's workspace through CloudCLI (the server checks
    // the path); there is no file viewer or explorer here (docs/paseo-ui.md).
    const conversationFileUrl = useConversationFileUrl(agentId);
    const downloadInlineFile = useStableEvent((location: WorkspaceFileLocation) => {
      openConversationFile(conversationFileUrl, location.path);
    });
    const ignoreInlineDirectory = useStableEvent((_directoryPath: string) => {});
    const inlinePathOpener = useMemo(
      () =>
        createInlinePathOpener({
          workspaceRoot,
          client: null,
          openFile: downloadInlineFile,
          openDirectory: ignoreInlineDirectory,
        }),
      [workspaceRoot, downloadInlineFile, ignoreInlineDirectory],
    );
    useEffect(() => {
      if (!isActive) inlinePathOpener.cancel();
      return () => inlinePathOpener.cancel();
    }, [inlinePathOpener, isActive, agentId]);
    const handleInlinePathPress = useStableEvent(
      (target: InlinePathTarget, disposition: OpenFileDisposition) => {
        if (isActive) void inlinePathOpener.open(target, disposition);
      },
    );

    const handleToolCallOpenFile = useStableEvent((filePath: string) => {
      handleInlinePathPress({ raw: filePath, path: filePath }, "preferred");
    });

    // Freeze stream presentation while this tab slot is hidden to prevent offscreen
    // cell-window and turn-lifecycle renders from background agents.
    // When isActive flips back to true, the context change triggers a re-render and
    // the component reads the current (fresh) streamItems/streamHead from props.
    const effectiveStreamItems = useRetainedValue(streamItems, isActive);
    const effectiveStreamHead = useRetainedValue(streamHead, isActive);
    const effectiveTurnPresentation = useRetainedValue(turnPresentation, isActive);
    const isTurnActive = effectiveTurnPresentation.isActive;
    const presentStream = useMemo(() => createStreamPresentation(), []);
    const personCards = usePersonCardsAvailable();
    const presentation = useMemo(
      () =>
        presentStream({
          tail: effectiveStreamItems,
          head: effectiveStreamHead ?? EMPTY_STREAM_HEAD,
          transform: transformTimelineItem,
          display: chatDisplay,
          expandedTurnHostIds,
          isTurnActive,
          personCards,
        }),
      [
        personCards,
        presentStream,
        effectiveStreamItems,
        effectiveStreamHead,
        transformTimelineItem,
        chatDisplay,
        expandedTurnHostIds,
        isTurnActive,
      ],
    );
    const {
      start: historyWindowStart,
      hasLocalHistory,
      revealLoadedHistory,
      loadOlder,
    } = useStreamHistoryWindow({
      agentId,
      items: presentation.tail,
      loadRemoteOlder,
    });
    const isLoadingOlder = remoteIsLoadingOlder;
    const hasOlder = hasLocalHistory || remoteHasOlder;

    // The turn at the top of the loaded history is folded into its reply while its prompt is on a page not loaded
    // yet (turn-collapse/model.ts `headless`): older pages add nothing to the screen until that prompt arrives, so
    // nothing would ask for them. They are fetched without waiting for a scroll, up to a bound a server that keeps
    // answering "there is more" with nothing cannot run past.
    const headlessTurnHostId = useMemo(() => {
      for (const turn of presentation.turns.turnsByHostId.values()) if (turn.headless) return turn.hostId;
      return null;
    }, [presentation.turns]);
    const headlessLoads = useRef<{ hostId: string | null; count: number }>({ hostId: null, count: 0 });
    useEffect(() => {
      if (!headlessTurnHostId || !remoteHasOlder || remoteIsLoadingOlder) return;
      const loads = headlessLoads.current;
      if (loads.hostId !== headlessTurnHostId) {
        loads.hostId = headlessTurnHostId;
        loads.count = 0;
      }
      if (loads.count >= HEADLESS_TURN_MAX_LOADS) return;
      loads.count += 1;
      loadRemoteOlder();
    }, [headlessTurnHostId, loadRemoteOlder, presentation.tail.length, remoteHasOlder, remoteIsLoadingOlder]);
    const progressKey = `${remoteProgressKey ?? "local"}:${historyWindowStart}`;

    const baseRenderModel = useMemo(() => {
      return buildAgentStreamRenderModel({
        isTurnActive,
        activeTurnStartedAt: effectiveTurnPresentation.startedAt,
        tail: presentation.tail,
        head: presentation.head,
        platform: isWeb ? "web" : "native",
        isMobileBreakpoint: isMobile,
        historyStart: historyWindowStart,
        // the unfolded stream: a completed turn's question waits live on its folded tool calls
        timing: { tail: effectiveStreamItems, head: effectiveStreamHead ?? EMPTY_STREAM_HEAD },
      });
    }, [
      isMobile,
      isTurnActive,
      effectiveStreamItems,
      effectiveStreamHead,
      presentation.head,
      presentation.tail,
      effectiveTurnPresentation.startedAt,
      historyWindowStart,
    ]);
    const streamLayout = useMemo(
      () =>
        layoutStream({
          strategy: streamRenderStrategy,
          isTurnActive,
          history: baseRenderModel.history,
          liveHead: baseRenderModel.segments.liveHead,
          timingByAssistantId: baseRenderModel.turnTiming.byAssistantId,
        }),
      [
        baseRenderModel.history,
        baseRenderModel.segments.liveHead,
        baseRenderModel.turnTiming.byAssistantId,
        isTurnActive,
        streamRenderStrategy,
      ],
    );
    const handleTimelineHistoryLoadError = useCallback(() => {
      toast?.error(t("agentStream.historyLoadFailed"));
    }, [t, toast]);
    // Chat find and the chat outline address messages, and an assistant message is a
    // group of block rows, so these hold message ids and never row ids. Only the head
    // changes per streamed delta, so the history set is keyed on mounted history alone.
    const mountedHistoryMessageIds = useMemo(() => {
      const ids = new Set(baseRenderModel.history.map(getStreamItemMessageId));
      for (const turn of presentation.turns.turnsByHostId.values()) {
        if (!turn.expanded) continue;
        for (const item of turn.items) {
          ids.add(getStreamItemMessageId(item));
        }
      }
      return ids;
    }, [baseRenderModel.history, presentation.turns.turnsByHostId]);
    const mountedMessageIds = useMemo(() => {
      const liveHeadMessageIds = new Set(
        baseRenderModel.segments.liveHead.map(getStreamItemMessageId),
      );
      return {
        has: (messageId: string) =>
          mountedHistoryMessageIds.has(messageId) || liveHeadMessageIds.has(messageId),
      };
    }, [baseRenderModel.segments.liveHead, mountedHistoryMessageIds]);
    // A message the conversation search opened: the outline's machinery (the prompt index, the jump that loads the
    // message's window) runs for this view from then on, whether or not the outline is shown.
    const searchJumpPending = useSearchJumpStore((state) => state.pending?.agentId === agentId);
    const [searchJumpedAgent, setSearchJumpedAgent] = useState<string | null>(null);
    const searchJumped = searchJumpedAgent === agentId;
    const chatOutline = useChatOutline({
      agentId,
      serverId: resolvedServerId,
      timelineEpoch,
      tail: effectiveStreamItems,
      head: effectiveStreamHead,
      enabled: supportsChatOutline && (chatOutlineEnabled || searchJumpPending || searchJumped),
      viewportRef,
      onJumpError: handleTimelineHistoryLoadError,
      mountedHistoryMessageIds,
      revealLoadedMessage: revealLoadedHistory,
    });

    const chatOutlineReady = chatOutline.ready;
    const jumpToMessage = chatOutline.jumpToPrompt;
    useEffect(() => {
      if (!searchJumpPending || !chatOutlineReady) return;
      const jump = useSearchJumpStore.getState().take(agentId);
      if (!jump) return;
      setSearchJumpedAgent(agentId);
      jumpToMessage(jump.seq);
    }, [agentId, chatOutlineReady, jumpToMessage, searchJumpPending]);

    useImperativeHandle(
      ref,
      () => ({
        scrollToBottom(reason = "jump-to-bottom") {
          viewportRef.current?.scrollToBottom(reason);
        },
        prepareForViewportChange() {
          viewportRef.current?.prepareForViewportChange();
        },
      }),
      [],
    );

    const scrollToBottom = useCallback(() => {
      if (!isTimelineDetached) {
        viewportRef.current?.scrollToBottom("jump-to-bottom");
        return;
      }
      void returnToTimelineTail({
        fetchTail: () =>
          getHostRuntimeStore().fetchAgentTimeline(resolvedServerId, agentId, {
            ...planTimelineTailFetch(),
          }),
        scrollToBottom: () => viewportRef.current?.scrollToBottom("jump-to-bottom"),
        onError: handleTimelineHistoryLoadError,
      });
    }, [agentId, handleTimelineHistoryLoadError, isTimelineDetached, resolvedServerId]);

    const setInlineDetailsExpanded = useCallback(
      (itemId: string, expanded: boolean) => {
        if (!streamRenderStrategy.shouldDisableParentScrollOnInlineDetailsExpansion()) {
          return;
        }
        setExpandedInlineToolCallIds((previous) => {
          const next = new Set(previous);
          if (expanded) {
            next.add(itemId);
          } else {
            next.delete(itemId);
          }
          return next;
        });
      },
      [streamRenderStrategy],
    );

    // every reason to stop following the newest text comes here (stop-following.ts)
    const stopFollowing = useCallback((hint: StopFollowingHint) => {
      viewportRef.current?.stopFollowing(hint);
    }, []);

    const setTurnExpanded = useCallback((hostId: string, expanded: boolean) => {
      // A turn opens below its summary line; keep that line under the reader's pointer.
      stopFollowing("opened-turn");
      setExpandedTurnHostIds((previous) => {
        if (previous.has(hostId) === expanded) return previous;
        const next = new Set(previous);
        if (expanded) {
          next.add(hostId);
        } else {
          next.delete(hostId);
        }
        return next;
      });
    }, []);
    // Chat find reveals a match inside a collapsed turn by opening the turn first.
    const revealLoadedMessage = useStableEvent((messageId: string): boolean => {
      const hostId = presentation.turns.hostIdByFoldedMessageId.get(messageId);
      if (hostId && !expandedTurnHostIds.has(hostId)) {
        setTurnExpanded(hostId, true);
        return true;
      }
      return revealLoadedHistory(messageId);
    });
    // Read through stable events so a collapse rerun does not change the renderer identity;
    // rows whose turn state changed are revised through `historyRowRevision`.
    const getCollapsedTurn = useStableEvent((hostId: string) =>
      presentation.turns.turnsByHostId.get(hostId),
    );
    const getTurnIndent = useStableEvent((_layoutItem: StreamLayoutItem): TurnIndent => "none");

    const setToolCallGroupExpanded = useCallback((groupId: string, expanded: boolean) => {
      setExpandedToolCallGroupIds((previous) => {
        const next = new Set(previous);
        if (expanded) {
          next.add(groupId);
        } else {
          next.delete(groupId);
        }
        return next;
      });
    }, []);

    const renderFoldedTurnItemRef = useRef<
      ((layoutItem: StreamLayoutItem, expandedGroups: ReadonlySet<string>) => ReactNode) | null
    >(null);
    const renderFoldedTurnItems = useStableEvent(
      (turn: CollapsedTurn, expandedGroups: ReadonlySet<string>) => {
        const renderItem = renderFoldedTurnItemRef.current;
        if (!renderItem) return null;
        const items = turn.items;
        return items.map((foldedItem, index) => {
          const aboveItem = index > 0 ? (items[index - 1] ?? null) : null;
          const belowItem = index < items.length - 1 ? (items[index + 1] ?? null) : null;
          const gapBelow = getGapBetweenStreamItems(foldedItem, belowItem);
          const foldedLayoutItem: StreamLayoutItem = {
            item: foldedItem,
            aboveItem,
            belowItem,
            gapBelow,
            assistantSpacing: getAssistantMessageSpacing({ item: foldedItem }),
            completedFooter: null,
            toolSequence: "none",
            isFirstInUserGroup: false,
            isLastInUserGroup: false,
            isLastInToolSequence: index === items.length - 1,
            frameOrder: "content-then-footer",
            phase: "complete",
          };
          const content = renderItem(foldedLayoutItem, expandedGroups);
          if (!content) return null;
          return (
            <View key={foldedItem.id} style={gapBelow > 0 ? { marginBottom: gapBelow } : undefined}>
              {content}
            </View>
          );
        });
      },
    );

    const renderUserMessageItem = useCallback(
      (layoutItem: StreamLayoutItem, item: Extract<StreamItem, { kind: "user_message" }>) => {
        const collapsedTurn = getCollapsedTurn(item.id);
        // a schedule's message (yyc/schedules.tsx): marked as the schedule's, not the person's
        const scheduled = parseScheduledMessage(item.text);
        const message = scheduled ? (
          <ScheduledMessage rule={scheduled.rule} prompt={scheduled.prompt} timestamp={item.timestamp.getTime()} />
        ) : (
          <UserMessage
            serverId={resolvedServerId}
            agentId={agentId}
            messageId={item.messageId}
            message={item.text}
            images={item.images}
            attachments={item.attachments}
            timestamp={item.timestamp.getTime()}
            capabilities={context.capabilities}
            client={client}
            isFirstInGroup={layoutItem.isFirstInUserGroup}
            isLastInGroup={layoutItem.isLastInUserGroup}
            isPending={
              item.clientMessageId !== undefined &&
              pendingClientMessageIds.has(item.clientMessageId)
            }
            onCancelPending={
              item.clientMessageId !== undefined && cancellableIds.has(item.clientMessageId)
                ? () => cancelOutboxEntry(item.clientMessageId as string)
                : undefined
            }
          />
        );
        if (!collapsedTurn) {
          return message;
        }
        return (
          <>
            {message}
            <TurnSummaryLine
              turn={collapsedTurn}
              onExpandedChange={setTurnExpanded}
              renderItems={renderFoldedTurnItems}
              expandedToolCallGroupIds={expandedToolCallGroupIds}
            />
          </>
        );
      },
      [
        context.capabilities,
        agentId,
        client,
        cancellableIds,
        expandedToolCallGroupIds,
        getCollapsedTurn,
        pendingClientMessageIds,
        renderFoldedTurnItems,
        resolvedServerId,
        setTurnExpanded,
      ],
    );

    const renderAssistantMessageItem = useCallback(
      (layoutItem: StreamLayoutItem, item: Extract<StreamItem, { kind: "assistant_message" }>) => {
        // the reply of a turn whose prompt is above the loaded history carries that turn's summary line
        const headlessTurn = getCollapsedTurn(item.id);
        const message = (
          <AssistantFileLinkResolverProvider
            client={client}
            serverId={resolvedServerId}
            workspaceRoot={workspaceRoot}
            onOpenWorkspaceFile={handleInlinePathPress}
            toast={toast}
          >
            <ChatFindExpansion messageId={getStreamItemMessageId(item)}>
              {(renderFullContent) => (
                <AssistantMessage
                  renderFullContent={renderFullContent}
                  occurrenceKey={createAssistantImageOccurrenceKey({ agentId, itemId: item.id })}
                  message={item.text}
                  timestamp={item.timestamp.getTime()}
                  workspaceRoot={workspaceRoot}
                  serverId={resolvedServerId}
                  client={client}
                  spacing={layoutItem.assistantSpacing}
                  phase={layoutItem.phase}
                />
              )}
            </ChatFindExpansion>
          </AssistantFileLinkResolverProvider>
        );
        if (!headlessTurn) return message;
        return (
          <>
            <TurnSummaryLine
              turn={headlessTurn}
              onExpandedChange={setTurnExpanded}
              renderItems={renderFoldedTurnItems}
              expandedToolCallGroupIds={expandedToolCallGroupIds}
            />
            {message}
          </>
        );
      },
      [
        agentId,
        client,
        expandedToolCallGroupIds,
        getCollapsedTurn,
        handleInlinePathPress,
        renderFoldedTurnItems,
        resolvedServerId,
        setTurnExpanded,
        toast,
        workspaceRoot,
      ],
    );

    const lastStreamItemId = useMemo(
      () => presentation.head.at(-1)?.id ?? presentation.tail.at(-1)?.id ?? null,
      [presentation.head, presentation.tail],
    );
    const setThoughtExpanded = useCallback((itemId: string, expanded: boolean) => {
      thoughtExpandedRef.current.set(itemId, expanded);
    }, []);
    const renderThoughtItem = useCallback(
      (layoutItem: StreamLayoutItem, item: Extract<StreamItem, { kind: "thought" }>) => {
        return (
          <ThoughtSlot
            itemId={item.id}
            onInlineDetailsExpandedChangeByItemId={setInlineDetailsExpanded}
            onToggleExpandedByItemId={setThoughtExpanded}
            text={item.text}
            status={item.status}
            isLastInSequence={layoutItem.isLastInToolSequence}
            defaultExpanded={thoughtExpandedRef.current.get(item.id) ?? autoExpandReasoning}
            revealInPlace={item.id === lastStreamItemId}
          />
        );
      },
      [autoExpandReasoning, lastStreamItemId, setInlineDetailsExpanded, setThoughtExpanded],
    );

    const renderSingleToolCallItem = useCallback(
      (
        item: Extract<StreamItem, { kind: "tool_call" }>,
        isLastInSequence: boolean,
        maxDetailHeight?: number,
      ) => {
        const { payload } = item;

        if (payload.source === "agent") {
          const data = payload.data;

          // the AI's schedules API call (yyc/schedules.tsx): a card with what was set, once its answer is in
          if (data.detail.type === "shell") {
            const call = readScheduleCall(data.detail.command, data.detail.output);
            if (call) return <ScheduleToolCard sessionId={agentId} call={call} />;
          }

          // an AI update to `/project/MEMORY.md` or `/project/AGENTS.md` (yyc/projects/project-memory-card.tsx)
          const memoryCall = readProjectMemoryCall(data.detail);
          if (memoryCall) return <ProjectMemoryToolCard sessionId={agentId} call={memoryCall} />;

          // a question to the person or a wait on the person (yyc/person-cards.tsx): where it was asked until the AI
          // has read the answer, then on the call that read it
          const asked = readPersonAsk(data.metadata);
          if (asked) {
            const view = cardViewWhereAsked(asked);
            return <AnimatedPersonCard card={asked} view={view} />;
          }
          const read = readPersonRead(data.metadata);
          if (read.length > 0) {
            return (
              <>
                {read.map((card) => (
                  <PersonCardView key={card.id} card={card} view="read" />
                ))}
              </>
            );
          }

          // files sent to the person: the SendUserFile call, or whichever call sent them (a harness without
          // that tool sends from a shell command)
          if (isSentFilesCall(data.name, data.metadata)) {
            return (
              <SentFilesCards
                sessionId={agentId}
                files={readSentFiles(data.metadata)}
                caption={readSentCaption(data.metadata, data.detail)}
                isLastInSequence={isLastInSequence}
              />
            );
          }

          if (
            data.name === "speak" &&
            data.detail.type === "unknown" &&
            typeof data.detail.input === "string" &&
            data.detail.input.trim()
          ) {
            return (
              <SpeakMessage message={data.detail.input} timestamp={item.timestamp.getTime()} />
            );
          }

          return (
            <ToolCallSlot
              itemId={item.id}
              onInlineDetailsExpandedChangeByItemId={setInlineDetailsExpanded}
              toolName={data.name}
              error={data.error}
              status={data.status}
              detail={data.detail}
              cwd={context.cwd}
              serverId={resolvedServerId}
              metadata={data.metadata}
              agentMessage={data.agentMessage}
              isLastInSequence={isLastInSequence}
              revealInPlace={item.id === lastStreamItemId}
              onOpenFilePath={handleToolCallOpenFile}
              maxDetailHeight={maxDetailHeight}
            />
          );
        }

        const data = payload.data;
        return (
          <ToolCallSlot
            itemId={item.id}
            onInlineDetailsExpandedChangeByItemId={setInlineDetailsExpanded}
            toolName={data.toolName}
            args={data.arguments}
            result={data.result}
            status={data.status}
            isLastInSequence={isLastInSequence}
            revealInPlace={item.id === lastStreamItemId}
            onOpenFilePath={handleToolCallOpenFile}
            maxDetailHeight={maxDetailHeight}
          />
        );
      },
      [
        agentId,
        context.cwd,
        lastStreamItemId,
        resolvedServerId,
        setInlineDetailsExpanded,
        handleToolCallOpenFile,
      ],
    );

    // Read through a stable event so live group updates do not change the renderer identity
    // every tick; history hosts whose group changed are revised through `historyRowRevision`.
    const getToolCallGroup = useStableEvent((hostId: string) =>
      presentation.groupsByHostId.get(hostId),
    );
    const renderGroupedToolCall = useCallback(
      (call: Extract<StreamItem, { kind: "tool_call" }>, isLast: boolean) =>
        renderSingleToolCallItem(call, isLast, GROUPED_TOOL_CALL_DETAIL_MAX_HEIGHT),
      [renderSingleToolCallItem],
    );
    const renderToolCallItem = useCallback(
      (
        layoutItem: StreamLayoutItem,
        item: Extract<StreamItem, { kind: "tool_call" }>,
        expandedGroups: ReadonlySet<string> = expandedToolCallGroupIds,
      ) => {
        const group = getToolCallGroup(item.id);
        if (!group) {
          return renderSingleToolCallItem(item, layoutItem.isLastInToolSequence);
        }
        const expanded = expandedGroups.has(group.run.id);
        return (
          <OverviewToolCallGroupView
            group={group}
            expanded={expanded}
            isLastInSequence={layoutItem.isLastInToolSequence}
            onExpandedChange={setToolCallGroupExpanded}
            renderCall={renderGroupedToolCall}
          />
        );
      },
      [
        expandedToolCallGroupIds,
        getToolCallGroup,
        renderGroupedToolCall,
        renderSingleToolCallItem,
        setToolCallGroupExpanded,
      ],
    );

    const renderStreamItemContent = useCallback(
      (layoutItem: StreamLayoutItem, expandedGroups?: ReadonlySet<string>) => {
        const item = layoutItem.item;
        switch (item.kind) {
          case "user_message":
            return renderUserMessageItem(layoutItem, item);

          case "assistant_message":
            return renderAssistantMessageItem(layoutItem, item);

          case "thought":
            return renderThoughtItem(layoutItem, item);

          case "tool_call":
            return renderToolCallItem(layoutItem, item, expandedGroups);

          case "notification":
            return <Notification level={item.level} message={item.message} />;

          case "todo_list":
            return item.hideInline ? null : (
              <TodoListCard items={item.items} activity={item.activity} />
            );

          case "compaction":
            return (
              <CompactionMarker
                status={item.status}
                trigger={item.trigger}
                preTokens={item.preTokens}
              />
            );

          case "plugin":
            return (
              <PluginTimelineItemView agentId={agentId} item={item} serverId={resolvedServerId} />
            );

          default:
            return null;
        }
      },
      [
        agentId,
        renderUserMessageItem,
        renderAssistantMessageItem,
        renderThoughtItem,
        renderToolCallItem,
        resolvedServerId,
      ],
    );
    renderFoldedTurnItemRef.current = renderStreamItemContent;

    const bottomTurnFooterHost = streamLayout.auxiliaryTurnFooter;

    const renderStreamItem = useCallback(
      (layoutItem: StreamLayoutItem) => {
        const content = renderStreamItemContent(layoutItem);
        return renderStreamItemWithTurnFooter({
          content,
          layoutItem,
          turnIndent: getTurnIndent(layoutItem),
          strategy: streamRenderStrategy,
          supportsTimelineCursor: supportsAgentForkContextCursor,
          // CloudCLI's server has no fork of a conversation from a point (docs/paseo-ui.md)
          onForkAssistantTurn: undefined,
        });
      },
      [
        getTurnIndent,
        renderStreamItemContent,
        streamRenderStrategy,
        supportsAgentForkContextCursor,
      ],
    );

    const pendingPermissionItems = useMemo(
      () => Array.from(pendingPermissions.values()).filter((perm) => perm.agentId === agentId),
      [pendingPermissions, agentId],
    );

    const pendingPermissionsNode = useMemo(
      () =>
        renderPendingPermissionsNode({
          pendingPermissions: pendingPermissionItems,
          client,
        }),
      [client, pendingPermissionItems],
    );
    // a conversation moved to another harness: its next reply begins by summing up what came before
    const summarisingLabel = useSummarisingLabel(agentId, isTurnActive);
    const turnFooterNode = useMemo(
      () =>
        isTurnActive || bottomTurnFooterHost ? (
          <TurnFooter
            isRunning={isTurnActive}
            inFlightTurnStartedAt={baseRenderModel.turnTiming.runningStartedAt}
            workingLabel={summarisingLabel}
            host={bottomTurnFooterHost}
            strategy={streamRenderStrategy}
            supportsTimelineCursor={supportsAgentForkContextCursor}
            // CloudCLI's server has no fork of a conversation from a point (docs/paseo-ui.md)
            onForkAssistantTurn={undefined}
            onForkInFlightTurn={undefined}
          />
        ) : null,
      [
        isTurnActive,
        summarisingLabel,
        baseRenderModel.turnTiming.runningStartedAt,
        bottomTurnFooterHost,
        streamRenderStrategy,
        supportsAgentForkContextCursor,
      ],
    );
    const renderModel = useMemo<AgentStreamRenderModel>(() => {
      return {
        ...baseRenderModel,
        boundary: baseRenderModel.boundary,
        auxiliary: {
          pendingPermissions: pendingPermissionsNode,
          turnFooter: turnFooterNode,
        },
      };
    }, [baseRenderModel, pendingPermissionsNode, turnFooterNode]);

    const emptyStateStyle = useMemo(() => [stylesheet.emptyState, stylesheet.contentWrapper], []);
    const scrollToBottomContainerStyle = useMemo(
      () => [
        stylesheet.scrollToBottomContainer,
        { bottom: resolveBottomOverlayControlOffset(bottomOverlayControlClearance) },
      ],
      [bottomOverlayControlClearance],
    );
    const listEmptyComponent = useMemo(
      () =>
        renderListEmptyComponent({
          renderModel,
          emptyStateStyle,
          emptyText: t("agentStream.empty"),
        }),
      [renderModel, emptyStateStyle, t],
    );

    const { boundary, auxiliary } = renderModel;

    const layoutHistoryItemById = useMemo(() => {
      const itemById = new Map<string, StreamLayoutItem>();
      for (const item of streamLayout.history) {
        itemById.set(item.item.id, item);
      }
      return itemById;
    }, [streamLayout.history]);

    const layoutLiveHeadItemById = useMemo(() => {
      const itemById = new Map<string, StreamLayoutItem>();
      for (const item of streamLayout.liveHead) {
        itemById.set(item.item.id, item);
      }
      return itemById;
    }, [streamLayout.liveHead]);

    const handleReadingPositionChange = useStableEvent((rowId: string | null) => {
      const row =
        rowId === null
          ? undefined
          : (layoutHistoryItemById.get(rowId) ?? layoutLiveHeadItemById.get(rowId));
      chatOutline.reportReadingPosition(row?.item.timelineCursor?.seq ?? null);
    });

    const renderHistoryRow = useCallback(
      (item: StreamItem) =>
        renderStreamRow({
          item,
          layoutItemById: layoutHistoryItemById,
          renderStreamItem,
        }),
      [layoutHistoryItemById, renderStreamItem],
    );

    const renderHistoryVirtualizedRow = useCallback<
      StreamSegmentRenderers["renderHistoryVirtualizedRow"]
    >((item) => renderHistoryRow(item), [renderHistoryRow]);
    const renderHistoryMountedRow = useCallback<StreamSegmentRenderers["renderHistoryMountedRow"]>(
      (item) => renderHistoryRow(item),
      [renderHistoryRow],
    );
    // useStableEvent keeps the function reference stable across flushes.
    // layoutLiveHeadItemById and renderStreamItem are read from the ref at call time,
    // so the live-head render always uses the latest layout without causing renderers
    // to be a new object on every text-chunk flush.
    const renderLiveHeadRow: StreamSegmentRenderers["renderLiveHeadRow"] = useStableEvent(
      (item: StreamItem) =>
        renderStreamRow({
          item,
          layoutItemById: layoutLiveHeadItemById,
          renderStreamItem,
        }),
    );
    const renderLiveAuxiliary = useCallback<StreamSegmentRenderers["renderLiveAuxiliary"]>(() => {
      const existingTailSpacing =
        auxiliary.turnFooter && !auxiliary.pendingPermissions ? TURN_FOOTER_BOTTOM_SPACING : 0;
      const bottomOverlayInset = resolveBottomOverlayTailInset({
        requiredTailClearance: bottomOverlayTailClearance,
        existingTailSpacing,
      });
      return renderLiveAuxiliaryNode({
        pendingPermissions: auxiliary.pendingPermissions,
        turnFooter: auxiliary.turnFooter,
        bottomOverlayInset,
      });
    }, [auxiliary.pendingPermissions, auxiliary.turnFooter, bottomOverlayTailClearance]);

    const renderers = useMemo<StreamSegmentRenderers>(
      () => ({
        renderHistoryVirtualizedRow,
        renderHistoryMountedRow,
        renderLiveHeadRow,
        renderLiveAuxiliary,
      }),
      [
        renderHistoryVirtualizedRow,
        renderHistoryMountedRow,
        renderLiveHeadRow,
        renderLiveAuxiliary,
      ],
    );

    const streamScrollEnabled =
      !streamRenderStrategy.shouldDisableParentScrollOnInlineDetailsExpansion() ||
      expandedInlineToolCallIds.size === 0;
    const { nestedItemIds } = presentation.turns;
    const historyRowRevision = useMemo(
      () => ({
        contentById: presentation.historyGroupUpdatesByHostId,
        displayStateById: {
          has: (id: string) =>
            expandedToolCallGroupIds.has(id) ||
            expandedTurnHostIds.has(id) ||
            nestedItemIds.has(id),
        },
        globalDisplayState: isMobile,
      }),
      [
        expandedToolCallGroupIds,
        expandedTurnHostIds,
        isMobile,
        nestedItemIds,
        presentation.historyGroupUpdatesByHostId,
      ],
    );

    const findItems = useMemo(
      () => [...effectiveStreamItems, ...(effectiveStreamHead ?? [])],
      [effectiveStreamItems, effectiveStreamHead],
    );
    return (
      <ChatFind
        agentId={agentId}
        serverId={resolvedServerId}
        epoch={timelineEpoch}
        items={findItems}
        viewportRef={viewportRef}
        revealLoadedMessage={revealLoadedMessage}
        visibleMessageIds={mountedMessageIds}
      >
        <StopFollowingContext.Provider value={stopFollowing}>
          <AssistantSelectionCopySurface style={stylesheet.container}>
            <MessageOuterSpacingProvider disableOuterSpacing>
              {streamRenderStrategy.render({
                agentId,
                segments: renderModel.segments,
                historyRowRevision,
                liveHeadRowRevision: expandedToolCallGroupIds,
                boundary,
                renderers,
                listEmptyComponent,
                viewportRef,
                routeBottomAnchorRequest,
                isAuthoritativeHistoryReady,
                onNearBottomChange: setIsNearBottom,
                onReadingPositionChange: handleReadingPositionChange,
                onNearHistoryStart: loadOlder,
                isLoadingOlderHistory: isLoadingOlder,
                hasOlderHistory: hasOlder,
                olderHistoryProgressKey: progressKey,
                scrollEnabled: streamScrollEnabled,
                listStyle: stylesheet.list,
                baseListContentContainerStyle: stylesheet.listContentContainer,
                forwardListContentContainerStyle: stylesheet.forwardListContentContainer,
                contentMaxWidth,
              })}
            </MessageOuterSpacingProvider>
            <ChatOutlineRail
              prompts={chatOutlineEnabled ? chatOutline.prompts : NO_OUTLINE_PROMPTS}
              activePrompt={chatOutline.activePrompt}
              onJumpToPrompt={chatOutline.jumpToPrompt}
            />
            {(!isNearBottom || isTimelineDetached) && (
              <View style={scrollToBottomContainerStyle} pointerEvents="box-none">
                <Animated.View entering={scrollIndicatorFadeIn} exiting={scrollIndicatorFadeOut}>
                  <Pressable
                    style={stylesheet.scrollToBottomButton}
                    onPress={scrollToBottom}
                    accessibilityRole="button"
                    accessibilityLabel={t("agentStream.scrollToBottom")}
                    testID="scroll-to-bottom-button"
                  >
                    <ChevronDown size={24} color={stylesheet.scrollToBottomIcon.color} />
                  </Pressable>
                </Animated.View>
              </View>
            )}
          </AssistantSelectionCopySurface>
        </StopFollowingContext.Provider>
      </ChatFind>
    );
  },
);

function agentCapabilityFlagsEqual(
  left: AgentCapabilityFlags | undefined,
  right: AgentCapabilityFlags | undefined,
): boolean {
  return AGENT_CAPABILITY_FLAG_KEYS.every((key) => left?.[key] === right?.[key]);
}

function collectAgentProjectPlacementDiffs(
  left: AgentScreenAgent["projectPlacement"],
  right: AgentScreenAgent["projectPlacement"],
): string[] {
  const reasons: string[] = [];
  if (left?.checkout?.cwd !== right?.checkout?.cwd) {
    reasons.push("agent.projectPlacement.checkout.cwd");
  }
  if (left?.checkout?.isGit !== right?.checkout?.isGit) {
    reasons.push("agent.projectPlacement.checkout.isGit");
  }
  if (left?.projectName !== right?.projectName) {
    reasons.push("agent.projectPlacement.projectName");
  }
  if (left?.projectKey !== right?.projectKey) {
    reasons.push("agent.projectPlacement.projectKey");
  }
  return reasons;
}

function collectAgentSetupDiffs(left: AgentScreenAgent, right: AgentScreenAgent): string[] {
  const reasons: string[] = [];
  if (left.provider !== right.provider) reasons.push("agent.provider");
  if (left.currentModeId !== right.currentModeId) reasons.push("agent.currentModeId");
  if (left.model !== right.model) reasons.push("agent.model");
  if (left.thinkingOptionId !== right.thinkingOptionId) {
    reasons.push("agent.thinkingOptionId");
  }
  if (left.runtimeInfo?.modeId !== right.runtimeInfo?.modeId) {
    reasons.push("agent.runtimeInfo.modeId");
  }
  if (left.runtimeInfo?.model !== right.runtimeInfo?.model) {
    reasons.push("agent.runtimeInfo.model");
  }
  if (left.runtimeInfo?.thinkingOptionId !== right.runtimeInfo?.thinkingOptionId) {
    reasons.push("agent.runtimeInfo.thinkingOptionId");
  }
  if (left.features !== right.features) reasons.push("agent.features");
  return reasons;
}

function collectAgentScreenAgentDiffs(left: AgentScreenAgent, right: AgentScreenAgent): string[] {
  const reasons: string[] = [];
  if (left.serverId !== right.serverId) reasons.push("agent.serverId");
  if (left.id !== right.id) reasons.push("agent.id");
  if (left.workspaceId !== right.workspaceId) reasons.push("agent.workspaceId");
  if (left.status !== right.status) reasons.push("agent.status");
  if (left.cwd !== right.cwd) reasons.push("agent.cwd");
  if (!agentCapabilityFlagsEqual(left.capabilities, right.capabilities)) {
    reasons.push("agent.capabilities");
  }
  if (left.lastError !== right.lastError) reasons.push("agent.lastError");
  reasons.push(...collectAgentSetupDiffs(left, right));
  reasons.push(...collectAgentProjectPlacementDiffs(left.projectPlacement, right.projectPlacement));
  return reasons;
}

function bottomAnchorRouteRequestsEqual(
  left: BottomAnchorRouteRequest | null | undefined,
  right: BottomAnchorRouteRequest | null | undefined,
): boolean {
  return (
    left?.agentId === right?.agentId &&
    left?.reason === right?.reason &&
    left?.requestKey === right?.requestKey
  );
}

function historyPaginationPropsEqual(
  left: AgentStreamViewProps["historyPagination"],
  right: AgentStreamViewProps["historyPagination"],
): boolean {
  return (
    left?.hasOlder === right?.hasOlder &&
    left?.isLoadingOlder === right?.isLoadingOlder &&
    left?.progressKey === right?.progressKey &&
    left?.onLoadOlder === right?.onLoadOlder
  );
}

function agentStreamViewPropsEqual(
  left: AgentStreamViewProps,
  right: AgentStreamViewProps,
): boolean {
  const reasons: string[] = [];
  if (left.agentId !== right.agentId) reasons.push("agentId");
  if (left.serverId !== right.serverId) reasons.push("serverId");
  reasons.push(...collectAgentScreenAgentDiffs(left.context, right.context));
  if (left.streamItems !== right.streamItems) reasons.push("streamItems");
  if (left.streamHead !== right.streamHead) reasons.push("streamHead");
  if (left.pendingPermissions !== right.pendingPermissions) reasons.push("pendingPermissions");
  if (left.pendingMessageSubmissions !== right.pendingMessageSubmissions) {
    reasons.push("pendingMessageSubmissions");
  }
  if (left.turnPresentation !== right.turnPresentation) reasons.push("turnPresentation");
  if (
    !bottomAnchorRouteRequestsEqual(left.routeBottomAnchorRequest, right.routeBottomAnchorRequest)
  ) {
    reasons.push("routeBottomAnchorRequest");
  }
  if (left.isAuthoritativeHistoryReady !== right.isAuthoritativeHistoryReady) {
    reasons.push("isAuthoritativeHistoryReady");
  }
  if (left.bottomOverlayTailClearance !== right.bottomOverlayTailClearance) {
    reasons.push("bottomOverlayTailClearance");
  }
  if (left.bottomOverlayControlClearance !== right.bottomOverlayControlClearance) {
    reasons.push("bottomOverlayControlClearance");
  }
  if (left.toast !== right.toast) reasons.push("toast");
  if (left.onOpenWorkspaceFile !== right.onOpenWorkspaceFile) reasons.push("onOpenWorkspaceFile");
  if (left.readOnly !== right.readOnly) reasons.push("readOnly");
  if (!historyPaginationPropsEqual(left.historyPagination, right.historyPagination)) {
    reasons.push("historyPagination");
  }
  recordRenderProfileReasons(`AgentStreamView:${right.agentId}`, reasons);
  return reasons.length === 0;
}

export const AgentStreamView = memo(AgentStreamViewComponent, agentStreamViewPropsEqual);
AgentStreamView.displayName = "AgentStreamView";

interface ToolCallSlotProps extends Omit<
  ComponentProps<typeof ToolCall>,
  "onInlineDetailsExpandedChange"
> {
  itemId: string;
  onInlineDetailsExpandedChangeByItemId: (itemId: string, expanded: boolean) => void;
}

interface ThoughtSlotProps {
  itemId: string;
  onInlineDetailsExpandedChangeByItemId: (itemId: string, expanded: boolean) => void;
  onToggleExpandedByItemId: (itemId: string, expanded: boolean) => void;
  text: string;
  status: Extract<StreamItem, { kind: "thought" }>["status"];
  isLastInSequence: boolean;
  defaultExpanded: boolean;
  revealInPlace?: boolean;
}

// Reasoning text shows as it arrives, as assistant text does; see @/hooks/use-revealed-text.
function ThoughtSlot({
  itemId,
  onInlineDetailsExpandedChangeByItemId,
  onToggleExpandedByItemId,
  text,
  status,
  isLastInSequence,
  defaultExpanded,
  revealInPlace = false,
}: ThoughtSlotProps) {
  const revealedText = useRevealedText(text, status === "ready" ? "complete" : "streaming");
  const handleToggleExpanded = useCallback(
    (expanded: boolean) => onToggleExpandedByItemId(itemId, expanded),
    [itemId, onToggleExpandedByItemId],
  );
  return (
    <ToolCallSlot
      itemId={itemId}
      onInlineDetailsExpandedChangeByItemId={onInlineDetailsExpandedChangeByItemId}
      onToggleExpanded={handleToggleExpanded}
      toolName="thinking"
      args={revealedText}
      status={status === "ready" ? "completed" : "executing"}
      isLastInSequence={isLastInSequence}
      defaultExpanded={defaultExpanded}
      revealInPlace={revealInPlace}
    />
  );
}

function ToolCallSlot({
  itemId,
  onInlineDetailsExpandedChangeByItemId,
  ...rest
}: ToolCallSlotProps) {
  const handleExpandedChange = useCallback(
    (expanded: boolean) => onInlineDetailsExpandedChangeByItemId(itemId, expanded),
    [onInlineDetailsExpandedChangeByItemId, itemId],
  );
  return <ToolCall {...rest} onInlineDetailsExpandedChange={handleExpandedChange} />;
}

const ThemedLoadingSpinner = withUnistyles(LoadingSpinner);
const ThemedCheckIcon = withUnistyles(Check);
const ThemedXIcon = withUnistyles(X);

const primaryColorMapping = (theme: Theme) => ({
  color: theme.colors.foreground,
});
const mutedColorMapping = (theme: Theme) => ({
  color: theme.colors.foregroundMuted,
});

const pressableStyle = ({
  pressed,
  hovered = false,
}: PressableStateCallbackType & { hovered?: boolean }) => [
  permissionStyles.optionButton,
  hovered ? permissionStyles.optionButtonHovered : null,
  pressed ? permissionStyles.optionButtonPressed : null,
];

interface PermissionActionButtonProps {
  action: AgentPermissionAction;
  isRespondingAction: boolean;
  isResponding: boolean;
  isPrimary: boolean;
  Icon: typeof ThemedCheckIcon;
  testID: string;
  onPress: (action: AgentPermissionAction) => void;
}

function PermissionActionButton({
  action,
  isRespondingAction,
  isResponding,
  isPrimary,
  Icon,
  testID,
  onPress,
}: PermissionActionButtonProps) {
  const handlePress = useCallback(() => onPress(action), [onPress, action]);
  const optionTextStyle = isPrimary
    ? [permissionStyles.optionText, permissionStyles.optionTextPrimary]
    : permissionStyles.optionText;
  const colorMapping = isPrimary ? primaryColorMapping : mutedColorMapping;
  return (
    <Pressable
      accessibilityRole="button"
      testID={testID}
      style={pressableStyle}
      onPress={handlePress}
      disabled={isResponding}
    >
      {isRespondingAction ? (
        <ThemedLoadingSpinner size="small" uniProps={colorMapping} />
      ) : (
        <View style={permissionStyles.optionContent}>
          <Icon size={14} uniProps={colorMapping} />
          <Text style={optionTextStyle}>{action.label}</Text>
        </View>
      )}
    </Pressable>
  );
}

function PermissionRequestCard({
  permission,
  client,
}: {
  permission: PendingPermission;
  client: DaemonClient | null;
}) {
  const { t } = useTranslation();
  const isMobile = useIsCompactFormFactor();

  const { request } = permission;
  const isPlanRequest = request.kind === "plan";
  const title = isPlanRequest
    ? t("agentStream.permission.plan")
    : (request.title ?? request.name ?? t("agentStream.permission.required"));
  const description = request.description ?? "";
  const resolvedToolCallDetail = useMemo(
    () =>
      request.detail ?? {
        type: "unknown" as const,
        input: request.input ?? null,
        output: null,
      },
    [request.detail, request.input],
  );
  const resolvedActions = useMemo((): AgentPermissionAction[] => {
    if (request.kind === "question") {
      return [];
    }
    if (Array.isArray(request.actions) && request.actions.length > 0) {
      return request.actions;
    }
    return [
      {
        id: "reject",
        label: t("agentStream.permission.deny"),
        behavior: "deny",
        variant: "danger",
        intent: "dismiss",
      },
      {
        id: "accept",
        label: isPlanRequest
          ? t("agentStream.permission.implement")
          : t("agentStream.permission.accept"),
        behavior: "allow",
        variant: "primary",
      },
    ];
  }, [isPlanRequest, request, t]);

  const planMarkdown = useMemo(() => {
    if (!request) {
      return undefined;
    }
    const planFromMetadata =
      typeof request.metadata?.planText === "string" ? request.metadata.planText : undefined;
    if (planFromMetadata) {
      return planFromMetadata;
    }
    const candidate = request.input?.["plan"];
    if (typeof candidate === "string") {
      return candidate;
    }
    return undefined;
  }, [request]);

  const permissionMutation = useMutation({
    mutationFn: async (input: {
      agentId: string;
      requestId: string;
      response: AgentPermissionResponse;
    }) => {
      if (!client) {
        throw new Error(t("common.errors.daemonClientUnavailable"));
      }
      return client.respondToPermissionAndWait(
        input.agentId,
        input.requestId,
        input.response,
        15000,
      );
    },
  });
  const {
    reset: resetPermissionMutation,
    mutateAsync: respondToPermission,
    isPending: isResponding,
  } = permissionMutation;

  const [respondingActionId, setRespondingActionId] = useState<string | null>(null);

  useEffect(() => {
    resetPermissionMutation();
    setRespondingActionId(null);
  }, [permission.request.id, resetPermissionMutation]);
  const handleResponse = useCallback(
    (response: AgentPermissionResponse) => {
      respondToPermission({
        agentId: permission.agentId,
        requestId: permission.request.id,
        response,
      }).catch((error) => {
        console.error("[PermissionRequestCard] Failed to respond to permission:", error);
      });
    },
    [permission.agentId, permission.request.id, respondToPermission],
  );
  const handleActionPress = useCallback(
    (action: AgentPermissionAction) => {
      setRespondingActionId(action.id);
      if (action.behavior === "allow") {
        handleResponse({
          behavior: "allow",
          selectedActionId: action.id,
        });
        return;
      }
      handleResponse({
        behavior: "deny",
        selectedActionId: action.id,
        message: "Denied by user",
      });
    },
    [handleResponse],
  );

  const optionsContainerStyle = useMemo(
    () => [
      permissionStyles.optionsContainer,
      !isMobile && permissionStyles.optionsContainerDesktop,
    ],
    [isMobile],
  );

  if (request.kind === "question") {
    const responseFailed =
      permissionMutation.isError &&
      permissionMutation.variables?.agentId === permission.agentId &&
      permissionMutation.variables?.requestId === permission.request.id;
    const responseError = responseFailed ? t("message.question.responseFailed") : null;
    return (
      <QuestionFormCard
        permission={permission}
        onRespond={handleResponse}
        isResponding={isResponding}
        responseError={responseError}
      />
    );
  }

  const footer = (
    <>
      <Text testID="permission-request-question" style={permissionStyles.question}>
        {t("agentStream.permission.question")}
      </Text>

      <View style={optionsContainerStyle}>
        {resolvedActions.map((action) => {
          const isPrimary = action.variant === "primary";
          const isRespondingAction = respondingActionId === action.id;
          const Icon = action.behavior === "allow" ? ThemedCheckIcon : ThemedXIcon;
          let testID: string;
          if (action.behavior === "deny") testID = "permission-request-deny";
          else if (action.id === "accept" || action.id === "implement")
            testID = "permission-request-accept";
          else testID = `permission-request-action-${action.id}`;

          return (
            <PermissionActionButton
              key={action.id}
              action={action}
              isRespondingAction={isRespondingAction}
              isResponding={isResponding}
              isPrimary={isPrimary}
              Icon={Icon}
              testID={testID}
              onPress={handleActionPress}
            />
          );
        })}
      </View>
    </>
  );

  if (isPlanRequest && planMarkdown) {
    return (
      <PlanCard
        title={title}
        description={description}
        text={planMarkdown}
        outcome="pending"
        footer={footer}
        testID="permission-plan-card"
        disableOuterSpacing
      />
    );
  }

  return (
    <View style={permissionStyles.container}>
      <Text style={permissionStyles.title}>{title}</Text>

      {description ? <Text style={permissionStyles.description}>{description}</Text> : null}

      {planMarkdown ? (
        <PlanCard
          title={t("agentStream.permission.proposedPlan")}
          text={planMarkdown}
          testID="permission-plan-card"
          disableOuterSpacing
        />
      ) : null}

      {!isPlanRequest ? (
        <ToolCallDetailsContent detail={resolvedToolCallDetail} maxHeight={200} />
      ) : null}

      {footer}
    </View>
  );
}

const stylesheet = StyleSheet.create((theme) => ({
  container: {
    flex: 1,
    backgroundColor: theme.colors.surface0,
  },
  contentWrapper: {
    width: "100%",
    maxWidth: theme.contentMaxWidth,
    alignSelf: "center",
    paddingHorizontal: theme.spacing[2],
  },
  listContentContainer: {
    paddingVertical: 0,
    flexGrow: 1,
    paddingHorizontal: {
      xs: theme.spacing[3],
      md: theme.spacing[4],
    },
  },
  forwardListContentContainer: {
    paddingTop: theme.spacing[4],
    paddingBottom: theme.spacing[4],
  },
  list: {
    flex: 1,
  },
  streamItemWrapper: {
    width: "100%",
    maxWidth: theme.contentMaxWidth,
    alignSelf: "center",
    paddingHorizontal: theme.spacing[2],
  },
  emptyState: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    paddingVertical: theme.spacing[12],
  },
  permissionsContainer: {
    gap: theme.spacing[2],
  },
  listHeaderContent: {
    gap: theme.spacing[3],
  },
  syncingIndicator: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingVertical: theme.spacing[1],
    paddingLeft: theme.spacing[2],
  },
  syncingIndicatorText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
  },
  invertedWrapper: {
    transform: [{ scaleY: -1 }],
    width: "100%",
  },
  emptyStateText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    textAlign: "center",
  },
  scrollToBottomContainer: {
    position: "absolute",
    left: 0,
    right: 0,
    alignItems: "center",
  },
  scrollToBottomButton: {
    width: 48,
    height: 48,
    borderRadius: 24,
    backgroundColor: theme.colors.surface2,
    alignItems: "center",
    justifyContent: "center",
    ...theme.shadow.sm,
  },
  scrollToBottomIcon: {
    color: theme.colors.foreground,
  },
}));

const permissionStyles = StyleSheet.create((theme) => ({
  container: {
    marginVertical: theme.spacing[3],
    padding: theme.spacing[3],
    borderRadius: theme.spacing[2],
    borderWidth: 1,
    gap: theme.spacing[2],
    backgroundColor: theme.colors.surface1,
    borderColor: theme.colors.border,
  },
  title: {
    fontSize: theme.fontSize.base,
    lineHeight: 22,
    color: theme.colors.foreground,
  },
  description: {
    fontSize: theme.fontSize.base,
    lineHeight: 20,
    color: theme.colors.foregroundMuted,
  },
  section: {
    gap: theme.spacing[2],
  },
  sectionTitle: {
    fontSize: theme.fontSize.sm,
  },
  question: {
    fontSize: theme.fontSize.base,
    marginTop: theme.spacing[1],
    marginBottom: theme.spacing[1],
    color: theme.colors.foregroundMuted,
  },
  optionsContainer: {
    gap: theme.spacing[2],
  },
  optionsContainerDesktop: {
    flexDirection: "row",
    flexWrap: "wrap",
    justifyContent: "flex-start",
    alignItems: "center",
    width: "100%",
  },
  optionButton: {
    paddingVertical: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    borderRadius: theme.borderRadius.md,
    alignItems: "center",
    borderWidth: theme.borderWidth[1],
    backgroundColor: theme.colors.surface1,
    borderColor: theme.colors.borderAccent,
  },
  optionButtonHovered: {
    backgroundColor: theme.colors.surface2,
  },
  optionButtonPressed: {
    opacity: 0.9,
  },
  optionContent: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  optionText: {
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.normal,
    color: theme.colors.foregroundMuted,
  },
  optionTextPrimary: {
    color: theme.colors.foreground,
  },
}));

interface StreamItemWrapperProps {
  gapBelow: number;
  turnIndent: TurnIndent;
  children: ReactNode;
}

function StreamItemWrapper({ gapBelow, turnIndent, children }: StreamItemWrapperProps) {
  const wrapperStyle = useMemo(
    () => [
      stylesheet.streamItemWrapper,
      { marginBottom: turnIndent === "nested" || turnIndent === "openedHost" ? 0 : gapBelow },
    ],
    [gapBelow, turnIndent],
  );
  const gapStyle = useMemo(() => ({ paddingBottom: gapBelow }), [gapBelow]);
  switch (turnIndent) {
    case "none":
      return <View style={wrapperStyle}>{children}</View>;
    case "openedHost":
      return (
        <View style={wrapperStyle}>
          {children}
          <IndentRail style={gapStyle} />
        </View>
      );
    case "nested":
      return (
        <View style={wrapperStyle}>
          <IndentRail style={gapStyle}>{children}</IndentRail>
        </View>
      );
    case "lastNested":
      return (
        <View style={wrapperStyle}>
          <IndentRail>{children}</IndentRail>
        </View>
      );
  }
}
