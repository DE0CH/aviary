import {
  isReplyDisplayReady,
  loadReplyChunk,
  useReplyDisplayFailed,
  useReplyDisplayReady,
} from "@/loading/stages";
import { ReplyDisplayLoadFailed } from "@/components/loading-frame";
import { warmSandbox } from "@/yyc/warm";
import { shouldShowTimeMachineCard } from "@/yyc/time-machine-text";
import { uploadFraction, type UploadProgress } from "@/yyc/upload-progress";
import {
  useComposerEditingSession,
  useComposerFullscreen,
  type ComposerEditingSession,
} from "./editing-session";
import type { ComposerTextSource } from "./text-source";
import { createStore } from "zustand/vanilla";
import { getHostRuntimeStore } from "@/runtime/host-runtime";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import {
  View,
  Pressable,
  Text,
  StyleSheet as RNStyleSheet,
  type PressableStateCallbackType,
} from "react-native";
import type { TFunction } from "i18next";
import {
  useState,
  useEffect,
  useLayoutEffect,
  useRef,
  useCallback,
  useMemo,
  useSyncExternalStore,
  useImperativeHandle,
  memo,
  type ReactElement,
} from "react";
import { useTranslation } from "react-i18next";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { useIsCompactFormFactor } from "@/constants/layout";
import { usePanelStore } from "@/stores/panel-store";
import { useHasFinePointer } from "@/hooks/use-fine-pointer";
import { useShallow } from "zustand/shallow";
import {
  Square,
  AudioLines,
  CircleDot,
  FileText,
  GitPullRequest,
  Image as ImageIcon,
  Camera,
  ClipboardPaste,
  Paperclip,
} from "lucide-react-native";
import * as Clipboard from "expo-clipboard";
import { FOOTER_HEIGHT } from "@/constants/layout";
import type { DraftAgentControlsProps } from "@/composer/agent-controls";
import { AgentControls, DraftAgentControls } from "@/composer/agent-controls/lazy";
import { lazyArea } from "@/components/lazy-area";
import { useImageAttachmentPicker } from "@/hooks/use-image-attachment-picker";
import {
  selectAgentSentMessages,
  selectAgentTurnPresentation,
  useSessionStore,
} from "@/stores/session-store";
import { useFilePicker } from "@/hooks/use-file-picker";
import { useFileDrop } from "@/components/file-drop/use-file-drop";
import type { DroppedItem } from "@/components/file-drop/types";
import {
  MessageInput,
  type AttachmentMenuItem,
  type ComposerKeyPressEvent,
  type MessageInputRef,
} from "./input/input";
import type { ImageAttachment, MessagePayload, TextReplacement } from "./types";
import { ICON_SIZE, type Theme } from "@/styles/theme";
import { touchSize } from "@/components/ui/control-geometry";
import type { DraftCommandTarget } from "@/hooks/use-agent-commands-query";
import { focusWithRetries } from "@/utils/web-focus";
import {
  cancelComposerAgent,
  editQueuedComposerMessage,
  findForgeItemByOption,
  isAttachmentSelectedForForgeItem,
  openComposerAttachment,
  pickAndPersistImages,
  queueComposerMessage,
  removeComposerAttachmentAtIndex,
  sendQueuedComposerMessageNow,
  toggleForgeAttachmentFromPicker,
  uploadFileAttachments,
  type AttachmentPersister,
  type QueueWriter,
  type QueuedComposerMessage,
} from "@/composer/actions";
import { useVoiceOptional } from "@/contexts/voice-context";
import { useToast } from "@/contexts/toast-context";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { Shortcut } from "@/components/ui/shortcut";
import { useShortcutKeys } from "@/hooks/use-shortcut-keys";
import {
  ComposerAutocompleteBinding,
  type ComposerAutocompleteHandle,
} from "@/composer/autocomplete-binding";
import { usePluginClientSlashCommands } from "@/plugins/client-slash-commands";
import {
  executePluginClientSlashCommand,
  resolvePluginClientSlashCommand,
} from "@/plugins/client-slash-commands/model";
import {
  useHostRuntimeAgentDirectoryStatus,
  useHostRuntimeClient,
  useHostRuntimeIsConnected,
} from "@/runtime/host-runtime";
import {
  deleteAttachments,
  persistAttachmentFromBlob,
  persistAttachmentFromDataUrl,
  persistAttachmentFromFileUri,
} from "@/attachments/service";
import { resolveAgentControlsMode } from "@/composer/agent-controls/mode";
import { resolveComposerInputMode, type ComposerInputMode } from "@/composer/input-mode";
import { YycModelMenu } from "@/yyc/model-menu-lazy";
import { useUnavailableModelStatus } from "@/yyc/model-menu-status-store";
import { useMidTurnAvailable } from "@/yyc/me";
import {
  LEAVING_SHOWN_MS,
  SENDING_SHOWN_MS,
  leavingQueueItems,
  queuedIdsOnTimeline,
  serverQueueItems,
  sendQueuedMessageNow,
  withdrawQueuedMessage,
  type LeavingQueueItem,
  type QueueAttachmentPreview,
  type SentMidTurn,
  type ServerQueueItem,
} from "@/yyc/server-queue";
import { createUserMessage, generateMessageId } from "@/types/stream";
import {
  addToOutbox,
  subscribeOutboxReturns,
  useOutboxEntries,
} from "@/yyc/outbox-store";
import { chatSendBehavior, resolveActiveSendBehavior } from "./input/state";
import { useKeyboardActionHandler } from "@/hooks/use-keyboard-action-handler";
import type { KeyboardActionDefinition } from "@/keyboard/keyboard-action-dispatcher";
import type { MessageInputKeyboardActionKind } from "@/keyboard/actions";
import { submitAgentInput } from "@/composer/submit";
import { ComposerRecall } from "@/composer/recall";
import { createMessageSubmissionWriter } from "@/composer/submission/writer";
import { ComposerKeyboardScopeProvider, useComposerKeyboardScope } from "@/composer/keyboard-scope";
import { useAppSettings } from "@/hooks/use-settings";
import { RenderProfile } from "@/utils/render-profiler";
import { AfterPaintPublication } from "@/composer/after-paint-publication";
import { isWeb, isNative } from "@/constants/platform";
import { playChatHaptic, replyEnded } from "@/yyc/haptics";
import type { ForgeSearchItem } from "@getpaseo/protocol/messages";
import type {
  AttachmentMetadata,
  ComposerAttachment,
  UserComposerAttachment,
  WorkspaceFileComposerAttachment,
  WorkspaceComposerAttachment,
} from "@/attachments/types";
import type { SelectedFile } from "@/attachments/selected-file";
import {
  resolveComposerAttachmentSubmitFormat,
  splitComposerAttachmentsForSubmit,
} from "@/composer/attachments/submit";
import { composerWorkspaceAttachment } from "@/composer/attachments/workspace";
import { useWorkspaceAttachmentsForScopes } from "@/attachments/workspace-attachments-store";
import { droppedItemsToSelectedFiles } from "@/composer/attachments/drop";
import {
  withPendingFileProgress,
  withoutPendingFiles,
  type PendingFileAttachment,
} from "@/composer/pending-files";
import { getFileTypeLabel } from "@/attachments/file-types";
import type { ComboboxOption } from "@/components/ui/combobox";
import { lazySheet } from "@/components/lazy-area";
import {
  AttachmentFrame,
  AttachmentLabel,
  AttachmentPill,
  AttachmentThumbnail,
} from "@/components/attachment-pill";
import { AttachmentLightbox } from "@/components/lazy-attachment-lightbox";
import type { ImageLightboxSource } from "@/components/attachment-lightbox";
import { openExternalUrl } from "@/utils/open-external-url";
import { useIsDictationReady } from "@/hooks/use-is-dictation-ready";
import { useForgeSearchQuery } from "@/git/use-forge-search-query";
import { useCheckoutStatusQuery } from "@/git/use-status-query";
import { useCheckoutPrStatusQuery } from "@/git/use-pr-status-query";
import { getForgePresentation } from "@/git/forge";
import { useComposerForgeAutoAttach } from "./forge-auto-attach";
import { readClipboardImage } from "./clipboard-image";
import { normalizeNativePastedImages, type NativePastedFile } from "./native-pasted-image";
import { PluginResourceAttachmentPill } from "@/plugins/attachments/pill";
import { usePluginAttachmentPicker } from "@/plugins/attachments/picker";
import { resolveClientSlashCommand, type ClientSlashCommand } from "@/client-slash-commands";
import { useViewAsReadOnly, viewAsReadOnly } from "@/yyc/view-as";
import { ViewAsBox } from "@/yyc/view-as-box";
import {
  appendWorkspaceFileAttachment,
  getWorkspaceFileAttachmentKey,
  getWorkspaceFileAttachmentSubtitle,
} from "@/attachments/workspace-file";
import {
  resolveWorkspaceFileDrop,
  type WorkspaceFileDragPayload,
} from "@/attachments/workspace-file-drag";


const composerImageAttachmentPersister: Pick<
  AttachmentPersister,
  "persistFromBlob" | "persistFromDataUrl" | "persistFromFileUri"
> = {
  persistFromBlob: persistAttachmentFromBlob,
  persistFromDataUrl: persistAttachmentFromDataUrl,
  persistFromFileUri: persistAttachmentFromFileUri,
};

type QueuedMessage = QueuedComposerMessage;

type AttachmentListUpdater =
  | UserComposerAttachment[]
  | ((prev: UserComposerAttachment[]) => UserComposerAttachment[]);

const EMPTY_ATTACHMENT_SCOPE_KEYS: readonly string[] = [];

function noop() {}
const noopCallback = () => {};

function resolveComposerButtonIconSize(isCompact: boolean): number {
  // A size up on a phone, where the buttons are a finger's 44 px
  return isCompact || !isWeb ? ICON_SIZE.lg : ICON_SIZE.md;
}

function resolveIsComposerLocked(
  submitBehavior: "clear" | "preserve-and-lock",
  isSubmitLoading: boolean,
): boolean {
  return submitBehavior === "preserve-and-lock" && isSubmitLoading;
}

function resolveIsVoiceModeForAgent(
  voice: ReturnType<typeof useVoiceOptional>,
  serverId: string,
  agentId: string,
): boolean {
  return voice?.isVoiceModeForAgent(serverId, agentId) ?? false;
}

function resolveKeyboardPriority(isMessageInputFocused: boolean): number {
  return isMessageInputFocused ? 200 : 100;
}

function resolveIsDesktopWebBreakpoint(isMobile: boolean): boolean {
  return isWeb && !isMobile;
}

function resolveCompactLayout(override: boolean | undefined, formFactor: boolean): boolean {
  return override ?? formFactor;
}

function resolveMessagePlaceholder(
  inputMode: ComposerInputMode,
  isDesktopWebBreakpoint: boolean,
  t: TFunction,
  override: string | undefined,
): string {
  // A terminal placeholder names what it launches ("Prompt Codex", "Run a
  // command"), which depends on the selected profile. Only the caller knows
  // that, so it wins when supplied.
  if (override !== undefined) {
    return override;
  }
  if (inputMode === "terminal") {
    return t("composer.placeholders.terminal");
  }
  return isDesktopWebBreakpoint
    ? t("composer.placeholders.desktop")
    : t("composer.placeholders.mobile");
}

function resolveGithubSearchEnabled(
  isGithubPickerOpen: boolean,
  isConnected: boolean,
  cwd: string,
): boolean {
  return isGithubPickerOpen && isConnected && cwd.trim().length > 0;
}

function resolveCheckoutRemoteUrl(
  checkoutStatus: ReturnType<typeof useCheckoutStatusQuery>["status"],
): string | null {
  return checkoutStatus?.remoteUrl ?? null;
}

function buildCancelButtonStyle(isConnected: boolean, isCancellingAgent: boolean): object[] {
  const disabled = !isConnected || isCancellingAgent ? styles.buttonDisabled : undefined;
  return [styles.cancelButton, disabled].filter((value): value is object => Boolean(value));
}

function buildRealtimeVoiceButtonStyle(
  hovered: boolean | undefined,
  voiceButtonDisabled: boolean,
  reserveLeadingSpace: boolean,
): object[] {
  const hoveredStyle = hovered ? styles.iconButtonHovered : undefined;
  const disabledStyle = voiceButtonDisabled ? styles.buttonDisabled : undefined;
  const reserveStyle = reserveLeadingSpace ? styles.realtimeVoiceButtonCompactReserve : undefined;
  return [styles.realtimeVoiceButton, reserveStyle, hoveredStyle, disabledStyle].filter(
    (value): value is object => Boolean(value),
  );
}

function buildAgentStateSelector(serverId: string, agentId: string) {
  return (state: ReturnType<typeof useSessionStore.getState>) => {
    const agent = state.sessions[serverId]?.agents?.get(agentId) ?? null;
    return {
      status: agent?.status ?? null,
      contextWindowMaxTokens: agent?.lastUsage?.contextWindowMaxTokens ?? null,
      contextWindowUsedTokens: agent?.lastUsage?.contextWindowUsedTokens ?? null,
      totalCostUsd: agent?.lastUsage?.totalCostUsd ?? null,
      model: agent?.model ?? null,
    };
  };
}

