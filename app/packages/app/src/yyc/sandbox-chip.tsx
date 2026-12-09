import React, { useEffect, useState } from "react";
import { Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import { useSandboxPreparing } from "@/yyc/sandbox-status";
import type { Theme } from "@/styles/theme";

const ThemedLoadingSpinner = withUnistyles(LoadingSpinner);
const mutedColorMapping = (theme: Theme) => ({ color: theme.colors.foregroundMuted });

const SLOW_AFTER_MS = 20_000;
const MIGRATING_SLOW_AFTER_MS = 10_000;

/**
 * 「正在準備工作環境…」 above the composer while the conversation's sandbox is being made (a host may be booting,
 * which takes a minute or two); after 20 s it says how long this can take (docs/paseo-ui.md). A start that waits
 * for the person's approval elsewhere says 「正在等待你的批准…」 instead, with no hint. When a live sandbox is
 * transiently paused >1s moving to a new host (`waiting: "migrating"`), reuses this exact pill with
 * 「正在切換主機…」 and disappears completely once resumed.
 */
export function SandboxPreparingChip({ serverId, agentId }: { serverId: string; agentId: string }) {
  const { t } = useTranslation();
  const preparing = useSandboxPreparing(serverId, agentId);
  const since = preparing?.since ?? null;
  const waiting = preparing?.waiting ?? null;
  const approval = waiting === "approval";
  const migrating = waiting === "migrating";
  const slowAfterMs = migrating ? MIGRATING_SLOW_AFTER_MS : SLOW_AFTER_MS;
  const [slow, setSlow] = useState(false);

  useEffect(() => {
    if (since === null) {
      setSlow(false);
      return;
    }
    const remaining = slowAfterMs - (Date.now() - since);
    if (remaining <= 0) {
      setSlow(true);
      return;
    }
    const timer = setTimeout(() => setSlow(true), remaining);
    return () => clearTimeout(timer);
  }, [since, slowAfterMs]);

  if (since === null) return null;
  const label = approval
    ? t("conversation.preparing.approval")
    : migrating
      ? t("conversation.preparing.migrating")
      : t("conversation.preparing.title");
  const hint = migrating ? t("conversation.preparing.migratingSlow") : t("conversation.preparing.slow");
  return (
    <View style={styles.row} testID="sandbox-preparing" accessibilityRole="progressbar">
      <View style={styles.chip}>
        <ThemedLoadingSpinner size="small" uniProps={mutedColorMapping} />
        <Text style={styles.text}>{label}</Text>
      </View>
      {slow && !approval ? <Text style={styles.hint}>{hint}</Text> : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  row: {
    alignItems: "center",
    gap: theme.spacing[1],
    paddingBottom: theme.spacing[2],
  },
  chip: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[1],
    borderRadius: theme.borderRadius.full,
    backgroundColor: theme.colors.surface2,
  },
  text: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  hint: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
}));
