import React from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";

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