// The queue's rows (the server's queue and the app's own) are their own chunk, composer/queue-rows.tsx: a queue shows
// only after a message is sent during a reply, so they stay out of the first load (docs/paseo-ui.md "Budgets").
const ServerQueuedRow = lazyArea(
  "queue-rows",
  () => import("./queue-rows"),
  (module) => module.ServerQueuedRow,
  null,
);
const QueuedMessageRow = lazyArea(
  "queue-rows",
  () => import("./queue-rows"),
  (module) => module.QueuedMessageRow,
  null,
);
// The harness-handoff strip shows only during a cross-harness switch, so it stays out of the entry bundle.
const HarnessHandoffStrip = lazyArea(
  "harness-handoff-strip",
  () => import("@/yyc/harness-handoff-strip"),
  (module) => module.HarnessHandoffStrip,
  null,
);
// The /workspace disk quota banner shows only when a quota/ENOSPC error occurs, keeping it out of the entry bundle.
const WorkspaceQuotaBanner = lazyArea(
  "workspace-quota-banner",
  () => import("@/yyc/workspace-quota-banner"),
  (module) => module.WorkspaceQuotaBanner,
  null,
);
// The forge's brand icon in the attach menu (only where the server searches a forge; never in YYC) is its own chunk
const ForgeBrandIcon = lazyArea(
  "forge-icon",
  () => import("@/git/forge-icon"),
  (module) => module.ForgeBrandIcon,
  null,
);

// The context window meter (its ring, popover and usage details) is its own chunk, drawn into its fixed 28 px slot
// when it arrives, so nothing moves (docs/paseo-ui.md "Loading").
const ContextWindowMeter = lazyArea(
  "context-window-meter",
  () => import("@/components/context-window-meter"),
  (module) => module.ContextWindowMeter,
  null,
);

interface RenderLeftContentArgs {
  agentControls: DraftAgentControlsProps | undefined;
  agentId: string;
  serverId: string;
  focusInput: () => void;
  isCompactLayout: boolean;
  showAgentControls: boolean;
  showModelLabel: boolean;
}

function renderLeftContent(args: RenderLeftContentArgs): ReactElement | null {
  const { agentControls, agentId, serverId, focusInput, isCompactLayout } = args;
  if (args.showModelLabel) {
    const draft = resolveAgentControlsMode(agentControls) === "draft" ? agentControls : undefined;
    return <YycModelMenu serverId={serverId} agentId={agentId} draft={draft} />;
  }
  if (!args.showAgentControls) return null;
  if (resolveAgentControlsMode(agentControls) === "draft" && agentControls) {
    return <DraftAgentControls {...agentControls} isCompactLayout={isCompactLayout} />;
  }
  return (
    <AgentControls
      agentId={agentId}
      serverId={serverId}
      onDropdownClose={focusInput}
      isCompactLayout={isCompactLayout}
    />
  );
}

interface RenderAttachmentTrayArgs {
  serverId: string;
  selectedAttachments: ComposerAttachment[];
  pendingFiles: PendingFileAttachment[];
  /** The pictures still uploading (by attachment id): their chips draw the progress. */
  imageUploads: Readonly<Record<string, UploadProgress>>;
  isComposerLocked: boolean;
  handleOpenAttachment: (attachment: ComposerAttachment) => void;
  handleRemoveAttachment: (index: number) => void;
  labels: {
    openImage: string;
    removeImage: string;
    removeFile: string;
    /** "Uploading 45%" for a chip whose upload runs. */
    uploading: (percent: number) => string;
    openGithub: (kind: string, numberLabel: string) => string;
    removeGithub: (kind: string, numberLabel: string) => string;
  };
}

function renderAttachmentTray(args: RenderAttachmentTrayArgs): ReactElement | null {
  const {
    serverId,
    selectedAttachments,
    pendingFiles,
    imageUploads,
    isComposerLocked,
    handleOpenAttachment,
    handleRemoveAttachment,
    labels,
  } = args;
  if (selectedAttachments.length === 0 && pendingFiles.length === 0) return null;
  return (
    <View style={styles.attachmentTray} testID="composer-attachment-tray">
      {selectedAttachments.map((attachment, index) =>
        renderComposerAttachmentPill({
          serverId,
          attachment,
          index,
          disabled: isComposerLocked,
          onOpen: handleOpenAttachment,
          onRemove: handleRemoveAttachment,
          labels,
          uploadProgress:
            attachment.kind === "image" && imageUploads[attachment.metadata.id]
              ? uploadFraction(imageUploads[attachment.metadata.id])
              : undefined,
          uploadLabel:
            attachment.kind === "image" && imageUploads[attachment.metadata.id]
              ? labels.uploading(Math.round(uploadFraction(imageUploads[attachment.metadata.id]) * 100))
              : undefined,
        }),
      )}
      {pendingFiles.map(({ id, file, progress }) => (
        <AttachmentFrame
          key={id}
          testID="composer-pending-file-attachment"
          uploadProgress={uploadFraction(progress)}
        >
          <AttachmentLabel
            icon={pendingFilePillIcon}
            title={file.fileName}
            subtitle={
              progress
                ? labels.uploading(Math.round(uploadFraction(progress) * 100))
                : (getFileTypeLabel(file.fileName) ?? "")
            }
          />
        </AttachmentFrame>
      ))}
    </View>
  );
}

interface RenderQueueTrackArgs {
  /** The server's queue of the conversation (yyc/server-queue.ts); empty on a server that keeps none. */
  serverQueue: readonly ServerQueueItem[];
  handleTakeBack: (id: string) => void;
  handleSendServerQueueNow: (id: string) => void;
  takeBackLabel: string;
  cancelPendingLabel: string;
  queuedMessages: readonly QueuedMessage[];
  handleEditQueuedMessage: (id: string) => void;
  handleSendQueuedNow: (id: string) => Promise<void>;
  editLabel: string;
  sendNowLabel: string;
}

function renderQueueTrack(args: RenderQueueTrackArgs): ReactElement | null {
  const { queuedMessages, handleEditQueuedMessage, handleSendQueuedNow, editLabel, sendNowLabel } =
    args;
  if (queuedMessages.length === 0 && args.serverQueue.length === 0) return null;
  return (
    <View style={styles.queueTrack}>
      {args.serverQueue.map((item) => (
        <ServerQueuedRow
          key={item.id}
          item={item}
          onTakeBack={args.handleTakeBack}
          onSendNow={args.handleSendServerQueueNow}
          takeBackLabel={args.takeBackLabel}
          sendNowLabel={sendNowLabel}
          cancelLabel={args.cancelPendingLabel}
        />
      ))}
      {queuedMessages.map((item) => (
        <QueuedMessageRow
          key={item.id}
          item={item}
          onEdit={handleEditQueuedMessage}
          onSendNow={handleSendQueuedNow}
          editLabel={editLabel}
          sendNowLabel={sendNowLabel}
        />
      ))}
    </View>
  );
}

interface RenderComposerAttachmentPillArgs {
  serverId: string;
  attachment: ComposerAttachment;
  index: number;
  disabled: boolean;
  onOpen: (attachment: ComposerAttachment) => void;
  onRemove: (index: number) => void;
  labels: RenderAttachmentTrayArgs["labels"];
  uploadProgress?: number;
  uploadLabel?: string;
}

function renderComposerAttachmentPill(args: RenderComposerAttachmentPillArgs): ReactElement {
  const { attachment, index, disabled, onOpen, onRemove, labels } = args;
  if (attachment.kind === "image") {
    return (
      <ImageAttachmentPill
        key={attachment.metadata.id}
        attachment={attachment}
        index={index}
        disabled={disabled}
        onOpen={onOpen}
        onRemove={onRemove}
        openLabel={labels.openImage}
        removeLabel={labels.removeImage}
        uploadProgress={args.uploadProgress}
        uploadLabel={args.uploadLabel}
      />
    );
  }
  if (attachment.kind === "file") {
    return (
      <FileAttachmentPill
        key={attachment.attachment.id}
        attachment={attachment}
        index={index}
        disabled={disabled}
        onRemove={onRemove}
        removeLabel={labels.removeFile}
      />
    );
  }
  if (attachment.kind === "workspace_file") {
    return (
      <WorkspaceFileAttachmentPill
        key={`workspace-file:${getWorkspaceFileAttachmentKey(attachment)}`}
        attachment={attachment}
        index={index}
        disabled={disabled}
        onRemove={onRemove}
        removeLabel={labels.removeFile}
      />
    );
  }
  if (composerWorkspaceAttachment.is(attachment)) {
    return composerWorkspaceAttachment.renderPill({
      attachment,
      index,
      disabled,
      onOpen,
      onRemove,
    });
  }
  if (attachment.kind === "plugin_resource") {
    return (
      <PluginResourceAttachmentPill
        serverId={args.serverId}
        key={`${attachment.pluginId}:${attachment.sourceId}:${attachment.item.id}`}
        attachment={attachment}
        index={index}
        disabled={disabled}
        onOpen={onOpen}
        onRemove={onRemove}
        openLabel={labels.openGithub}
        removeLabel={labels.removeGithub}
      />
    );
  }
  return (
    <GithubAttachmentPill
      key={`${attachment.item.kind}:${attachment.item.number}`}
      attachment={attachment}
      index={index}
      disabled={disabled}
      onOpen={onOpen}
      onRemove={onRemove}
      openLabel={labels.openGithub}
      removeLabel={labels.removeGithub}
    />
  );
}

function resolveErrorMessage(error: unknown): string | null {
  if (error instanceof Error) return error.message;
  if (typeof error === "string") return error;
  return null;
}

interface AttemptStartRealtimeVoiceArgs {
  voice: ReturnType<typeof useVoiceOptional>;
  isConnected: boolean;
  hasAgent: boolean;
  serverId: string;
  agentId: string;
  toastErrorRef: { current: (message: string) => void };
}

function attemptStartRealtimeVoice(args: AttemptStartRealtimeVoiceArgs): void {
  const { voice, isConnected, hasAgent, serverId, agentId, toastErrorRef } = args;
  if (!voice || !isConnected || !hasAgent) return;
  if (voice.isVoiceSwitching) return;
  if (voice.isVoiceModeForAgent(serverId, agentId)) return;
  void voice.startVoice(serverId, agentId).catch((error) => {
    console.error("[Composer] Failed to start voice mode", error);
    const message = resolveErrorMessage(error);
    if (message && message.trim().length > 0) {
      toastErrorRef.current(message);
    }
  });
}

function focusMessageInputWithPlatformStrategy(messageInputRef: {
  current: MessageInputRef | null;
}): void {
  if (isNative) {
    messageInputRef.current?.focus();
    return;
  }
  focusWithRetries({
    focus: () => messageInputRef.current?.focus(),
    isFocused: () => {
      const el = messageInputRef.current?.getNativeElement?.() ?? null;
      const active = typeof document !== "undefined" ? document.activeElement : null;
      return Boolean(el) && active === el;
    },
  });
}

interface DispatchComposerKeyboardActionArgs {
  action: KeyboardActionDefinition;
  isPaneFocused: boolean;
  messageInputRef: { current: MessageInputRef | null };
  isAgentRunning: boolean;
  isCancellingAgent: boolean;
  isConnected: boolean;
  handleCancelAgent: () => void;
  focusMessageInputForKeyboardAction: () => void;
}

function dispatchComposerKeyboardAction(args: DispatchComposerKeyboardActionArgs): boolean {
  const {
    action,
    isPaneFocused,
    messageInputRef,
    isAgentRunning,
    isCancellingAgent,
    isConnected,
    handleCancelAgent,
    focusMessageInputForKeyboardAction,
  } = args;
  if (!isPaneFocused) return false;

  if (action.id === "agent.interrupt") {
    if (messageInputRef.current?.runKeyboardAction("dictation-cancel")) return true;
    if (!isAgentRunning || isCancellingAgent || !isConnected) return false;
    handleCancelAgent();
    return true;
  }

  if (action.id === "message-input.focus") {
    focusMessageInputForKeyboardAction();
    return true;
  }

  const passthroughAction = resolveMessageInputPassthroughAction(action.id);
  if (!passthroughAction) return false;
  const result = messageInputRef.current?.runKeyboardAction(passthroughAction);
  if (passthroughAction === "send" || passthroughAction === "dictation-confirm") {
    return result ?? false;
  }
  return true;
}

function ComposerKeyboardRegistration({
  messageInputRef,
  isAgentRunning,
  isCancellingAgent,
  isConnected,
  handleCancelAgent,
  focusMessageInputForKeyboardAction,
  isMessageInputFocused,
  handlerId,
}: Omit<DispatchComposerKeyboardActionArgs, "action" | "isPaneFocused"> & {
  isMessageInputFocused: boolean;
  handlerId: string;
}) {
  const { isActiveComposer } = useComposerKeyboardScope();
  const handleKeyboardAction = useCallback(
    (action: KeyboardActionDefinition): boolean =>
      dispatchComposerKeyboardAction({
        action,
        isPaneFocused: isActiveComposer,
        messageInputRef,
        isAgentRunning,
        isCancellingAgent,
        isConnected,
        handleCancelAgent,
        focusMessageInputForKeyboardAction,
      }),
    [
      focusMessageInputForKeyboardAction,
      handleCancelAgent,
      isActiveComposer,
      isAgentRunning,
      isCancellingAgent,
      isConnected,
      messageInputRef,
    ],
  );

  useKeyboardActionHandler({
    handlerId,
    actions: [
      "agent.interrupt",
      "message-input.focus",
      "message-input.send",
      "message-input.dictation-toggle",
      "message-input.dictation-cancel",
      "message-input.dictation-confirm",
      "message-input.voice-toggle",
      "message-input.voice-mute-toggle",
    ],
    enabled: isActiveComposer,
    priority: resolveKeyboardPriority(isMessageInputFocused),
    isActive: () => isActiveComposer,
    handle: handleKeyboardAction,
  });
  return null;
}

function resolveMessageInputPassthroughAction(
  actionId: string,
): MessageInputKeyboardActionKind | null {
  switch (actionId) {
    case "message-input.send":
      return "send";
    case "message-input.dictation-confirm":
      return "dictation-confirm";
    case "message-input.dictation-toggle":
      return "dictation-toggle";
    case "message-input.dictation-cancel":
      return "dictation-cancel";
    case "message-input.voice-toggle":
      return "voice-toggle";
    case "message-input.voice-mute-toggle":
      return "voice-mute-toggle";
    default:
      return null;
  }
}


