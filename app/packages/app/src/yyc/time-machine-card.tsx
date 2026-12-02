import React, { useCallback, useEffect, useState } from "react";
import { Pressable, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { Snowflake } from "lucide-react-native";
import { useTranslation } from "react-i18next";
import { useSessionStore } from "@/stores/session-store";
import type { Theme } from "@/styles/theme";
import { api } from "@/yyc/api";
import {
  formatRemainingDuration,
  formatThawClock,
  shouldShowTimeMachineCard,
} from "@/yyc/time-machine-text";
import { useViewAsReadOnly } from "@/yyc/view-as";

const ThemedSnowflake = withUnistyles(Snowflake);
const accentColorMapping = (theme: Theme) => ({ color: theme.colors.scheduleAccent });

const TICK_MS = 30_000;

/**
 * Option B: Inline Time Machine card above the composer when a conversation's sandbox is
 * explicitly waiting in Time Machine (active turn, timed wait, or CI condition wait).
 * Quiet idle auto-freeze renders no card here (sidebar snowflake + composer placeholder only).
 */
export function TimeMachineCard({ serverId, agentId }: { serverId: string; agentId: string }) {
  const { t, i18n } = useTranslation();
  const frozen = useSessionStore((state) => state.sessions[serverId]?.agents.get(agentId)?.frozen) ?? null;
  const isRunning = useSessionStore((state) => {
    const agent = state.sessions[serverId]?.agents.get(agentId);
    return agent?.status === "running" || agent?.turn.phase === "open";
  });
  const isViewAsReadOnly = useViewAsReadOnly();
  const [now, setNow] = useState(() => new Date());
  const [waking, setWaking] = useState(false);
  const [wakeError, setWakeError] = useState(false);

  const visible = shouldShowTimeMachineCard(frozen, isRunning);

  useEffect(() => {
    if (!visible) {
      setWaking(false);
      setWakeError(false);
      return;
    }
    setNow(new Date());
    const timer = setInterval(() => setNow(new Date()), TICK_MS);
    return () => clearInterval(timer);
  }, [visible]);

  const handleWake = useCallback(async () => {
    if (waking || isViewAsReadOnly) return;
    setWaking(true);
    setWakeError(false);
    try {
      await api(`/api/jarvis/sessions/${encodeURIComponent(agentId)}/wake`, {
        method: "POST",
      });
    } catch {
      setWaking(false);
      setWakeError(true);
    }
  }, [agentId, isViewAsReadOnly, waking]);

  if (!visible || !frozen) return null;

  const language = i18n.language || "en";
  const remaining = frozen.until ? formatRemainingDuration(frozen.until, language, now) : null;
  const thawLine =
    frozen.until && remaining
      ? t("conversation.timeMachine.thawsAt", {
          time: formatThawClock(frozen.until, language, now),
          remaining,
        })
      : null;

  return (
    <View style={styles.wrap} testID="time-machine-card">
      <View style={styles.card}>
        <View style={styles.row}>
          <View style={styles.iconWrap}>
            <ThemedSnowflake size={16} strokeWidth={2} uniProps={accentColorMapping} />
          </View>
          <View style={styles.body}>
            <Text style={styles.title}>{t("conversation.timeMachine.title")}</Text>
            {frozen.detail ? <Text style={styles.detail}>{frozen.detail}</Text> : null}
            {thawLine ? <Text style={styles.detail}>{thawLine}</Text> : null}
            <Text style={styles.meta}>{t("conversation.timeMachine.meta")}</Text>
            {wakeError ? <Text style={styles.error}>{t("conversation.timeMachine.wakeFailed")}</Text> : null}
          </View>
          {!isViewAsReadOnly ? (
            <Pressable
              onPress={handleWake}
              disabled={waking}
              accessibilityRole="button"
              testID="time-machine-wake"
              style={({ pressed }) => [
                styles.button,
                waking && styles.buttonDisabled,
                pressed && !waking && styles.buttonPressed,
              ]}
            >
              <Text style={styles.buttonText}>
                {waking ? t("conversation.timeMachine.waking") : t("conversation.timeMachine.wakeNow")}
              </Text>
            </Pressable>
          ) : null}
        </View>
      </View>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  wrap: {
    paddingHorizontal: theme.spacing[3],
    paddingBottom: theme.spacing[2],
  },
  card: {
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
  },
  row: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  iconWrap: {
    width: 28,
    height: 28,
    borderRadius: theme.borderRadius.full,
    backgroundColor: theme.colors.surface2,
    alignItems: "center",
    justifyContent: "center",
  },
  body: {
    flex: 1,
    minWidth: 0,
    gap: 2,
  },
  title: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: "600",
  },
  detail: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  meta: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  error: {
    color: theme.colors.destructive,
    fontSize: theme.fontSize.sm,
    marginTop: 2,
  },
  button: {
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[1.5],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface2,
  },
  buttonPressed: {
    opacity: 0.8,
  },
  buttonDisabled: {
    opacity: 0.6,
  },
  buttonText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: "600",
  },
}));
