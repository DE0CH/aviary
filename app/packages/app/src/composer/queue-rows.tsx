import { useCallback } from "react";
import { Image, Pressable, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { ArrowUp, Image as ImageIcon, Paperclip, Pencil, X } from "lucide-react-native";
import type { AttachmentMetadata, ComposerAttachment } from "@/attachments/types";
import { useAttachmentPreviewUrl } from "@/attachments/use-attachment-preview-url";
import { lazyArea } from "@/components/lazy-area";
import type { QueuedComposerMessage } from "@/composer/actions";
import { ICON_SIZE, type Theme } from "@/styles/theme";
import { loadReplyChunk } from "@/loading/stages";
import { PENDING_BUBBLE_OPACITY } from "@/yyc/outbox";
import { cancelOutboxEntry } from "@/yyc/outbox-store";
import type { QueueAttachmentPreview, ServerQueueItem } from "@/yyc/server-queue";

/**
 * The rows of the queue above the message box (the server's queue, and the app's own where the server keeps none).
 * Option A: compact inline 34px image thumbnails + file chips inside each queued row.
 */

const PendingSendLine = lazyArea(
  "pending-send",
  loadReplyChunk,
  (module) => module.PendingSendLine,
  null,
);

const MAX_INLINE_ATTACHMENTS = 4;

function QueueImageThumb({ metadata, name }: { metadata: AttachmentMetadata; name: string }) {
  const previewUrl = useAttachmentPreviewUrl(metadata);
  if (previewUrl) {
    return (
      <Image
        source={{ uri: previewUrl }}
        style={styles.thumbImage}
        accessibilityLabel={name}
        testID="queue-attachment-thumb"
      />
    );
  }
  return (
    <View style={styles.thumbPlaceholder} testID="queue-attachment-thumb">
      <ThemedImageIcon size={14} uniProps={iconMutedMapping} />
    </View>
  );
}

function QueueAttachmentStrip({
  items,
  fallbackCount,
  pending,
}: {
  items: readonly QueueAttachmentPreview[] | undefined;
  fallbackCount: number;
  pending?: boolean;
}) {
  const list = items ?? [];
  if (list.length === 0 && fallbackCount <= 0) return null;
  if (list.length === 0) {
    return (
      <View style={[styles.attachStrip, pending && styles.pendingDim]} testID="queue-attachment-strip">
        <View style={styles.fileChip}>
          <ThemedPaperclip size={12} uniProps={iconMutedMapping} />
          <Text style={styles.fileChipText} numberOfLines={1}>
            {fallbackCount === 1 ? "1 attachment" : `${fallbackCount} attachments`}
          </Text>
        </View>
      </View>
    );
  }
  const visible = list.slice(0, MAX_INLINE_ATTACHMENTS);
  const overflow = list.length - visible.length;
  return (
    <View style={[styles.attachStrip, pending && styles.pendingDim]} testID="queue-attachment-strip">
      {visible.map((att, idx) =>
        att.kind === "image" ? (
          att.imageMetadata ? (
            <QueueImageThumb key={`${att.name}-${idx}`} metadata={att.imageMetadata} name={att.name} />
          ) : (
            <View key={`${att.name}-${idx}`} style={styles.fileChip} testID="queue-attachment-chip">
              <ThemedImageIcon size={12} uniProps={iconMutedMapping} />
              <Text style={styles.fileChipText} numberOfLines={1}>
                {att.name}
              </Text>
            </View>
          )
        ) : (
          <View key={`${att.name}-${idx}`} style={styles.fileChip} testID="queue-attachment-chip">
            <ThemedPaperclip size={12} uniProps={iconMutedMapping} />
            <Text style={styles.fileChipText} numberOfLines={1}>
              {att.name}
            </Text>
          </View>
        ),
      )}
      {overflow > 0 ? (
        <View style={styles.overflowBadge} testID="queue-attachment-overflow">
          <Text style={styles.overflowText}>{`+${overflow}`}</Text>
        </View>
      ) : null}
    </View>
  );
}

export function composerAttachmentsToPreviews(
  attachments: readonly ComposerAttachment[],
): QueueAttachmentPreview[] {
  const out: QueueAttachmentPreview[] = [];
  for (const att of attachments) {
    if (att.kind === "image") {
      out.push({
        kind: "image",
        name: att.metadata.fileName ?? "Image",
        mimeType: att.metadata.mimeType,
        size: att.metadata.byteSize ?? null,
        uploadId: att.metadata.uploadId ?? null,
        imageMetadata: att.metadata,
      });
    } else if (att.kind === "file") {
      out.push({
        kind: "file",
        name: att.attachment.fileName,
        mimeType: att.attachment.mimeType,
        size: att.attachment.size,
        path: att.attachment.path,
      });
    } else if (att.kind === "workspace_file") {
      const name = att.path.split("/").pop() || att.path;
      out.push({ kind: "file", name, path: att.path });
    }
  }
  return out;
}

export interface ServerQueuedRowProps {
  item: ServerQueueItem;
  onTakeBack: (id: string) => void;
  onSendNow: (id: string) => void;
  takeBackLabel: string;
  sendNowLabel: string;
  cancelLabel: string;
}

/**
 * A message of the server's queue: its attachments (inline 34px thumbnails + file chips) and text,
 * "send now" (stops the running reply so the queued message runs), and take-back for held messages.
 */
export function ServerQueuedRow({
  item,
  onTakeBack,
  onSendNow,
  takeBackLabel,
  sendNowLabel,
  cancelLabel,
}: ServerQueuedRowProps) {
  const handleTakeBack = useCallback(() => {
    onTakeBack(item.id);
  }, [onTakeBack, item.id]);
  const handleSendNow = useCallback(() => {
    onSendNow(item.id);
  }, [onSendNow, item.id]);
  const handleCancelPending = useCallback(() => {
    cancelOutboxEntry(item.id);
  }, [item.id]);
  const hasText = item.text.trim().length > 0;
  if (item.pendingSinceMs !== undefined) {
    return (
      <View style={styles.queueItem} testID="server-queue-item" aria-busy>
        <View style={styles.queueBody}>
          <QueueAttachmentStrip items={item.attachmentItems} fallbackCount={item.attachments} pending />
          {hasText ? (
            <Text style={[styles.queueText, styles.queueTextPending]} numberOfLines={2} ellipsizeMode="tail">
              {item.text}
            </Text>
          ) : null}
          <PendingSendLine sinceMs={item.pendingSinceMs} compact />
        </View>
        <View style={styles.queueActions}>
          <Pressable
            onPress={handleCancelPending}
            style={styles.queueActionButton}
            accessibilityLabel={cancelLabel}
            accessibilityRole="button"
            testID="server-queue-cancel-pending"
          >
            <ThemedX size={ICON_SIZE.sm} uniProps={iconForegroundMapping} />
          </Pressable>
        </View>
      </View>
    );
  }
  return (
    <View style={styles.queueItem} testID="server-queue-item">
      <View style={styles.queueBody}>
        <QueueAttachmentStrip items={item.attachmentItems} fallbackCount={item.attachments} />
        {hasText ? (
          <Text style={styles.queueText} numberOfLines={2} ellipsizeMode="tail">
            {item.text}
          </Text>
        ) : null}
      </View>
      <View style={styles.queueActions}>
        {item.held ? (
          <Pressable
            onPress={handleTakeBack}
            style={styles.queueActionButton}
            accessibilityLabel={takeBackLabel}
            accessibilityRole="button"
            testID="server-queue-take-back"
          >
            <ThemedPencil size={ICON_SIZE.sm} uniProps={iconForegroundMapping} />
          </Pressable>
        ) : null}
        <Pressable
          onPress={handleSendNow}
          style={[styles.queueActionButton, styles.queueSendButton]}
          accessibilityLabel={sendNowLabel}
          accessibilityRole="button"
          testID="server-queue-send-now"
        >
          <ThemedArrowUp size={ICON_SIZE.sm} uniProps={iconAccentForegroundMapping} />
        </Pressable>
      </View>
    </View>
  );
}

export interface QueuedMessageRowProps {
  item: QueuedComposerMessage;
  onEdit: (id: string) => void;
  onSendNow: (id: string) => void;
  editLabel: string;
  sendNowLabel: string;
}

export function QueuedMessageRow({
  item,
  onEdit,
  onSendNow,
  editLabel,
  sendNowLabel,
}: QueuedMessageRowProps) {
  const handleEdit = useCallback(() => {
    onEdit(item.id);
  }, [onEdit, item.id]);
  const handleSendNow = useCallback(() => {
    onSendNow(item.id);
  }, [onSendNow, item.id]);
  const previews = composerAttachmentsToPreviews(item.attachments);
  const hasText = item.text.trim().length > 0;
  return (
    <View style={styles.queueItem} testID="client-queue-item">
      <View style={styles.queueBody}>
        <QueueAttachmentStrip items={previews} fallbackCount={item.attachments.length} />
        {hasText ? (
          <Text style={styles.queueText} numberOfLines={2} ellipsizeMode="tail">
            {item.text}
          </Text>
        ) : null}
      </View>
      <View style={styles.queueActions}>
        <Pressable
          onPress={handleEdit}
          style={styles.queueActionButton}
          accessibilityLabel={editLabel}
          accessibilityRole="button"
        >
          <ThemedPencil size={ICON_SIZE.sm} uniProps={iconForegroundMapping} />
        </Pressable>
        <Pressable
          onPress={handleSendNow}
          style={[styles.queueActionButton, styles.queueSendButton]}
          accessibilityLabel={sendNowLabel}
          accessibilityRole="button"
        >
          <ThemedArrowUp size={ICON_SIZE.sm} uniProps={iconAccentForegroundMapping} />
        </Pressable>
      </View>
    </View>
  );
}

const ThemedPencil = withUnistyles(Pencil);
const ThemedArrowUp = withUnistyles(ArrowUp);
const ThemedX = withUnistyles(X);
const ThemedPaperclip = withUnistyles(Paperclip);
const ThemedImageIcon = withUnistyles(ImageIcon);
const iconForegroundMapping = (theme: Theme) => ({ color: theme.colors.foreground });
const iconMutedMapping = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const iconAccentForegroundMapping = (theme: Theme) => ({ color: theme.colors.accentForeground });

const styles = StyleSheet.create((theme: Theme) => ({
  queueItem: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    backgroundColor: theme.colors.surface1,
    borderRadius: theme.borderRadius.lg,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    gap: theme.spacing[2],
  },
  queueBody: {
    flex: 1,
    minWidth: 0,
    gap: theme.spacing[1.5],
  },
  attachStrip: {
    flexDirection: "row",
    flexWrap: "wrap",
    alignItems: "center",
    gap: theme.spacing[1.5],
  },
  pendingDim: {
    opacity: PENDING_BUBBLE_OPACITY,
  },
  thumbImage: {
    width: 34,
    height: 34,
    borderRadius: theme.borderRadius.md,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface2,
  },
  thumbPlaceholder: {
    width: 34,
    height: 34,
    borderRadius: theme.borderRadius.md,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface2,
    alignItems: "center",
    justifyContent: "center",
  },
  fileChip: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    maxWidth: 160,
    height: 28,
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface2,
  },
  fileChipText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    flexShrink: 1,
  },
  overflowBadge: {
    height: 28,
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    backgroundColor: theme.colors.surface2,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    alignItems: "center",
    justifyContent: "center",
  },
  overflowText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
  },
  queueText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
  queueTextPending: {
    opacity: PENDING_BUBBLE_OPACITY,
  },
  queueActions: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  queueActionButton: {
    width: 32,
    height: 32,
    borderRadius: theme.borderRadius.full,
    alignItems: "center",
    justifyContent: "center",
    backgroundColor: theme.colors.surface2,
  },
  queueSendButton: {
    backgroundColor: theme.colors.accent,
  },
}));