interface ImageAttachmentPillProps {
  attachment: Extract<ComposerAttachment, { kind: "image" }>;
  index: number;
  disabled: boolean;
  onOpen: (attachment: ComposerAttachment) => void;
  onRemove: (index: number) => void;
  openLabel: string;
  removeLabel: string;
  uploadProgress?: number;
  uploadLabel?: string;
}

function ImageAttachmentPill({
  attachment,
  index,
  disabled,
  onOpen,
  onRemove,
  openLabel,
  removeLabel,
  uploadProgress,
  uploadLabel,
}: ImageAttachmentPillProps) {
  const handleOpen = useCallback(() => {
    onOpen(attachment);
  }, [onOpen, attachment]);
  const handleRemove = useCallback(() => {
    onRemove(index);
  }, [onRemove, index]);
  return (
    <AttachmentPill
      testID="composer-image-attachment-pill"
      onOpen={handleOpen}
      onRemove={handleRemove}
      openAccessibilityLabel={openLabel}
      removeAccessibilityLabel={removeLabel}
      disabled={disabled}
      uploadProgress={uploadProgress}
      uploadLabel={uploadLabel}
    >
      <AttachmentThumbnail metadata={attachment.metadata} />
    </AttachmentPill>
  );
}

interface GithubAttachmentPillProps {
  attachment: Extract<
    ComposerAttachment,
    {
      kind: "forge_change_request" | "forge_issue" | "github_pr" | "github_issue";
    }
  >;
  index: number;
  disabled: boolean;
  onOpen: (attachment: ComposerAttachment) => void;
  onRemove: (index: number) => void;
  openLabel: (kind: string, numberLabel: string) => string;
  removeLabel: (kind: string, numberLabel: string) => string;
}

function GithubAttachmentPill({
  attachment,
  index,
  disabled,
  onOpen,
  onRemove,
  openLabel,
  removeLabel,
}: GithubAttachmentPillProps) {
  const item = attachment.item;
  const presentation = getForgePresentation(item.forge ?? "github");
  const isChangeRequest = item.kind === "change_request";
  const kindLabel = isChangeRequest ? presentation.changeRequestAbbrev : "issue";
  const subtitleKind = isChangeRequest ? presentation.changeRequestAbbrev : "Issue";
  const numberPrefix = isChangeRequest ? presentation.numberPrefix : presentation.issueNumberPrefix;
  const handleOpen = useCallback(() => {
    onOpen(attachment);
  }, [onOpen, attachment]);
  const handleRemove = useCallback(() => {
    onRemove(index);
  }, [onRemove, index]);
  return (
    <AttachmentPill
      testID="composer-github-attachment-pill"
      onOpen={handleOpen}
      onRemove={handleRemove}
      openAccessibilityLabel={openLabel(kindLabel, `${numberPrefix}${item.number}`)}
      removeAccessibilityLabel={removeLabel(kindLabel, `${numberPrefix}${item.number}`)}
      disabled={disabled}
    >
      <AttachmentLabel
        icon={isChangeRequest ? githubPrPillIcon : githubIssuePillIcon}
        title={item.title}
        subtitle={`${subtitleKind} ${numberPrefix}${item.number}`}
      />
    </AttachmentPill>
  );
}

interface FileAttachmentPillProps {
  attachment: Extract<ComposerAttachment, { kind: "file" }>;
  index: number;
  disabled: boolean;
  onRemove: (index: number) => void;
  removeLabel: string;
}

function FileAttachmentPill({
  attachment,
  index,
  disabled,
  onRemove,
  removeLabel,
}: FileAttachmentPillProps) {
  const { t } = useTranslation();
  const handleRemove = useCallback(() => {
    onRemove(index);
  }, [onRemove, index]);
  const fileName = attachment.attachment.fileName;
  return (
    <AttachmentPill
      testID="composer-file-attachment-pill"
      onOpen={noopCallback}
      onRemove={handleRemove}
      openAccessibilityLabel={fileName}
      removeAccessibilityLabel={removeLabel}
      disabled={disabled}
    >
      <AttachmentLabel
        icon={filePillIcon}
        title={fileName}
        subtitle={getFileTypeLabel(fileName) ?? t("message.attachments.file")}
      />
    </AttachmentPill>
  );
}

interface WorkspaceFileAttachmentPillProps {
  attachment: WorkspaceFileComposerAttachment;
  index: number;
  disabled: boolean;
  onRemove: (index: number) => void;
  removeLabel: string;
}

function WorkspaceFileAttachmentPill({
  attachment,
  index,
  disabled,
  onRemove,
  removeLabel,
}: WorkspaceFileAttachmentPillProps) {
  const handleRemove = useCallback(() => {
    onRemove(index);
  }, [index, onRemove]);
  const fileName = attachment.path.split("/").pop() ?? attachment.path;
  return (
    <AttachmentPill
      testID="composer-workspace-file-attachment-pill"
      onOpen={noopCallback}
      onRemove={handleRemove}
      openAccessibilityLabel={fileName}
      removeAccessibilityLabel={removeLabel}
      disabled={disabled}
    >
      <AttachmentLabel
        icon={filePillIcon}
        title={fileName}
        subtitle={getWorkspaceFileAttachmentSubtitle(attachment)}
      />
    </AttachmentPill>
  );
}

interface ComposerProps {
  agentId: string;
  serverId: string;
  workspaceId?: string | null;
  isPaneFocused: boolean;
  onSubmitMessage?: (payload: MessagePayload) => Promise<void>;
  onClientSlashCommand?: (command: ClientSlashCommand) => Promise<void>;
  /** When true, the submit button is enabled even without text or images (e.g. external attachment selected). */
  hasExternalContent?: boolean;
  /** When true, the composer can submit even with no text or attachments. */
  allowEmptySubmit?: boolean;
  /** Optional accessibility label for the primary submit button. */
  submitButtonAccessibilityLabel?: string;
  /** Optional testID for the primary submit button. */
  submitButtonTestID?: string;
  submitIcon?: "arrow" | "return";
  /** Externally controlled loading state. When true, disables the submit button. */
  isSubmitLoading?: boolean;
  /** When true, send is off (button, Enter) without a spinner: the screen cannot send yet. */
  isSubmitUnavailable?: boolean;
  /** When true, waits for pasted forge links to resolve before enabling submit. */
  waitForForgeAutoAttachOnSubmit?: boolean;
  submitBehavior?: "clear" | "preserve-and-lock";
  /** When true, blurs the input immediately when submitting. */
  blurOnSubmit?: boolean;
  textSource: ComposerTextSource;
  onChangeText: (text: string) => void;
  textReplacement: TextReplacement;
  attachments: UserComposerAttachment[];
  attachmentScopeKeys?: readonly string[];
  onOpenWorkspaceAttachment?: (attachment: WorkspaceComposerAttachment) => void;
  onChangeAttachments: (updater: AttachmentListUpdater) => void;
  onForgeChangeRequestDetected?: () => void;
  onForgeChangeRequestAutoAttach?: (item: ForgeSearchItem) => void;
  cwd: string;
  clearDraft: (lifecycle: "sent" | "abandoned") => void;
  /** When true, auto-focuses the text input on web. */
  autoFocus?: boolean;
  /** Changing this value requests focus again while autoFocus remains true. */
  autoFocusKey?: string;
  /** Callback to expose a focus function to parent components (desktop only). */
  onFocusInput?: (focus: () => void) => void;
  /** Draft context for listing commands before an agent exists. Omitted for running agents. */
  commandDraft?: DraftCommandTarget;
  /** Called when a message is about to be sent (any path: keyboard, dictation, queued). */
  onMessageSent?: () => void;
  onComposerHeightChange?: (height: number) => void;
  onAttentionInputFocus?: () => void;
  onAttentionPromptSend?: () => void;
  /** Controlled agent controls rendered in input area (draft flows). */
  agentControls?: DraftAgentControlsProps;
  /** Extra styles merged onto the message input wrapper (e.g. elevated background). */
  inputWrapperStyle?: import("react-native").ViewStyle;
  /** Optional panel/container layout breakpoint. Defaults to the screen breakpoint. */
  isCompactLayout?: boolean;
  /**
   * What this composer is for. Terminal drops the chat-agent affordances and
   * uses the terminal font; see `@/composer/input-mode`. Callers set the mode
   * and nothing else — never branch on it at the call site.
   */
  inputMode?: ComposerInputMode;
  /** Renders the current text as static text on the same surface, for content there is nothing to type into. */
  readOnly?: boolean;
  /** Replaces the submit icon with this label, still inside the composer's own toolbar row. */
  submitLabel?: string;
  /** Overrides the mode's default placeholder, for text only the caller can build. */
  placeholder?: string;
  /**
   * The host that also lays out the dock and chrome shares this session so its
   * fullscreen state and the composer's agree. Defaults to the tab's session for
   * `inputMode`.
   */
  editingSession?: ComposerEditingSession;
}

const EMPTY_ARRAY: readonly QueuedMessage[] = [];
const StableMessageInput = memo(MessageInput);

function ComposerForgeBinding({
  text,
  configuration,
  ref,
  onResolvingChange,
}: {
  text: ComposerTextSource;
  configuration: Omit<Parameters<typeof useComposerForgeAutoAttach>[0], "text">;
  ref: React.Ref<ReturnType<typeof useComposerForgeAutoAttach>>;
  onResolvingChange: (resolving: boolean) => void;
}) {
  const value = useSyncExternalStore(text.subscribe, text.getSnapshot, text.getSnapshot);
  const binding = useComposerForgeAutoAttach({ ...configuration, text: value });
  useImperativeHandle(ref, () => binding, [binding]);
  useLayoutEffect(
    () => onResolvingChange(binding.isResolving),
    [binding.isResolving, onResolvingChange],
  );
  return null;
}

interface ComposerCancelButtonProps {
  buttonIconSize: number;
  cancelButtonStyle: (object | undefined)[];
  handleCancelAgent: () => void;
  isConnected: boolean;
  isCancellingAgent: boolean;
  agentInterruptKeys: ReturnType<typeof useShortcutKeys>;
  t: TFunction;
}

function ComposerCancelButton({
  buttonIconSize,
  cancelButtonStyle,
  handleCancelAgent,
  isConnected,
  isCancellingAgent,
  agentInterruptKeys,
  t,
}: ComposerCancelButtonProps) {
  const accessibilityLabel = isCancellingAgent
    ? t("composer.cancel.cancelingAgent")
    : t("composer.cancel.stopAgent");
  const icon = isCancellingAgent ? (
    <LoadingSpinner size="small" color="white" />
  ) : (
    <Square size={buttonIconSize} color="white" fill="white" />
  );
  const shortcutNode = agentInterruptKeys ? <Shortcut chord={agentInterruptKeys} /> : null;
  return (
    <Tooltip delayDuration={0} enabledOnDesktop enabledOnMobile={false}>
      <TooltipTrigger
        onPress={handleCancelAgent}
        disabled={!isConnected || isCancellingAgent}
        accessibilityLabel={accessibilityLabel}
        accessibilityRole="button"
        style={cancelButtonStyle}
      >
        <View style={styles.cancelDisc}>{icon}</View>
      </TooltipTrigger>
      <TooltipContent side="top" align="center" offset={8}>
        <View style={styles.tooltipRow}>
          <Text style={styles.tooltipText}>{t("composer.cancel.interrupt")}</Text>
          {shortcutNode}
        </View>
      </TooltipContent>
    </Tooltip>
  );
}

interface ComposerVoiceModeButtonProps {
  buttonIconSize: number;
  handleToggleRealtimeVoice: () => void;
  isConnected: boolean;
  isVoiceSwitching: boolean;
  realtimeVoiceButtonStyle: (
    state: PressableStateCallbackType & { hovered?: boolean },
  ) => (object | undefined)[];
  voiceToggleKeys: ReturnType<typeof useShortcutKeys>;
  t: TFunction;
}

interface ComposerRightControlsSlotProps extends ComposerVoiceModeButtonProps {
  isVoiceModeForAgent: boolean;
  hasAgent: boolean;
  isAgentRunning: boolean;
  hasSendableContent: boolean;
  isCompact: boolean;
  showVoice: boolean;
}

function ComposerRightControlsSlot({
  isVoiceModeForAgent,
  hasAgent,
  isAgentRunning,
  hasSendableContent,
  isCompact,
  showVoice,
  ...voiceProps
}: ComposerRightControlsSlotProps) {
  const hideVoiceForCompactInput = isCompact && hasSendableContent;
  const showVoiceModeButton =
    showVoice && !isVoiceModeForAgent && hasAgent && !isAgentRunning && !hideVoiceForCompactInput;
  if (!showVoiceModeButton) return null;
  return (
    <View style={styles.rightControls}>
      <ComposerVoiceModeButton {...voiceProps} />
    </View>
  );
}

