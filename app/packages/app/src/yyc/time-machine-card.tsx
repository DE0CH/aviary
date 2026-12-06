import React, { useCallback, useEffect, useState } from "react";
import { ActivityIndicator, Pressable, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { Check, Snowflake } from "lucide-react-native";
import { useTranslation } from "react-i18next";
import { useSessionStore } from "@/stores/session-store";
import type { Theme } from "@/styles/theme";
import { api } from "@/yyc/api";
import {
  formatElapsedSeconds,
  formatRemainingDuration,
  formatThawClock,
  isTimeMachineThawing,
  shouldShowTimeMachineCard,
  thawStepIndex,
} from "@/yyc/time-machine-text";
import { useViewAsReadOnly } from "@/yyc/view-as";

const ThemedSnowflake = withUnistyles(Snowflake);
const ThemedCheck = withUnistyles(Check);
const accentColorMapping = (theme: Theme) => ({ color: theme.colors.scheduleAccent });
const checkColorMapping = (theme: Theme) => ({ color: theme.colors.accentForeground });

const FROZEN_TICK_MS = 30_000;
const THAW_TICK_MS = 1_000;

/**
 * Option A: State card above the composer with a 3-step thaw rail (`Host -> Restore -> Ready`)
 * and live elapsed timer, driven by real server thaw phase so thawing never stays stuck showing "Wake now".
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
  const [localWakingSince, setLocalWakingSince] = useState<Date | null>(null);
  const [wakeError, setWakeError] = useState(false);

  const serverThawing = isTimeMachineThawing(frozen);
  const thawing = serverThawing || localWakingSince !== null;
  const visible = shouldShowTimeMachineCard(frozen, isRunning) || (frozen !== null && thawing);

  useEffect(() => {
    if (!visible) {
      setLocalWakingSince(null);
      setWakeError(false);
      return;
    }
    if (serverThawing && localWakingSince !== null) {
      setLocalWakingSince(null);
    }
    setNow(new Date());
    const timer = setInterval(() => setNow(new Date()), thawing ? THAW_TICK_MS : FROZEN_TICK_MS);
    return () => clearInterval(timer);
  }, [localWakingSince, serverThawing, thawing, visible]);

  const handleWake = useCallback(async () => {
    if (thawing || isViewAsReadOnly) return;
    setLocalWakingSince(new Date());
    setWakeError(false);
    try {
      await api(`/api/jarvis/sessions/${encodeURIComponent(agentId)}/wake`, {
        method: "POST",
      });
    } catch {
      setLocalWakingSince(null);
      setWakeError(true);
    }
  }, [agentId, isViewAsReadOnly, thawing]);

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

  const wakingSince = frozen.wakingSince ?? localWakingSince ?? now;
  const activeStep = thawStepIndex(frozen.phase);
  const steps = [
    t("conversation.timeMachine.stepHost", { defaultValue: "Host" }),
    t("conversation.timeMachine.stepRestore", { defaultValue: "Restore" }),
    t("conversation.timeMachine.stepReady", { defaultValue: "Ready" }),
  ];

  return (
    <View style={styles.wrap} testID="time-machine-card">
      <View style={[styles.card, thawing && styles.cardThawing]}>
        <View style={styles.row}>
          <View style={[styles.iconWrap, thawing && styles.iconWrapThawing]}>
            {thawing ? (
              <ActivityIndicator size="small" />
            ) : (
              <ThemedSnowflake size={16} strokeWidth={2} uniProps={accentColorMapping} />
            )}
          </View>
          <View style={styles.body}>
            <Text style={styles.title} testID="time-machine-title">
              {thawing
                ? t("conversation.timeMachine.thawingTitle", { defaultValue: "Thawing from Time Machine…" })
                : t("conversation.timeMachine.title")}
            </Text>
            {frozen.detail ? <Text style={styles.detail}>{frozen.detail}</Text> : null}
            {!thawing && thawLine ? <Text style={styles.detail}>{thawLine}</Text> : null}
            {!thawing ? <Text style={styles.meta}>{t("conversation.timeMachine.meta")}</Text> : null}
            {wakeError ? <Text style={styles.error}>{t("conversation.timeMachine.wakeFailed")}</Text> : null}
          </View>
          {thawing ? (
            <View style={styles.elapsedPill} testID="time-machine-elapsed">
              <Text style={styles.elapsedText}>{formatElapsedSeconds(wakingSince, now)}</Text>
            </View>
          ) : !isViewAsReadOnly ? (
            <Pressable
              onPress={handleWake}
              accessibilityRole="button"
              testID="time-machine-wake"
              style={({ pressed }) => [styles.button, pressed && styles.buttonPressed]}
            >
              <Text style={styles.buttonText}>{t("conversation.timeMachine.wakeNow")}</Text>
            </Pressable>
          ) : null}
        </View>

        {thawing ? (
          <View style={styles.rail} testID="time-machine-thaw-rail">
            {steps.map((label, idx) => {
              const done = idx < activeStep;
              const current = idx === activeStep;
              return (
                <React.Fragment key={label}>
                  {idx > 0 ? <View style={[styles.railLine, idx <= activeStep && styles.railLineDone]} /> : null}
                  <View style={styles.step} testID={`time-machine-step-${idx}`}>
                    <View
                      style={[
                        styles.stepDot,
                        done && styles.stepDotDone,
                        current && styles.stepDotActive,
                      ]}
                    >
                      {done ? <ThemedCheck size={10} strokeWidth={3} uniProps={checkColorMapping} /> : null}
                    </View>
                    <Text
                      style={[
                        styles.stepLabel,
                        (done || current) && styles.stepLabelActive,
                      ]}
                      numberOfLines={1}
                    >
                      {label}
                    </Text>
                  </View>
                </React.Fragment>
              );
            })}
          </View>
        ) : null}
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
    gap: theme.spacing[2],
  },
  cardThawing: {
    borderColor: theme.colors.accent,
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
  iconWrapThawing: {
    backgroundColor: theme.colors.surface2,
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
  elapsedPill: {
    paddingHorizontal: theme.spacing[2],
    paddingVertical: 3,
    borderRadius: theme.borderRadius.md,
    backgroundColor: theme.colors.surface2,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  elapsedText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: "600",
    fontVariant: ["tabular-nums"],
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
  buttonText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: "600",
  },
  rail: {
    flexDirection: "row",
    alignItems: "center",
    paddingTop: theme.spacing[1],
    borderTopWidth: 1,
    borderTopColor: theme.colors.border,
  },
  step: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1.5],
  },
  stepDot: {
    width: 14,
    height: 14,
    borderRadius: theme.borderRadius.full,
    borderWidth: 1.5,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
    alignItems: "center",
    justifyContent: "center",
  },
  stepDotDone: {
    borderColor: theme.colors.accent,
    backgroundColor: theme.colors.accent,
  },
  stepDotActive: {
    borderColor: theme.colors.accent,
    borderWidth: 3,
  },
  stepLabel: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  stepLabelActive: {
    color: theme.colors.foreground,
    fontWeight: "600",
  },
  railLine: {
    flex: 1,
    height: 1.5,
    marginHorizontal: theme.spacing[2],
    backgroundColor: theme.colors.border,
  },
  railLineDone: {
    backgroundColor: theme.colors.accent,
  },
}));
