import React, { useMemo, useState } from "react";
import { Pressable, Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { useSessionStore } from "@/stores/session-store";
import type { StreamItem } from "@/types/stream";

const QUOTA_PATTERNS: readonly RegExp[] = [
  /disk quota exceeded/i,
  /\bEDQUOT\b/,
  /\bENOSPC\b/,
  /\bquota_exceeded\b/i,
  /no space left on device/i,
  /\/workspace.*(?:full|quota)/i,
];

/** Recognizes `/workspace` disk-quota / ENOSPC / EDQUOT failures in notifications or tool errors. */
export function isWorkspaceQuotaError(text: string | null | undefined): boolean {
  if (!text) return false;
  return QUOTA_PATTERNS.some((re) => re.test(text));
}

function stringifyUnknown(value: unknown): string | null {
  if (typeof value === "string") return value;
  if (value && typeof value === "object") {
    try {
      return JSON.stringify(value);
    } catch {
      return null;
    }
  }
  return null;
}

function extractItemErrorText(item: StreamItem): string | null {
  if (item.kind === "notification") {
    return item.message;
  }
  if (item.kind === "tool_call") {
    const { data } = item.payload;
    if (data.status !== "failed") return null;
    const parts: string[] = [];
    const err = stringifyUnknown(data.error);
    if (err) parts.push(err);
    if (item.payload.source === "agent") {
      const detail = stringifyUnknown(item.payload.data.detail);
      if (detail) parts.push(detail);
    } else {
      const result = stringifyUnknown(item.payload.data.result);
      if (result) parts.push(result);
    }
    return parts.join("\n");
  }
  return null;
}

/**
 * Returns the latest item ID of an active `/workspace` disk-quota error since the most recent
 * user message, or `null` when no quota error occurred in the current turn.
 */
export function findActiveWorkspaceQuotaErrorId(items: readonly StreamItem[]): string | null {
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (!item) continue;
    if (item.kind === "user_message") {
      return null;
    }
    const text = extractItemErrorText(item);
    if (isWorkspaceQuotaError(text)) {
      return item.id;
    }
  }
  return null;
}

/**
 * Approved Option 3A: Calm amber banner pinned above the composer whenever `/workspace` hits
 * its disk/file quota (`ENOSPC` / `EDQUOT`), reminding the user to free space or move caches
 * to `/tmp`. Dismissible per occurrence and clears automatically on the next turn.
 */
export function WorkspaceQuotaBanner({
  serverId,
  agentId,
}: {
  serverId: string;
  agentId: string;
}) {
  const { t } = useTranslation();
  const tail = useSessionStore(
    (state) => state.sessions[serverId]?.agentStreamTail.get(agentId) ?? null,
  );
  const head = useSessionStore(
    (state) => state.sessions[serverId]?.agentStreamHead.get(agentId) ?? null,
  );
  const [dismissedId, setDismissedId] = useState<string | null>(null);

  const activeErrorId = useMemo(() => {
    const items: StreamItem[] = [];
    if (tail) items.push(...tail);
    if (head) items.push(...head);
    return findActiveWorkspaceQuotaErrorId(items);
  }, [head, tail]);

  if (!activeErrorId || activeErrorId === dismissedId) {
    return null;
  }

  return (
    <View
      style={styles.banner}
      testID="yyc-workspace-quota-banner"
      accessibilityRole="alert"
    >
      <View style={styles.dot} />
      <View style={styles.content}>
        <Text style={styles.title} numberOfLines={1}>
          {t("conversation.workspaceQuota.title", {
            defaultValue: "/workspace storage limit reached",
          })}
        </Text>
        <Text style={styles.body} numberOfLines={2}>
          {t("conversation.workspaceQuota.body", {
            defaultValue: "Free space in /workspace or move caches to /tmp to keep saving files.",
          })}
        </Text>
      </View>
      <Pressable
        onPress={() => setDismissedId(activeErrorId)}
        accessibilityRole="button"
        accessibilityLabel={t("conversation.workspaceQuota.dismiss", { defaultValue: "Dismiss" })}
        testID="yyc-workspace-quota-dismiss"
        style={({ pressed }) => [styles.dismissButton, pressed && styles.dismissPressed]}
      >
        <Text style={styles.dismissText}>
          {t("conversation.workspaceQuota.dismiss", { defaultValue: "Dismiss" })}
        </Text>
      </Pressable>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  banner: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    marginBottom: theme.spacing[2],
    borderRadius: theme.borderRadius.lg,
    backgroundColor: "rgba(217, 119, 6, 0.12)",
    borderWidth: 1,
    borderColor: "rgba(245, 158, 11, 0.35)",
  },
  dot: {
    width: 8,
    height: 8,
    borderRadius: 4,
    backgroundColor: "#d97706",
    flexShrink: 0,
  },
  content: {
    flex: 1,
    minWidth: 0,
  },
  title: {
    color: "#d97706",
    fontSize: theme.fontSize.sm,
    fontWeight: "600",
  },
  body: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    marginTop: 1,
  },
  dismissButton: {
    paddingHorizontal: theme.spacing[2],
    paddingVertical: 4,
    borderRadius: theme.borderRadius.md,
  },
  dismissPressed: {
    opacity: 0.7,
  },
  dismissText: {
    color: "#d97706",
    fontSize: theme.fontSize.sm,
    fontWeight: "600",
  },
}));