function ComposerVoiceModeButton({
  buttonIconSize,
  handleToggleRealtimeVoice,
  isConnected,
  isVoiceSwitching,
  realtimeVoiceButtonStyle,
  voiceToggleKeys,
  t,
}: ComposerVoiceModeButtonProps) {
  const shortcutNode = voiceToggleKeys ? <Shortcut chord={voiceToggleKeys} /> : null;
  const renderTriggerContent = useCallback(
    ({ hovered }: PressableStateCallbackType & { hovered?: boolean }) => {
      if (isVoiceSwitching) {
        return <LoadingSpinner size="small" color="white" />;
      }
      const colorMapping = hovered ? iconForegroundMapping : iconForegroundMutedMapping;
      return <ThemedAudioLines size={buttonIconSize} uniProps={colorMapping} />;
    },
    [buttonIconSize, isVoiceSwitching],
  );
  return (
    <Tooltip delayDuration={0} enabledOnDesktop enabledOnMobile={false}>
      <TooltipTrigger
        onPress={handleToggleRealtimeVoice}
        disabled={!isConnected || isVoiceSwitching}
        accessibilityLabel={t("composer.voice.enableVoiceMode")}
        accessibilityRole="button"
        style={realtimeVoiceButtonStyle}
      >
        {renderTriggerContent}
      </TooltipTrigger>
      <TooltipContent side="top" align="center" offset={8}>
        <View style={styles.tooltipRow}>
          <Text style={styles.tooltipText}>{t("composer.voice.voiceMode")}</Text>
          {shortcutNode}
        </View>
      </TooltipContent>
    </Tooltip>
  );
}

export function Composer({ isPaneFocused, ...props }: ComposerProps) {
  // A compact overlay panel (agent list, explorer) covers the pane without taking its
  // focus. The composer gives up input from the moment the user asks for the panel,
  // not when its motion settles, so the exit action and autocomplete never race it.
  // Pane focus stays put, so the keyboard the panel dismisses is a blur in the
  // user's own pane: closing the panel does not bring focus back.
  const isCompact = useIsCompactFormFactor();
  const overlayPanelRequested = usePanelStore((state) => state.mobilePanel.target !== "agent");
  const coveredByOverlayPanel = isCompact && overlayPanelRequested;
  return (
    <ComposerKeyboardScopeProvider
      isPaneFocused={isPaneFocused}
      isActiveComposer={isPaneFocused && !coveredByOverlayPanel}
    >
      <RenderProfile id="ComposerContent">
        <ComposerContent {...props} />
      </RenderProfile>
    </ComposerKeyboardScopeProvider>
  );
}

type ComposerContentProps = Omit<ComposerProps, "isPaneFocused">;

const ComposerContent = memo(ComposerContentImpl);

