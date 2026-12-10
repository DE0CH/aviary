import React from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";

const OOM_PATTERNS: readonly RegExp[] = [
  /\brun\.oom\b/i,
  /out of memory\s*[—-]\s*sandbox restarted cleanly/i,
  /ran out of the computer's memory/i,
  /記憶體不足\s*[—-]\s*沙盒已自動重新啟動/,
  /用盡了電腦的記憶體/,
];

/** Recognizes Tier-2 sandbox OOM auto-restart error notifications from pigeon/magpie. */
export function isOomRestartMessage(message: string | null | undefined): boolean {
  if (!message) return false;
  return OOM_PATTERNS.some((re) => re.test(message));
}

/**
 * Approved Option 1A: Subtle centered hairline divider with amber dot rendered inline in the
 * conversation timeline when a Tier-2 OOM automatically recycles the sandbox cleanly.
 * Deliberately carries no manual restart button (API-only).
 */
export function OomRestartDivider() {
  const { t } = useTranslation();
  const label = t("conversation.oom.divider", {
    defaultValue: "Out of memory — sandbox restarted cleanly · Workspace & history intact",
  });

  return (
    <View style={styles.row} testID="oom-restart-divider" accessibilityRole="text">
      <View style={styles.line} />
      <View style={styles.pill}>
        <View style={styles.dot} />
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
    flexDirection: "row",
    alignItems: "center",
    gap: 6,
    paddingHorizontal: theme.spacing[3],
    paddingVertical: 3,
    borderRadius: theme.borderRadius.full,
    backgroundColor: "rgba(217, 119, 6, 0.12)",
    borderWidth: 1,
    borderColor: "rgba(245, 158, 11, 0.32)",
  },
  dot: {
    width: 6,
    height: 6,
    borderRadius: 3,
    backgroundColor: "#d97706",
  },
  text: {
    color: "#d97706",
    fontSize: theme.fontSize.sm,
    fontWeight: "500",
  },
}));
