import React from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";

const ROLLBACK_PATTERN =
  /(?:rolled back to checkpoint|sandbox\.rollback|已回復至先前檢查點)(?:\s+([0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.+-]+Z?))?/i;

const ROLLBACK_RECOVERY_PATTERN =
  /^\s*(?:<rollback-recovery\b[^>]*>[\s\S]*<\/rollback-recovery>|\[System notice: Restored to checkpoint [^\]]+\][\s\S]*)\s*$/;

/**
 * Recognizes synthetic verify-first recovery turns injected by magpie after a Tier-4 rollback so the UI
 * hides the system prompt wrapper beneath `RollbackDivider` instead of rendering a fake user bubble.
 */
export function isRollbackRecoveryMessage(text: string | null | undefined): boolean {
  return Boolean(text && ROLLBACK_RECOVERY_PATTERN.test(text));
}

/**
 * Recognizes Tier-4 generational rollback notifications from pigeon/magpie and extracts the optional
 * ISO-8601 checkpoint timestamp so `RollbackDivider` can render the user's local `HH:MM`.
 */
export function parseRollbackMessage(message: string | null | undefined): { matched: true; takenAt: string | null } | null {
  if (!message) return null;
  const m = ROLLBACK_PATTERN.exec(message);
  if (!m) return null;
  return { matched: true, takenAt: m[1] ?? null };
}

/** Formats an ISO-8601 checkpoint timestamp as local `HH:MM`, or `null` if invalid/absent. */
export function formatRollbackTime(iso: string | null | undefined): string | null {
  if (!iso) return null;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return null;
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

/**
 * Compact horizontal amber divider rendered between a user prompt and a replayed reply whenever
 * a sudden host failure triggered a Tier-4 generational RAM rollback (approved Option B).
 */
export function RollbackDivider({ takenAt }: { takenAt?: string | null }) {
  const { t } = useTranslation();
  const time = formatRollbackTime(takenAt);
  const label = time
    ? t("conversation.rollback.divider", { time })
    : t("conversation.rollback.dividerNoTime");

  return (
    <View style={styles.row} testID="rollback-divider" accessibilityRole="text">
      <View style={styles.line} />
      <View style={styles.pill}>
        <Text style={styles.text}>{label}</Text>
      </View>
      <View style={styles.line} />
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  row: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    marginVertical: theme.spacing[3],
    paddingHorizontal: theme.spacing[2],
  },
  line: {
    flex: 1,
    height: 1,
    backgroundColor: theme.colors.border,
  },
  pill: {
    paddingHorizontal: theme.spacing[3],
    paddingVertical: 3,
    borderRadius: theme.borderRadius.full,
    backgroundColor: "rgba(217, 119, 6, 0.14)",
    borderWidth: 1,
    borderColor: "rgba(245, 158, 11, 0.35)",
  },
  text: {
    color: "#d97706",
    fontSize: theme.fontSize.sm,
    fontWeight: "500",
  },
}));