// oxlint-disable-next-line complexity
function ComposerContentImpl({
  agentId,
  serverId,
  workspaceId,
  onSubmitMessage,
  onClientSlashCommand,
  hasExternalContent = false,
  allowEmptySubmit = false,
  submitButtonAccessibilityLabel,
  submitButtonTestID,
  submitIcon = "arrow",
  isSubmitLoading = false,
  isSubmitUnavailable = false,
  waitForForgeAutoAttachOnSubmit = false,
  submitBehavior = "clear",
  blurOnSubmit = false,
  textSource,
  onChangeText,
  textReplacement,
  attachments,
  attachmentScopeKeys = EMPTY_ATTACHMENT_SCOPE_KEYS,
  onOpenWorkspaceAttachment,
  onChangeAttachments,
  onForgeChangeRequestDetected,
  onForgeChangeRequestAutoAttach,
  cwd,
  clearDraft,
  autoFocus = false,
  autoFocusKey,
  onFocusInput,
  commandDraft,
  onMessageSent,
  onComposerHeightChange,
  onAttentionInputFocus,
  onAttentionPromptSend,
  agentControls,
  inputWrapperStyle,
  isCompactLayout: isCompactLayoutOverride,
  inputMode = "chat",
  editingSession: providedEditingSession,
  readOnly = false,
  submitLabel,
  placeholder,
}: ComposerContentProps) {
  const mode = resolveComposerInputMode(inputMode);
  const { t } = useTranslation();
  const client = useHostRuntimeClient(serverId);
  const isConnected = useHostRuntimeIsConnected(serverId);
  const agentDirectoryStatus = useHostRuntimeAgentDirectoryStatus(serverId);
  const toast = useToast();
  const toastErrorRef = useRef(toast.error);
  toastErrorRef.current = toast.error;
  const voice = useVoiceOptional();
  const voiceToggleKeys = useShortcutKeys("voice-toggle");
  const agentInterruptKeys = useShortcutKeys("agent-interrupt");
  const isDictationReady = useIsDictationReady({
    serverId,
    isConnected,
    agentDirectoryStatus,
  });

  const { settings: appSettings } = useAppSettings();

  const agentState = useSessionStore(useShallow(buildAgentStateSelector(serverId, agentId)));

  const queuedMessagesRaw = useSessionStore((state) =>
    state.sessions[serverId]?.queuedMessages?.get(agentId),
  );
  const queuedMessages = queuedMessagesRaw ?? EMPTY_ARRAY;

  const setQueuedMessages = useSessionStore((state) => state.setQueuedMessages);

  const isCompactFormFactor = useIsCompactFormFactor();
  const isCompactLayout = resolveCompactLayout(isCompactLayoutOverride, isCompactFormFactor);
  const buttonIconSize = resolveComposerButtonIconSize(isCompactFormFactor);
  const isDesktopWebBreakpoint = resolveIsDesktopWebBreakpoint(isCompactFormFactor);
  const hasFinePointer = useHasFinePointer();
  const isDesktopLayout = resolveIsDesktopWebBreakpoint(isCompactLayout);
  const messagePlaceholder = resolveMessagePlaceholder(inputMode, isDesktopLayout, t, placeholder);
  const hasText = useSyncExternalStore(
    textSource.subscribe,
    () => textSource.getSnapshot().trim().length > 0,
    () => textSource.getSnapshot().trim().length > 0,
  );
  // Typing warms a sandbox host for the conversation (docs/paseo-ui.md)
  const setUserInput = useCallback(
    (text: string) => {
      onChangeText(text);
      if (text.trim()) warmSandbox(agentId);
    },
    [agentId, onChangeText],
  );
  const workspaceAttachments = useWorkspaceAttachmentsForScopes(attachmentScopeKeys);
  const {
    selectedAttachments,
    buildOutgoingAttachments,
    removeAttachment,
    openAttachment,
    beginSubmit,
    clearSentAttachments,
    completeSubmit,
    resetSuppression,
  } = composerWorkspaceAttachment.useBinding({
    normalAttachments: attachments,
    workspaceAttachments,
    onOpenWorkspaceAttachment,
  });
  const setSelectedAttachments = onChangeAttachments;
  const checkoutStatusQuery = useCheckoutStatusQuery({ serverId, cwd });
  const supportsForgeSearch = useSessionStore(
    (state) => state.sessions[serverId]?.serverInfo?.features?.forgeSearch === true,
  );
  const forgeAutoAttachRef = useRef<ReturnType<typeof useComposerForgeAutoAttach>>(null);
  const [isForgeResolving, setIsForgeResolving] = useState(false);
  const forgeConfiguration = useMemo(
    () => ({
      remoteUrl: resolveCheckoutRemoteUrl(checkoutStatusQuery.status),
      attachments,
      client,
      isConnected,
      serverId,
      cwd,
      supportsForgeSearch,
      setAttachments: setSelectedAttachments,
      onChangeRequestDetected: onForgeChangeRequestDetected,
      onChangeRequestAdded: onForgeChangeRequestAutoAttach,
    }),
    [
      checkoutStatusQuery.status,
      attachments,
      client,
      isConnected,
      serverId,
      cwd,
      supportsForgeSearch,
      setSelectedAttachments,
      onForgeChangeRequestDetected,
      onForgeChangeRequestAutoAttach,
    ],
  );
  const cursor = useMemo(() => createStore<number>(() => 0), []);
  const cursorPublication = useMemo(
    () => new AfterPaintPublication<number>((position) => cursor.setState(position)),
    [cursor],
  );
  useEffect(() => () => cursorPublication.cancel(), [cursorPublication]);
  const autocompleteRef = useRef<ComposerAutocompleteHandle>(null);
  const recall = useMemo(() => new ComposerRecall(), []);
  const [isProcessing, setIsProcessing] = useState(false);
  const [pendingFiles, setPendingFiles] = useState<PendingFileAttachment[]>([]);
  const nextPendingFileId = useRef(0);
  // pictures upload when they are attached (yyc/asset-upload.ts); the send waits for them as for files
  const [imageUploads, setImageUploads] = useState<Readonly<Record<string, UploadProgress>>>({});
  const isUploadingFile = pendingFiles.length > 0 || Object.keys(imageUploads).length > 0;
  const [pendingNativeImagePastes, setPendingNativeImagePastes] = useState(0);
  const editingSession = useComposerEditingSession(inputMode, providedEditingSession);
  const isFullscreen = useComposerFullscreen(editingSession);
  const [sendError, setSendError] = useState<string | null>(null);
  const [isMessageInputFocused, setIsMessageInputFocused] = useState(false);
  const [isGithubPickerOpen, setIsGithubPickerOpen] = useState(false);
  const [githubSearchQuery, setGithubSearchQuery] = useState("");
  const [lightboxMetadata, setLightboxMetadata] = useState<AttachmentMetadata | null>(null);
  const attachButtonRef = useRef<View | null>(null);
  const messageInputRef = useRef<MessageInputRef>(null);
  const pluginAttachments = usePluginAttachmentPicker({
    serverId,
    client,
    connected: isConnected,
    attachments,
    onChangeAttachments: setSelectedAttachments,
    anchorRef: attachButtonRef,
  });
  const pluginClientSlashCommands = usePluginClientSlashCommands({
    serverId,
    workspaceId,
    agentId,
  });
  const isComposerLocked = resolveIsComposerLocked(submitBehavior, isSubmitLoading);
  const keyboardHandlerIdRef = useRef(
    `message-input:${serverId}:${agentId}:${Math.random().toString(36).slice(2)}`,
  );

  const replaceUserInput = useCallback(
    (text: string, selection?: { start: number; end: number }) => {
      if (messageInputRef.current) {
        messageInputRef.current.replaceText(text, selection);
        return;
      }
      onChangeText(text);
    },
    [onChangeText],
  );

  const runClientSlashCommand = useCallback(
    (command: ClientSlashCommand): boolean => {
      if (command.execution !== "immediate" || !onClientSlashCommand) {
        return false;
      }

      if (blurOnSubmit) {
        messageInputRef.current?.blur();
      }
      clearDraft("sent");
      replaceUserInput("");
      setSelectedAttachments([]);
      resetSuppression();
      setSendError(null);
      setIsProcessing(true);
      void onClientSlashCommand(command)
        .catch((error) => {
          console.error("[Composer] Failed to run client slash command:", error);
          setSendError(error instanceof Error ? error.message : String(error));
        })
        .finally(() => {
          setIsProcessing(false);
        });
      return true;
    },
    [
      blurOnSubmit,
      clearDraft,
      onClientSlashCommand,
      resetSuppression,
      setSelectedAttachments,
      replaceUserInput,
    ],
  );

  const runPluginClientSlashCommand = useCallback(
    (resolved: { command: (typeof pluginClientSlashCommands)[number]; args: string }): boolean => {
      if (blurOnSubmit) messageInputRef.current?.blur();
      clearDraft("sent");
      replaceUserInput("");
      setSelectedAttachments([]);
      resetSuppression();
      setSendError(null);
      executePluginClientSlashCommand({
        command: resolved.command,
        args: resolved.args,
        onError(error) {
          console.error("[Composer] Failed to run plugin client slash command:", error);
          toastErrorRef.current(error instanceof Error ? error.message : String(error));
        },
      });
      return true;
    },
    [blurOnSubmit, clearDraft, replaceUserInput, resetSuppression, setSelectedAttachments],
  );

  const { pickLibraryMedia, takePhoto } = useImageAttachmentPicker();
  const { pickFiles } = useFilePicker();
  const agentIdRef = useRef(agentId);
  const sendAgentMessageRef = useRef<
    | ((
        agentId: string,
        text: string,
        attachments: ComposerAttachment[],
        activeTurnBehavior: "interrupt" | "steer",
      ) => Promise<void>)
    | null
  >(null);
  const onSubmitMessageRef = useRef(onSubmitMessage);
  // read by the send path, which is defined before these are known
  const midTurnRef = useRef(false);
  const isAgentRunningRef = useRef(false);
  const sentMidTurnRef = useRef<(entry: SentMidTurn) => void>(() => {});

  const addImages = useCallback(
    (images: ImageAttachment[]) => {
      setSelectedAttachments((prev) => [
        ...prev,
        ...images.map((metadata) => ({ kind: "image" as const, metadata })),
      ]);
      // each picture goes up now, with its progress on its chip; the send names it by its upload. One that fails to
      // upload leaves the message box with the server's sentence, as a file does: sending its bytes instead would wait
      // on the same store and show only as a message that never leaves (「等待網絡」).
      for (const image of images) {
        if (image.uploadId || image.storageType === "remote-url") continue;
        setImageUploads((prev) => ({ ...prev, [image.id]: { sent: 0, total: 0 } }));
        void import("@/yyc/asset-upload")
          .then(({ uploadAttachedImage }) =>
            uploadAttachedImage(image, (progress) =>
              setImageUploads((prev) => (prev[image.id] ? { ...prev, [image.id]: progress } : prev)),
            ),
          )
          .then((uploaded) => {
            if (!uploaded) return;
            setSelectedAttachments((prev) =>
              prev.map((a) =>
                a.kind === "image" && a.metadata.id === image.id
                  ? { ...a, metadata: { ...a.metadata, ...uploaded } }
                  : a,
              ),
            );
          })
          .catch((error) => {
            console.error("[Composer] Failed to upload a picture:", error);
            setSelectedAttachments((prev) =>
              prev.filter((a) => !(a.kind === "image" && a.metadata.id === image.id)),
            );
            toastErrorRef.current(
              error instanceof Error ? error.message : t("composer.errors.uploadFailed"),
            );
          })
          .finally(() => {
            setImageUploads((prev) => {
              const next = { ...prev };
              delete next[image.id];
              return next;
            });
          });
      }
    },
    [setSelectedAttachments, t],
  );

  const addFiles = useCallback(
    (files: UserComposerAttachment[]) => {
      setSelectedAttachments((prev) => [...prev, ...files]);
    },
    [setSelectedAttachments],
  );

  const focusInput = useCallback(() => {
    if (isNative) return;
    focusWithRetries({
      focus: () => messageInputRef.current?.focus(),
      isFocused: () => {
        const el = messageInputRef.current?.getNativeElement?.() ?? null;
        return el != null && document.activeElement === el;
      },
    });
  }, []);

  const handleWorkspaceFileDropped = useCallback(
    (payload: WorkspaceFileDragPayload) => {
      if (!workspaceId) {
        return;
      }
      const attachment = resolveWorkspaceFileDrop({ payload, serverId, workspaceId });
      if (!attachment) {
        return;
      }
      setSelectedAttachments((current) => appendWorkspaceFileAttachment(current, attachment));
      focusInput();
    },
    [focusInput, serverId, setSelectedAttachments, workspaceId],
  );

  useEffect(() => {
    onFocusInput?.(focusInput);
  }, [focusInput, onFocusInput]);

  const submitMessage = useCallback(
    async (text: string, submitAttachments: ComposerAttachment[]) => {
      onMessageSent?.();
      if (onSubmitMessageRef.current) {
        await onSubmitMessageRef.current({ text, attachments: submitAttachments, cwd });
        return;
      }
      if (!sendAgentMessageRef.current) {
        throw new Error(t("workspace.terminal.hostDisconnected"));
      }
      // "steer": the server takes a message sent during a reply (into the reply, or into its queue)
      await sendAgentMessageRef.current(agentIdRef.current, text, submitAttachments, "steer");
    },
    [cwd, onMessageSent, t],
  );

  useEffect(() => {
    agentIdRef.current = agentId;
  }, [agentId]);

  useEffect(() => {
    sendAgentMessageRef.current = async (
      targetAgentId: string,
      text: string,
      sendAttachments: ComposerAttachment[],
      activeTurnBehavior: "interrupt" | "steer",
    ) => {
      // a message sent while a reply runs, to a server that keeps the queue: it shows in the queue above the
      // message box (the server's list), not in the conversation, until the server's row for it comes
      const queued = midTurnRef.current && isAgentRunningRef.current;
      const clientMessageId = generateMessageId();
      const createdAtMs = Date.now();
      const wirePayload = splitComposerAttachmentsForSubmit(sendAttachments, {
        format: resolveComposerAttachmentSubmitFormat({ supportsForgeAttachments: supportsForgeSearch }),
      });
      if (queued) {
        if (sendAttachments.length > 0) {
          sentQueueAttachmentsRef.current.set(clientMessageId, sendAttachments);
        }
        const attachmentItems: QueueAttachmentPreview[] = [
          ...wirePayload.images.map((meta) => ({
            kind: "image" as const,
            name: meta.fileName ?? "Image",
            mimeType: meta.mimeType,
            size: meta.byteSize ?? null,
            uploadId: meta.uploadId ?? null,
            imageMetadata: meta,
          })),
          ...wirePayload.attachments
            .filter((att) => att.type === "uploaded_file")
            .map((att) => ({
              kind: "file" as const,
              name: att.fileName,
              mimeType: att.mimeType,
              size: att.size,
              path: att.path,
            })),
        ];
        sentMidTurnRef.current({
          id: clientMessageId,
          text,
          attachments: sendAttachments.length,
          ...(attachmentItems.length > 0 ? { attachmentItems } : {}),
          sentAtMs: createdAtMs,
        });
      }
      if (!queued) {
        const activeTurnId =
          activeTurnBehavior === "steer"
            ? (selectAgentTurnPresentation(useSessionStore.getState().sessions[serverId], targetAgentId)
                .turnId ?? undefined)
            : undefined;
        createMessageSubmissionWriter(serverId).begin(
          targetAgentId,
          createUserMessage({
            clientMessageId,
            text,
            timestamp: new Date(createdAtMs),
            images: wirePayload.images,
            attachments: wirePayload.attachments,
            ...(activeTurnId ? { turnId: activeTurnId } : {}),
          }),
        );
      }
      // The outbox sends it (yyc/outbox-store.ts): the message box is free again at once, the chat shows the
      // message faded until the server confirms it, and a message the connection failed is sent again when it is back.
      addToOutbox({
        id: clientMessageId,
        serverId,
        agentId: targetAgentId,
        text,
        images: wirePayload.images,
        attachments: wirePayload.attachments,
        activeTurnBehavior,
        queued,
        createdAtMs,
      });
      onAttentionPromptSend?.();
    };
  }, [onAttentionPromptSend, serverId, supportsForgeSearch]);

  useEffect(() => {
    onSubmitMessageRef.current = onSubmitMessage;
  }, [onSubmitMessage]);

  const hasActiveTurn = useSessionStore(
    (state) => selectAgentTurnPresentation(state.sessions[serverId], agentId).isActive,
  );
  const isCancellingAgent = useSessionStore(
    (state) => selectAgentTurnPresentation(state.sessions[serverId], agentId).isCancelling,
  );
  const isAgentRunning = hasActiveTurn;
  // Queueing behind a permission prompt would strand the message: the turn is
  // parked until the request is answered.
  const hasPendingPermission = useSessionStore((state) => {
    const pendingPermissions = state.sessions[serverId]?.pendingPermissions;
    if (!pendingPermissions) return false;
    for (const permission of pendingPermissions.values()) {
      if (permission.agentId === agentId) return true;
    }
    return false;
  });
  const midTurn = useMidTurnAvailable();
  const activeSendBehavior = resolveActiveSendBehavior(
    chatSendBehavior(midTurn),
    hasPendingPermission,
  );
  useEffect(() => {
    midTurnRef.current = midTurn;
    isAgentRunningRef.current = isAgentRunning;
  }, [isAgentRunning, midTurn]);

  // The phone taps when the reply of the conversation on screen ends (not when another conversation is opened)
  const lastRunningRef = useRef({ agentId, running: isAgentRunning });
  useEffect(() => {
    const last = lastRunningRef.current;
    lastRunningRef.current = { agentId, running: isAgentRunning };
    if (last.agentId === agentId && replyEnded(last.running, isAgentRunning)) {
      playChatHaptic("reply-ended");
    }
  }, [agentId, isAgentRunning]);
  // the server's queue of this conversation, and what this page has just sent into it
  const serverQueue = useSessionStore(
    (state) => state.sessions[serverId]?.agents.get(agentId)?.pendingMessages,
  );
  const [sentMidTurn, setSentMidTurn] = useState<SentMidTurn[]>([]);
  const [queueClock, setQueueClock] = useState(() => Date.now());
  useEffect(() => {
    sentMidTurnRef.current = (entry) => {
      setSentMidTurn((prev) => [
        ...prev.filter((m) => Date.now() - m.sentAtMs < SENDING_SHOWN_MS),
        entry,
      ]);
      setQueueClock(Date.now());
    };
  }, []);
  useEffect(() => {
    if (sentMidTurn.length === 0) return undefined;
    // once: when the newest of them stops being listed
    const timer = setTimeout(() => setQueueClock(Date.now()), SENDING_SHOWN_MS);
    return () => clearTimeout(timer);
  }, [sentMidTurn]);
  // The server's list and the chat's rows come on two feeds: a message leaves the queue when its row is in the chat
  // (yyc/server-queue.ts). `leaving`: the messages the list has dropped whose row has not come yet.
  const [leavingQueue, setLeavingQueue] = useState<readonly LeavingQueueItem[]>([]);
  const withdrawnQueueIdsRef = useRef<Set<string>>(new Set());
  const sentQueueAttachmentsRef = useRef<Map<string, ComposerAttachment[]>>(new Map());
  // the outbox's messages sent during a reply (yyc/outbox.ts): listed as pending until the server confirms them, also
  // after a reload (when this page's own list of sent messages is empty)
  const outboxEntries = useOutboxEntries(serverId, agentId);
  const { queuedSent, unconfirmedQueued } = useMemo(() => {
    const queuedEntries = outboxEntries.filter((e) => e.queued);
    const known = new Set(sentMidTurn.map((m) => m.id));
    return {
      queuedSent: [
        ...sentMidTurn,
        ...queuedEntries
          .filter((e) => !known.has(e.id))
          .map((e) => {
            const attachmentItems: QueueAttachmentPreview[] = [
              ...e.images.map((meta) => ({
                kind: "image" as const,
                name: meta.fileName ?? "Image",
                mimeType: meta.mimeType,
                size: meta.byteSize ?? null,
                uploadId: meta.uploadId ?? null,
                imageMetadata: meta,
              })),
              ...e.attachments
                .filter((att): att is Extract<typeof att, { type: "uploaded_file" }> => att.type === "uploaded_file")
                .map((att) => ({
                  kind: "file" as const,
                  name: att.fileName,
                  mimeType: att.mimeType,
                  size: att.size,
                  path: att.path,
                })),
            ];
            return {
              id: e.id,
              text: e.text,
              attachments: e.images.length + e.attachments.length,
              ...(attachmentItems.length > 0 ? { attachmentItems } : {}),
              sentAtMs: e.createdAtMs,
            };
          }),
      ],
      unconfirmedQueued: new Set(
        queuedEntries.filter((e) => e.deliveredAtMs === undefined).map((e) => e.id),
      ),
    };
  }, [outboxEntries, sentMidTurn]);
  const queuedIds = useMemo(
    () => [
      ...(serverQueue ?? []).map((m) => m.messageId),
      ...leavingQueue.map((m) => m.id),
      ...queuedSent.map((m) => m.id),
    ],
    [leavingQueue, queuedSent, serverQueue],
  );
  const queuedOnTimeline = useSessionStore((state) => {
    const session = state.sessions[serverId];
    return queuedIdsOnTimeline(
      queuedIds,
      session?.agentStreamTail.get(agentId),
      session?.agentStreamHead.get(agentId),
    );
  });
  const queuedOnTimelineIds = useMemo(
    () => new Set(queuedOnTimeline ? queuedOnTimeline.split(" ") : []),
    [queuedOnTimeline],
  );
  const serverQueueBeforeRef = useRef(serverQueue);
  useEffect(() => {
    const before = serverQueueBeforeRef.current;
    serverQueueBeforeRef.current = serverQueue;
    const now = Date.now();
    setLeavingQueue((leaving) =>
      leavingQueueItems(
        leaving,
        before,
        serverQueue,
        queuedOnTimelineIds,
        withdrawnQueueIdsRef.current,
        now,
      ),
    );
    setQueueClock(now);
  }, [queuedOnTimelineIds, serverQueue]);
  useEffect(() => {
    if (leavingQueue.length === 0) return undefined;
    // once: when the newest of them stops being waited for
    const timer = setTimeout(() => setQueueClock(Date.now()), LEAVING_SHOWN_MS);
    return () => clearTimeout(timer);
  }, [leavingQueue]);
  const serverQueueList = useMemo(
    () =>
      serverQueueItems(
        serverQueue,
        queuedSent,
        queueClock,
        queuedOnTimelineIds,
        leavingQueue,
        unconfirmedQueued,
      ),
    [leavingQueue, queueClock, queuedOnTimelineIds, queuedSent, serverQueue, unconfirmedQueued],
  );
  // a refused send's message says how things stood then ("still replying"): it goes when the reply ends or starts
  useEffect(() => {
    setSendError(null);
  }, [isAgentRunning]);
  const hasAgent = agentState.status !== null;

  const queueWriter = useMemo<QueueWriter>(
    () => ({
      read: (id) => useSessionStore.getState().sessions[serverId]?.queuedMessages?.get(id) ?? [],
      write: (updater) => setQueuedMessages(serverId, updater),
    }),
    [serverId, setQueuedMessages],
  );

  const queueMessage = useCallback(
    (queuedMessage: string, queuedAttachments: ComposerAttachment[]) => {
      const result = queueComposerMessage({
        agentId,
        text: queuedMessage,
        attachments: queuedAttachments,
        queue: queueWriter,
      });
      if (!result.queued) return;

      replaceUserInput("");
      setSelectedAttachments([]);
      resetSuppression();
      clearSentAttachments(queuedAttachments);
    },
    [
      agentId,
      clearSentAttachments,
      queueWriter,
      resetSuppression,
      setSelectedAttachments,
      replaceUserInput,
    ],
  );

  const sendMessageWithContent = useCallback(
    async (
      outgoingMessage: string,
      outgoingAttachments: ComposerAttachment[],
      forceSend?: boolean,
    ) => {
      // nothing goes out before its reply can render (the send button is off until then; this covers other paths)
      if (viewAsReadOnly() || !isReplyDisplayReady()) return;
      const result = await submitAgentInput({
        message: outgoingMessage,
        attachments: outgoingAttachments,
        hasExternalContent,
        allowEmptySubmit,
        forceSend,
        submitBehavior,
        isAgentRunning,
        // Parent-managed submits are still valid submit paths even when the
        // transport is disconnected, because the parent decides the failure mode.
        canSubmit: Boolean(sendAgentMessageRef.current || onSubmitMessageRef.current),
        queueMessage: ({ message: queuedText, attachments: queuedAttachments }) => {
          queueMessage(queuedText, queuedAttachments);
        },
        submitMessage: async ({ message: submitText, attachments: submitAttachments }) => {
          if (submitBehavior !== "preserve-and-lock") {
            beginSubmit(submitAttachments);
          }
          playChatHaptic("send");
          await submitMessage(submitText, submitAttachments);
        },
        clearDraft,
        setUserInput: replaceUserInput,
        setAttachments: (nextAttachments) => {
          setSelectedAttachments(composerWorkspaceAttachment.userAttachmentsOnly(nextAttachments));
        },
        setSendError,
        setIsProcessing,
        onSubmitError: (error) => {
          console.error("[AgentInput] Failed to send message:", error);
        },
        failedToSendMessage: t("composer.errors.failedToSend"),
      });
      completeSubmit({
        result,
        outgoingAttachments,
      });
    },
    [
      allowEmptySubmit,
      beginSubmit,
      clearDraft,
      completeSubmit,
      hasExternalContent,
      isAgentRunning,
      queueMessage,
      setSelectedAttachments,
      replaceUserInput,
      submitBehavior,
      submitMessage,
      t,
    ],
  );

  const handleSubmit = useCallback(
    (payload: MessagePayload) => {
      const outgoingAttachments = buildOutgoingAttachments(attachments);
      const clientSlashCommand = resolveClientSlashCommand({
        text: payload.text,
        hasAttachments: outgoingAttachments.length > 0,
      });
      if (clientSlashCommand && runClientSlashCommand(clientSlashCommand)) {
        return;
      }
      const pluginSlashCommand = resolvePluginClientSlashCommand({
        text: payload.text,
        hasAttachments: outgoingAttachments.length > 0,
        commands: pluginClientSlashCommands,
      });
      if (pluginSlashCommand && runPluginClientSlashCommand(pluginSlashCommand)) return;

      if (blurOnSubmit) {
        messageInputRef.current?.blur();
      }
      void sendMessageWithContent(payload.text, outgoingAttachments, payload.forceSend);
    },
    [
      attachments,
      blurOnSubmit,
      buildOutgoingAttachments,
      runClientSlashCommand,
      pluginClientSlashCommands,
      runPluginClientSlashCommand,
      sendMessageWithContent,
    ],
  );

  const handleTakePhoto = useCallback(async () => {
    const newImages = await pickAndPersistImages({
      pickImages: takePhoto,
      persister: composerImageAttachmentPersister,
    });
    if (newImages.length === 0) return;
    addImages(newImages);
  }, [addImages, takePhoto]);

  const handlePasteImage = useCallback(async () => {
    try {
      const newImages = await pickAndPersistImages({
        pickImages: async () => {
          const image = await readClipboardImage(Clipboard);
          return image ? [image] : null;
        },
        persister: composerImageAttachmentPersister,
      });
      if (newImages.length === 0) {
        toastErrorRef.current(t("composer.errors.noClipboardImage"));
        return;
      }
      addImages(newImages);
    } catch (error) {
      console.error("[Composer] Failed to paste clipboard image:", error);
      toastErrorRef.current(t("composer.errors.pasteImageFailed"));
    }
  }, [addImages, t]);

  const handleNativePasteImages = useCallback(
    (files: readonly NativePastedFile[]) => {
      setPendingNativeImagePastes((pending) => pending + 1);
      void pickAndPersistImages({
        pickImages: async () => normalizeNativePastedImages(files),
        persister: composerImageAttachmentPersister,
      })
        .then((newImages) => {
          if (newImages.length > 0) {
            addImages(newImages);
          }
          return undefined;
        })
        .catch((error) => {
          console.error("[Composer] Failed to persist pasted image:", error);
          toastErrorRef.current(t("composer.errors.pasteImageFailed"));
        })
        .finally(() => {
          setPendingNativeImagePastes((pending) => Math.max(0, pending - 1));
        });
    },
    [addImages, t],
  );

  const uploadSelectedFiles = useCallback(
    async (files: SelectedFile[]) => {
      if (files.length === 0) return;
      if (!client) {
        toastErrorRef.current(t("composer.errors.daemonClientDisconnected"));
        return;
      }

      const placeholders = files.map((file) => ({ id: nextPendingFileId.current++, file }));
      setPendingFiles((pending) => [...pending, ...placeholders]);
      try {
        const uploaded = await uploadFileAttachments({
          client,
          files,
          onProgress: (index, progress) => {
            const id = placeholders[index]?.id;
            if (id !== undefined) {
              setPendingFiles((pending) => withPendingFileProgress(pending, id, progress));
            }
          },
        });
        addFiles(uploaded);
      } catch (error) {
        console.error("[Composer] Failed to upload file:", error);
        toastErrorRef.current(
          error instanceof Error ? error.message : t("composer.errors.uploadFailed"),
        );
      } finally {
        setPendingFiles((pending) => withoutPendingFiles(pending, placeholders));
      }
    },
    [addFiles, client, t],
  );

  const handlePickImage = useCallback(async () => {
    const picked = await pickLibraryMedia();
    if (!picked) return;
    if (picked.images.length > 0) {
      const newImages = await pickAndPersistImages({
        pickImages: async () => picked.images,
        persister: composerImageAttachmentPersister,
      });
      if (newImages.length > 0) {
        addImages(newImages);
      }
    }
    if (picked.files.length > 0) {
      await uploadSelectedFiles(picked.files);
    }
  }, [addImages, pickLibraryMedia, uploadSelectedFiles]);

  const handlePickFile = useCallback(async () => {
    if (!client) {
      toastErrorRef.current(t("composer.errors.daemonClientDisconnected"));
      return;
    }
    try {
      const files = await pickFiles();
      if (!files) return;
      await uploadSelectedFiles(files);
    } catch (error) {
      console.error("[Composer] Failed to upload file:", error);
      toastErrorRef.current(
        error instanceof Error ? error.message : t("composer.errors.uploadFailed"),
      );
    }
  }, [client, pickFiles, t, uploadSelectedFiles]);

  const handleGenericFilesDropped = useCallback(
    async (items: DroppedItem[]) => {
      try {
        const files = droppedItemsToSelectedFiles(items);
        if (files.length === 0) return;
        if (!client || !isConnected) {
          toastErrorRef.current(t("composer.errors.daemonClientDisconnected"));
          return;
        }
        await uploadSelectedFiles(files);
      } catch (error) {
        console.error("[Composer] Failed to upload dropped files:", error);
        toastErrorRef.current(
          error instanceof Error ? error.message : t("composer.errors.uploadFailed"),
        );
      }
    },
    [client, isConnected, t, uploadSelectedFiles],
  );

  const handleRemoveAttachment = useCallback(
    (index: number) => {
      forgeAutoAttachRef.current?.markForgeAttachmentRemoved(selectedAttachments[index]);
      const didRemoveWorkspaceAttachment = removeAttachment({
        selectedAttachments,
        index,
      });
      if (didRemoveWorkspaceAttachment) {
        return;
      }
      setSelectedAttachments((prev) =>
        removeComposerAttachmentAtIndex({ attachments: prev, index, deleteAttachments }),
      );
    },
    [removeAttachment, selectedAttachments, setSelectedAttachments],
  );

  const handleOpenAttachment = useCallback(
    (attachment: ComposerAttachment) => {
      openComposerAttachment({
        attachment,
        setLightboxMetadata,
        openWorkspaceAttachment: openAttachment,
        openExternalUrl: (url) => {
          void openExternalUrl(url);
        },
      });
    },
    [openAttachment],
  );

  const handleCancelAgent = useCallback(() => {
    const targetAgentId = agentIdRef.current;
    const cancellation = cancelComposerAgent({
      client,
      agentId: targetAgentId,
      isAgentRunning,
      isCancellingAgent,
      isConnected,
    });
    if (!cancellation) return;
    playChatHaptic("stop");
    const requestId = getHostRuntimeStore().beginAgentCancellation(serverId, targetAgentId);
    void cancellation
      .catch((error) => {
        const message = resolveErrorMessage(error);
        if (message && message.trim().length > 0) {
          toastErrorRef.current(message);
        }
      })
      .finally(() => {
        getHostRuntimeStore().settleAgentCancellation(serverId, targetAgentId, requestId);
      });
    messageInputRef.current?.focus();
  }, [client, isAgentRunning, isCancellingAgent, isConnected, serverId]);

  const focusMessageInputForKeyboardAction = useCallback(() => {
    focusMessageInputWithPlatformStrategy(messageInputRef);
  }, []);

  const isVoiceModeForAgent = resolveIsVoiceModeForAgent(voice, serverId, agentId);

  const handleToggleRealtimeVoice = useCallback(() => {
    attemptStartRealtimeVoice({
      voice,
      isConnected,
      hasAgent,
      serverId,
      agentId,
      toastErrorRef,
    });
  }, [agentId, hasAgent, isConnected, serverId, voice]);

  const handleEditQueuedMessage = useCallback(
    (id: string) => {
      const result = editQueuedComposerMessage({
        agentId,
        messageId: id,
        queue: queueWriter,
      });
      if (!result) return;
      replaceUserInput(result.text);
      setSelectedAttachments(result.attachments);
    },
    [agentId, queueWriter, replaceUserInput, setSelectedAttachments],
  );

  // A message of the outbox that left it without reaching the server (yyc/outbox-store.ts): refused by the server (its
  // error under the message box, as a send that failed always showed) or taken back with 取消. Its text and images go
  // into the message box again when the box is empty, so nothing typed is lost and nothing typed since is overwritten.
  const textSourceRef = useRef(textSource);
  textSourceRef.current = textSource;
  useEffect(
    () =>
      subscribeOutboxReturns(({ entry, reason, error }) => {
        if (entry.serverId !== serverId || entry.agentId !== agentId) return;
        if (reason === "refused") {
          setSendError(error?.message ?? t("composer.errors.failedToSend"));
        }
        const existingText = textSourceRef.current.getSnapshot();
        if (existingText.trim().length > 0) {
          // Never silently drop a refused or returned message when the user already started typing:
          // prepend the returned text above the new draft and preserve its attachments.
          if (reason === "refused" && entry.text.trim().length > 0) {
            replaceUserInput(`${entry.text}\n\n${existingText}`);
          } else if (reason !== "refused") {
            return;
          }
        } else {
          replaceUserInput(entry.text);
        }
        if (entry.images.length > 0 || entry.attachments.length > 0) {
          const restoredFiles: UserComposerAttachment[] = entry.attachments
            .filter((att): att is Extract<typeof att, { type: "uploaded_file" }> => att.type === "uploaded_file")
            .map((attachment) => ({ kind: "file" as const, attachment }));
          setSelectedAttachments((current) => [
            ...current,
            ...entry.images.map((metadata) => ({ kind: "image" as const, metadata })),
            ...restoredFiles,
          ]);
        }
      }),
    [agentId, replaceUserInput, serverId, setSelectedAttachments, t],
  );

  // a message the server holds until the reply ends: taken back, and its text + attachments put into the box again
  const handleTakeBack = useCallback(
    (id: string) => {
      const item = serverQueueList.find((m) => m.id === id);
      if (!item) return;
      // taken back: when the server's list drops it, its row is not waited for
      withdrawnQueueIdsRef.current.add(id);
      void withdrawQueuedMessage(agentId, id)
        .then(() => {
          replaceUserInput(item.text);
          const remembered = sentQueueAttachmentsRef.current.get(id);
          sentQueueAttachmentsRef.current.delete(id);
          if (remembered && remembered.length > 0) {
            setSelectedAttachments((current) => [
              ...current,
              ...composerWorkspaceAttachment.userAttachmentsOnly(remembered),
            ]);
          } else if (item.attachmentItems && item.attachmentItems.length > 0) {
            const restored: UserComposerAttachment[] = [];
            for (const att of item.attachmentItems) {
              if (att.kind === "image" && att.imageMetadata) {
                restored.push({ kind: "image", metadata: att.imageMetadata });
              } else if (att.kind === "file" && att.path) {
                restored.push({
                  kind: "file",
                  attachment: {
                    type: "uploaded_file",
                    id: att.path,
                    fileName: att.name,
                    mimeType: att.mimeType ?? "application/octet-stream",
                    size: att.size ?? 0,
                    path: att.path,
                  },
                });
              }
            }
            if (restored.length > 0) {
              setSelectedAttachments((current) => [...current, ...restored]);
            }
          }
        })
        .catch((error) => {
          withdrawnQueueIdsRef.current.delete(id);
          setSendError(error instanceof Error ? error.message : t("composer.errors.failedToSend"));
        });
    },
    [agentId, composerWorkspaceAttachment, replaceUserInput, serverQueueList, setSelectedAttachments, t],
  );

  const handleSendServerQueueNow = useCallback(
    (id: string) => {
      if (viewAsReadOnly()) return;
      void sendQueuedMessageNow(agentId, id).catch((error) => {
        setSendError(error instanceof Error ? error.message : t("composer.errors.failedToSend"));
      });
    },
    [agentId, t],
  );

  const handleSendQueuedNow = useCallback(
    async (id: string) => {
      if (!sendAgentMessageRef.current && !onSubmitMessageRef.current) return;
      if (isAgentRunning) {
        // The server takes no message with attachments while a reply runs, so "now" means: this one goes first, and
        // the reply stops for it. The queue drains as soon as the agent is idle (host-runtime
        // drainQueuedAgentMessage).
        setQueuedMessages(serverId, (prev) => {
          const queue = prev.get(agentId) ?? [];
          const item = queue.find((q) => q.id === id);
          if (!item) return prev;
          const next = new Map(prev);
          next.set(agentId, [item, ...queue.filter((q) => q.id !== id)]);
          return next;
        });
        handleCancelAgent();
        return;
      }
      const result = await sendQueuedComposerMessageNow({
        agentId,
        messageId: id,
        queue: queueWriter,
        submitMessage: ({ text, attachments: queuedAttachments }) =>
          submitMessage(text, queuedAttachments),
        failedToSendMessage: t("composer.errors.failedToSend"),
      });
      if (result.status === "failed") {
        setSendError(result.errorMessage);
      }
    },
    [agentId, handleCancelAgent, isAgentRunning, queueWriter, serverId, setQueuedMessages, submitMessage, t],
  );

  const handleQueue = useCallback(
    (payload: MessagePayload) => {
      const outgoingAttachments = buildOutgoingAttachments(attachments);
      const clientSlashCommand = resolveClientSlashCommand({
        text: payload.text,
        hasAttachments: outgoingAttachments.length > 0,
      });
      if (clientSlashCommand && runClientSlashCommand(clientSlashCommand)) {
        return;
      }
      const pluginSlashCommand = resolvePluginClientSlashCommand({
        text: payload.text,
        hasAttachments: outgoingAttachments.length > 0,
        commands: pluginClientSlashCommands,
      });
      if (pluginSlashCommand && runPluginClientSlashCommand(pluginSlashCommand)) return;
      // a read-only view-as tab sends nothing, queued or not (yyc/view-as.ts)
      if (viewAsReadOnly()) return;
      queueMessage(payload.text, outgoingAttachments);
    },
    [
      attachments,
      buildOutgoingAttachments,
      pluginClientSlashCommands,
      queueMessage,
      runClientSlashCommand,
      runPluginClientSlashCommand,
    ],
  );

  const hasSendableContent = hasText || selectedAttachments.length > 0;

  // An open autocomplete owns the arrows; otherwise they may recall sent messages.
  const handleCommandKeyPress = useCallback(
    (event: ComposerKeyPressEvent) => {
      if (autocompleteRef.current?.onKeyPress(event)) return true;
      const recalledText = recall.handleKeyPress(event, () =>
        selectAgentSentMessages(useSessionStore.getState().sessions[serverId], agentId),
      );
      if (recalledText === null) return false;
      event.preventDefault();
      replaceUserInput(recalledText);
      return true;
    },
    [agentId, recall, replaceUserInput, serverId],
  );

  const cancelButtonStyle = useMemo(
    () => buildCancelButtonStyle(isConnected, isCancellingAgent),
    [isConnected, isCancellingAgent],
  );

  const isVoiceSwitching = voice?.isVoiceSwitching ?? false;
  const voiceButtonDisabled = !isConnected || isVoiceSwitching;
  const realtimeVoiceButtonStyle = useCallback(
    (state: PressableStateCallbackType & { hovered?: boolean }) =>
      buildRealtimeVoiceButtonStyle(state.hovered, voiceButtonDisabled, isCompactLayout),
    [isCompactLayout, voiceButtonDisabled],
  );

  const activeActionContent = useMemo(
    () => (
      <ComposerCancelButton
        buttonIconSize={buttonIconSize}
        cancelButtonStyle={cancelButtonStyle}
        handleCancelAgent={handleCancelAgent}
        isConnected={isConnected}
        isCancellingAgent={isCancellingAgent}
        agentInterruptKeys={agentInterruptKeys}
        t={t}
      />
    ),
    [
      agentInterruptKeys,
      buttonIconSize,
      cancelButtonStyle,
      handleCancelAgent,
      isCancellingAgent,
      isConnected,
      t,
    ],
  );

  const rightContent = useMemo(
    () => (
      <ComposerRightControlsSlot
        isVoiceModeForAgent={isVoiceModeForAgent}
        hasAgent={hasAgent}
        isAgentRunning={isAgentRunning}
        hasSendableContent={hasSendableContent}
        isCompact={isCompactLayout}
        showVoice={mode.showVoice}
        buttonIconSize={buttonIconSize}
        handleToggleRealtimeVoice={handleToggleRealtimeVoice}
        isConnected={isConnected}
        isVoiceSwitching={isVoiceSwitching}
        realtimeVoiceButtonStyle={realtimeVoiceButtonStyle}
        voiceToggleKeys={voiceToggleKeys}
        t={t}
      />
    ),
    [
      buttonIconSize,
      handleToggleRealtimeVoice,
      hasAgent,
      hasSendableContent,
      isAgentRunning,
      isConnected,
      isCompactLayout,
      isVoiceModeForAgent,
      isVoiceSwitching,
      mode.showVoice,
      realtimeVoiceButtonStyle,
      t,
      voiceToggleKeys,
    ],
  );

  const contextWindowMeterGlyphSize = buttonIconSize;
  const beforeVoiceContent = useMemo(
    () =>
      hasAgent ? (
        <View style={styles.contextWindowMeterSlot}>
          <ContextWindowMeter
            serverId={serverId}
            agentId={agentId}
            maxTokens={agentState.contextWindowMaxTokens}
            usedTokens={agentState.contextWindowUsedTokens}
            totalCostUsd={agentState.totalCostUsd}
            glyphSize={contextWindowMeterGlyphSize}
          />
        </View>
      ) : null,
    [
      hasAgent,
      serverId,
      agentId,
      agentState.contextWindowMaxTokens,
      agentState.contextWindowUsedTokens,
      agentState.totalCostUsd,
      contextWindowMeterGlyphSize,
    ],
  );

  const hasGithubAttachment = useMemo(
    () =>
      selectedAttachments.some(
        (attachment) =>
          attachment.kind === "forge_change_request" ||
          attachment.kind === "forge_issue" ||
          attachment.kind === "github_pr" ||
          attachment.kind === "github_issue",
      ),
    [selectedAttachments],
  );
  // Composer stays mounted for each focused agent, so avoid a forge CLI call
  // until the forge-specific picker or attachment presentation is visible.
  const { forge } = useCheckoutPrStatusQuery({
    serverId,
    cwd,
    enabled: isConnected && cwd.trim().length > 0 && (isGithubPickerOpen || hasGithubAttachment),
  });
  const forgePresentation = useMemo(() => getForgePresentation(forge), [forge]);

  const githubSearchQueryTrimmed = githubSearchQuery.trim();
  const githubSearchResultsQuery = useForgeSearchQuery({
    client,
    serverId,
    cwd,
    query: githubSearchQueryTrimmed,
    supportsForgeSearch,
    enabled: resolveGithubSearchEnabled(isGithubPickerOpen, isConnected, cwd),
  });

  const githubSearchItemsRaw = githubSearchResultsQuery.data?.items;
  const githubSearchItems = useMemo(() => githubSearchItemsRaw ?? [], [githubSearchItemsRaw]);
  const githubSearchOptions: ComboboxOption[] = useMemo(
    () =>
      githubSearchItems.map((item) => {
        const presentation = getForgePresentation(item.forge ?? "github");
        const numberPrefix =
          item.kind === "change_request"
            ? presentation.numberPrefix
            : presentation.issueNumberPrefix;
        return {
          id: `${item.kind}:${item.number}`,
          label: `${numberPrefix}${item.number} ${item.title}`,
          description: githubSearchQueryTrimmed,
        };
      }),
    [githubSearchItems, githubSearchQueryTrimmed],
  );

  const attachmentMenuItems = useMemo<AttachmentMenuItem[]>(() => {
    const items: AttachmentMenuItem[] = [
      {
        id: "image",
        label: isNative
          ? t("composer.attachments.addPhotoOrVideo")
          : t("composer.attachments.addImage"),
        icon: <ThemedImageIcon size={ICON_SIZE.md} uniProps={iconForegroundMutedMapping} />,
        onSelect: () => {
          void handlePickImage();
        },
      },
    ];
    if (isNative) {
      items.unshift({
        id: "take-photo",
        label: t("composer.attachments.takePhoto"),
        icon: <ThemedCamera size={ICON_SIZE.md} uniProps={iconForegroundMutedMapping} />,
        onSelect: () => {
          void handleTakePhoto();
        },
      });
      items.push({
        id: "paste-image",
        label: t("composer.attachments.pasteImage"),
        icon: <ThemedClipboardPaste size={ICON_SIZE.md} uniProps={iconForegroundMutedMapping} />,
        onSelect: () => {
          void handlePasteImage();
        },
      });
    }
    // GitHub issues / pull requests only where the server searches a forge; CloudCLI never does (docs/paseo-ui.md).
    if (supportsForgeSearch) {
      items.push({
        id: "github",
        label: t("composer.attachments.addIssueOrPr", {
          context: forgePresentation.changeRequestContext,
        }),
        icon: renderForgeAttachmentIcon(forgePresentation.icon),
        onSelect: () => {
          setIsGithubPickerOpen(true);
        },
      });
    }
    items.push(...pluginAttachments.menuItems, {
      id: "file",
      label: t("composer.attachments.addFile"),
      icon: <ThemedPaperclip size={ICON_SIZE.md} uniProps={iconForegroundMutedMapping} />,
      onSelect: () => {
        void handlePickFile();
      },
    });
    return items;
  }, [
    forgePresentation,
    handlePasteImage,
    handlePickFile,
    handlePickImage,
    handleTakePhoto,
    pluginAttachments.menuItems,
    supportsForgeSearch,
    t,
  ]);

  const handleToggleGithubItem = useCallback(
    (item: ForgeSearchItem) => {
      const nextAttachments = toggleForgeAttachmentFromPicker({
        current: attachments,
        item,
        markForgeAttachmentRemoved: (attachment) =>
          forgeAutoAttachRef.current?.markForgeAttachmentRemoved(attachment),
      });
      setSelectedAttachments(nextAttachments);
      setIsGithubPickerOpen(false);
      setGithubSearchQuery("");
    },
    [attachments, setSelectedAttachments, setGithubSearchQuery, setIsGithubPickerOpen],
  );

  const leftContent = useMemo(
    () =>
      renderLeftContent({
        agentControls,
        agentId,
        serverId,
        focusInput,
        isCompactLayout,
        showAgentControls: mode.showAgentControls,
        showModelLabel: mode.showModelLabel,
      }),
    [agentControls, agentId, focusInput, isCompactLayout, mode.showAgentControls, mode.showModelLabel, serverId],
  );

  const handleAttachButtonRef = useCallback((node: View | null) => {
    attachButtonRef.current = node;
  }, []);

  const handleSelectionChange = useCallback(
    (selection: { start: number; end: number }) => {
      if (isWeb) {
        cursorPublication.stage(selection.start);
      } else {
        cursor.setState(selection.start);
      }
    },
    [cursorPublication, cursor],
  );

  const handleFocusChange = useCallback(
    (focused: boolean) => {
      setIsMessageInputFocused(focused);
      if (focused) {
        onAttentionInputFocus?.();
      }
    },
    [onAttentionInputFocus],
  );

  const handleLightboxClose = useCallback(() => {
    setLightboxMetadata(null);
  }, []);
  const lightboxSource = useMemo<ImageLightboxSource | null>(
    () => (lightboxMetadata ? { type: "attachment", metadata: lightboxMetadata } : null),
    [lightboxMetadata],
  );

  const handleGithubPickerOpenChange = useCallback(
    (open: boolean) => {
      setIsGithubPickerOpen(open);
      if (!open) {
        setGithubSearchQuery("");
      }
    },
    [setGithubSearchQuery],
  );

  const resolveGithubPickerOption = useCallback(
    (optionId: string) => {
      const item = findForgeItemByOption(githubSearchItems, optionId);
      if (!item) return null;
      return { item, selected: isAttachmentSelectedForForgeItem(selectedAttachments, item) };
    },
    [githubSearchItems, selectedAttachments],
  );

  // Fullscreen fills the dock slot: the chain down to the input stretches and drops
  // the inline padding, which the fullscreen presentation supplies itself.
  const inputAreaContainerStyle = useMemo(
    () => [
      styles.inputAreaContainer,
      isComposerLocked && styles.inputAreaLocked,
      isFullscreen && styles.inputAreaFullscreen,
    ],
    [isComposerLocked, isFullscreen],
  );
  const inputAreaContentStyle = useMemo(
    () => [styles.inputAreaContent, isFullscreen && styles.fullscreenFill],
    [isFullscreen],
  );
  const messageInputContainerStyle = useMemo(
    () => [styles.messageInputContainer, isFullscreen && styles.fullscreenFill],
    [isFullscreen],
  );

  const attachmentTray = useMemo(
    () =>
      renderAttachmentTray({
        serverId,
        selectedAttachments,
        pendingFiles,
        imageUploads,
        isComposerLocked,
        handleOpenAttachment,
        handleRemoveAttachment,
        labels: {
          openImage: t("composer.attachments.openImage"),
          removeImage: t("composer.attachments.removeImage"),
          removeFile: t("composer.attachments.removeFile"),
          uploading: (percent: number) => t("composer.attachments.uploading", { percent }),
          openGithub: (kind: string, numberLabel: string) =>
            t("composer.attachments.openGithub", { kind, number: numberLabel }),
          removeGithub: (kind: string, numberLabel: string) =>
            t("composer.attachments.removeGithub", { kind, number: numberLabel }),
        },
      }),
    [
      handleOpenAttachment,
      handleRemoveAttachment,
      isComposerLocked,
      serverId,
      selectedAttachments,
      pendingFiles,
      imageUploads,
      t,
    ],
  );

  const queueList = useMemo(
    () =>
      renderQueueTrack({
        serverQueue: serverQueueList,
        handleTakeBack,
        handleSendServerQueueNow,
        takeBackLabel: t("composer.attachments.editQueuedMessage"),
        cancelPendingLabel: t("message.pending.cancel"),
        queuedMessages,
        handleEditQueuedMessage,
        handleSendQueuedNow,
        editLabel: t("composer.attachments.editQueuedMessage"),
        sendNowLabel: t("composer.attachments.sendQueuedMessageNow"),
      }),
    [
      handleEditQueuedMessage,
      handleSendQueuedNow,
      handleSendServerQueueNow,
      handleTakeBack,
      queuedMessages,
      serverQueueList,
      t,
    ],
  );

  const autocompleteConfiguration = useMemo(
    () => ({
      setUserInput: replaceUserInput,
      serverId,
      agentId,
      draft: commandDraft,
      canExecuteClientSlashCommand: buildOutgoingAttachments(attachments).length === 0,
      onClientSlashCommand: runClientSlashCommand,
      pluginClientSlashCommands,
    }),
    [
      replaceUserInput,
      serverId,
      agentId,
      commandDraft,
      buildOutgoingAttachments,
      attachments,
      runClientSlashCommand,
      pluginClientSlashCommands,
    ],
  );

  const isSubmitLoadingVisible =
    isProcessing || isSubmitLoading || isUploadingFile || pendingNativeImagePastes > 0;
  const isViewAsReadOnly = useViewAsReadOnly();
  // the deployment closed the conversation to messages (its session is paused elsewhere): the box says why and takes
  // nothing until it opens again
  const closedReason =
    useSessionStore((state) => state.sessions[serverId]?.agents.get(agentId)?.closed) ?? null;
  const frozenState =
    useSessionStore((state) => state.sessions[serverId]?.agents.get(agentId)?.frozen) ?? null;
  const idleFrozenPlaceholder =
    closedReason === null &&
    frozenState !== null &&
    !shouldShowTimeMachineCard(frozenState, isAgentRunning)
      ? t("conversation.timeMachine.idlePlaceholder")
      : null;
  // Send waits for the reply display (Deyao, 2026-10-29; loading/stages.ts): nothing goes out before its reply can
  // render. Every composer (new chat, conversation, setup) and so the early box's Enter, which goes through this gate.
  const replyDisplayReady = useReplyDisplayReady();
  const replyDisplayFailed = useReplyDisplayFailed();
  const unavailableModel = useUnavailableModelStatus(hasAgent ? agentId : null);
  const isSubmitDisabled =
    isSubmitLoadingVisible ||
    isSubmitUnavailable ||
    !replyDisplayReady ||
    (waitForForgeAutoAttachOnSubmit && isForgeResolving) ||
    isViewAsReadOnly ||
    closedReason !== null ||
    unavailableModel !== null;

  // Disable drops while submitting/uploading: the submit path clears and restores attachments,
  // so a drop in that window would be lost or land on a locked draft. `disabled` hides the
  // backdrop and rejects the drop atomically, instead of accepting a drop with no feedback.
  useFileDrop(
    {
      onFiles: addImages,
      onGenericFiles: handleGenericFilesDropped,
      onWorkspaceFile: handleWorkspaceFileDropped,
    },
    { disabled: isSubmitLoadingVisible },
  );

  // Focusing the composer on a touch screen raises the on-screen keyboard over the conversation.
  const messageInputAutoFocus = autoFocus && isDesktopWebBreakpoint && hasFinePointer;
  // Never cancel a running agent when the user taps the send button while an attachment is still uploading.
  const submitLoadingPressHandler =
    isAgentRunning && !isUploadingFile && pendingNativeImagePastes === 0 && !hasSendableContent
      ? handleCancelAgent
      : undefined;
  const sendErrorNode = useMemo(
    () =>
      sendError ? (
        <Text accessibilityRole="alert" style={styles.sendErrorText}>
          {sendError}
        </Text>
      ) : unavailableModel && !unavailableModel.menuOpen ? (
        <Text
          accessibilityRole="alert"
          style={styles.unavailableModelErrorText}
          testID="yyc-model-unavailable-error"
        >
          {unavailableModel.message}
        </Text>
      ) : !replyDisplayReady && replyDisplayFailed ? (
        <ReplyDisplayLoadFailed />
      ) : null,
    [sendError, unavailableModel, replyDisplayReady, replyDisplayFailed],
  );
  const githubEmptyText = githubSearchResultsQuery.isFetching
    ? t("composer.github.searching")
    : t("composer.github.noResults");

  return (
    <>
      <ComposerKeyboardRegistration
        handlerId={keyboardHandlerIdRef.current}
        messageInputRef={messageInputRef}
        isAgentRunning={isAgentRunning}
        isCancellingAgent={isCancellingAgent}
        isConnected={isConnected}
        handleCancelAgent={handleCancelAgent}
        focusMessageInputForKeyboardAction={focusMessageInputForKeyboardAction}
        isMessageInputFocused={isMessageInputFocused}
      />
      <View
        style={
          isFullscreen ? animatedStaticStyles.fullscreenContainer : animatedStaticStyles.container
        }
      >
        <AttachmentLightbox source={lightboxSource} onClose={handleLightboxClose} />
        {/* Input area */}
        <View style={inputAreaContainerStyle}>
          <View style={inputAreaContentStyle}>
            {isFullscreen ? null : <ViewAsBox />}
            {isFullscreen ? null : queueList}
            {!isFullscreen && hasAgent ? (
              <HarnessHandoffStrip serverId={serverId} agentId={agentId} />
            ) : null}
            {!isFullscreen && hasAgent ? (
              <WorkspaceQuotaBanner serverId={serverId} agentId={agentId} />
            ) : null}
            {!isFullscreen && sendErrorNode}

            <ComposerAutocompleteBinding
              text={textSource}
              cursor={cursor}
              recall={recall}
              inputRef={messageInputRef}
              anchorStyle={messageInputContainerStyle}
              mode={mode}
              show={!isFullscreen}
              ref={autocompleteRef}
              configuration={autocompleteConfiguration}
            >
              <ComposerForgeBinding
                text={textSource}
                configuration={forgeConfiguration}
                ref={forgeAutoAttachRef}
                onResolvingChange={setIsForgeResolving}
              />

              {/* MessageInput handles everything: text, dictation, attachments, all buttons */}
              <RenderProfile id="MessageInput">
                <StableMessageInput
                  ref={messageInputRef}
                  editingSession={editingSession}
                  submissionError={sendErrorNode}
                  value={textSource.getSnapshot()}
                  onChangeText={setUserInput}
                  onSubmit={handleSubmit}
                  hasExternalContent={hasExternalContent}
                  allowEmptySubmit={allowEmptySubmit}
                  submitButtonAccessibilityLabel={submitButtonAccessibilityLabel}
                  submitButtonTestID={submitButtonTestID}
                  submitIcon={submitIcon}
                  isSubmitDisabled={isSubmitDisabled}
                  isSubmitLoading={isSubmitLoadingVisible}
                  preserveHeightOnSubmit={submitBehavior === "preserve-and-lock"}
                  attachments={selectedAttachments}
                  cwd={cwd}
                  attachmentMenuItems={attachmentMenuItems}
                  onAttachButtonRef={handleAttachButtonRef}
                  onAddImages={addImages}
                  onPasteImages={handleNativePasteImages}
                  client={client}
                  isReadyForDictation={isDictationReady}
                  placeholder={closedReason ?? idleFrozenPlaceholder ?? messagePlaceholder}
                  autoFocus={messageInputAutoFocus}
                  autoFocusKey={`${serverId}:${agentId}:${autoFocusKey ?? ""}`}
                  disabled={isSubmitLoading}
                  leftContent={leftContent}
                  beforeVoiceContent={beforeVoiceContent}
                  rightContent={rightContent}
                  activeActionContent={activeActionContent}
                  voiceServerId={serverId}
                  voiceAgentId={agentId}
                  isAgentRunning={isAgentRunning}
                  defaultSendBehavior={activeSendBehavior}
                  onQueue={handleQueue}
                  onSubmitLoadingPress={submitLoadingPressHandler}
                  onKeyPress={handleCommandKeyPress}
                  onSelectionChange={handleSelectionChange}
                  onFocusChange={handleFocusChange}
                  onHeightChange={onComposerHeightChange}
                  inputWrapperStyle={inputWrapperStyle}
                  attachmentSlot={attachmentTray}
                  inputMode={inputMode}
                  readOnly={readOnly || isViewAsReadOnly || closedReason !== null}
                  textReplacement={textReplacement}
                  submitLabel={submitLabel}
                />
              </RenderProfile>
              {supportsForgeSearch ? (
                <LazyForgeSearchPicker
                  visible={isGithubPickerOpen}
                  options={githubSearchOptions}
                  searchPlaceholder={t("composer.github.searchPlaceholder", {
                    context: forgePresentation.changeRequestContext,
                  })}
                  title={t("composer.github.title", {
                    context: forgePresentation.changeRequestContext,
                  })}
                  onOpenChange={handleGithubPickerOpenChange}
                  onSearchQueryChange={setGithubSearchQuery}
                  anchorRef={attachButtonRef}
                  emptyText={githubEmptyText}
                  resolveOption={resolveGithubPickerOption}
                  onToggle={handleToggleGithubItem}
                />
              ) : null}
              {pluginAttachments.picker}
            </ComposerAutocompleteBinding>
          </View>
        </View>
      </View>
    </>
  );
}

const animatedStaticStyles = RNStyleSheet.create({
  container: {
    flexDirection: "column",
    // Propagate the viewport's height constraint down to the scrolling input.
    flexShrink: 1,
    position: "relative",
  },
  fullscreenContainer: {
    flexDirection: "column",
    flex: 1,
    minHeight: 0,
    position: "relative",
  },
});

const styles = StyleSheet.create((theme: Theme) => ({
  borderSeparator: {
    height: theme.borderWidth[1],
    backgroundColor: theme.colors.border,
  },
  inputAreaContainer: {
    flexShrink: 1,
    position: "relative",
    minHeight: FOOTER_HEIGHT,
    marginHorizontal: "auto",
    alignItems: "center",
    width: "100%",
    overflow: "visible",
    paddingHorizontal: theme.spacing[4],
    paddingBottom: theme.spacing[4],
  },
  inputAreaLocked: {
    opacity: 0.6,
  },
  inputAreaFullscreen: {
    flex: 1,
    minHeight: 0,
    alignItems: "stretch",
    paddingHorizontal: 0,
    paddingBottom: 0,
  },
  fullscreenFill: {
    flex: 1,
    minHeight: 0,
    maxWidth: "100%",
  },
  inputAreaContent: {
    flexShrink: 1,
    width: "100%",
    maxWidth: theme.contentMaxWidth,
    gap: theme.spacing[3],
  },
  messageInputContainer: {
    flexShrink: 1,
    position: "relative",
    width: "100%",
    gap: theme.spacing[3],
  },
  // The target: 44 px on a phone around the drawn disc, the disc itself from md up (as the send button)
  cancelButton: {
    width: touchSize(28),
    height: touchSize(28),
    borderRadius: theme.borderRadius.full,
    alignItems: "center",
    justifyContent: "center",
    marginLeft: {
      xs: 0,
      md: theme.spacing[1],
    },
  },
  cancelDisc: {
    width: {
      xs: 36,
      md: 28,
    },
    height: {
      xs: 36,
      md: 28,
    },
    borderRadius: theme.borderRadius.full,
    backgroundColor: theme.colors.palette.red[600],
    alignItems: "center",
    justifyContent: "center",
  },
  rightControls: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
  },
  contextWindowMeterSlot: {
    width: touchSize(28),
    height: touchSize(28),
    flexShrink: 0,
    alignItems: "center",
    justifyContent: "center",
  },
  realtimeVoiceButton: {
    width: touchSize(28),
    height: touchSize(28),
    borderRadius: theme.borderRadius.full,
    alignItems: "center",
    justifyContent: "center",
  },
  realtimeVoiceButtonCompactReserve: {
    marginLeft: theme.spacing[1],
  },
  realtimeVoiceButtonActive: {
    backgroundColor: theme.colors.palette.green[600],
    borderColor: theme.colors.palette.green[800],
  },
  iconButtonHovered: {
    backgroundColor: theme.colors.surface2,
  },
  attachmentTray: {
    flexDirection: "row",
    gap: theme.spacing[2],
    flexWrap: "wrap",
  },
  tooltipRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  tooltipText: {
    fontSize: theme.fontSize.base,
    color: theme.colors.popoverForeground,
  },
  buttonDisabled: {
    opacity: 0.5,
  },
  queueTrack: {
    flexDirection: "column",
    gap: theme.spacing[2],
  },
  sendErrorText: {
    color: theme.colors.palette.red[500],
    fontSize: theme.fontSize.base,
  },
  unavailableModelErrorText: {
    color: theme.colors.statusDanger,
    fontSize: theme.fontSize.base,
  },
})) as unknown as Record<string, object>;

const ThemedAttachmentSpinner = withUnistyles(LoadingSpinner);
const ThemedGitPullRequest = withUnistyles(GitPullRequest);
const ThemedCircleDot = withUnistyles(CircleDot);
// The pull request / issue picker is its own chunk, fetched when it first opens (composer/forge-picker.tsx)
const LazyForgeSearchPicker = lazySheet(
  "forge-picker",
  () => import("./forge-picker"),
  (module) => module.ForgeSearchPicker,
);
const ThemedAudioLines = withUnistyles(AudioLines);
const ThemedPaperclip = withUnistyles(Paperclip);
const ThemedImageIcon = withUnistyles(ImageIcon);
const ThemedClipboardPaste = withUnistyles(ClipboardPaste);
const ThemedCamera = withUnistyles(Camera);
const ThemedFileText = withUnistyles(FileText);
const iconForegroundMapping = (theme: Theme) => ({ color: theme.colors.foreground });
const iconForegroundMutedMapping = (theme: Theme) => ({ color: theme.colors.foregroundMuted });

function renderForgeAttachmentIcon(icon: string): ReactElement {
  return (
    <ForgeBrandIcon iconKind={icon} size={ICON_SIZE.md} uniProps={iconForegroundMutedMapping} />
  );
}

const githubPrPillIcon = (
  <ThemedGitPullRequest size={ICON_SIZE.sm} uniProps={iconForegroundMutedMapping} />
);
const githubIssuePillIcon = (
  <ThemedCircleDot size={ICON_SIZE.sm} uniProps={iconForegroundMutedMapping} />
);
const filePillIcon = <ThemedFileText size={ICON_SIZE.sm} uniProps={iconForegroundMutedMapping} />;

const pendingFilePillIcon = (
  <ThemedAttachmentSpinner size={18} uniProps={iconForegroundMutedMapping} />
);
