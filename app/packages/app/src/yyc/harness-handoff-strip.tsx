import { useCallback, useMemo } from "react";
import { Pressable, Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { useProvidersSnapshot } from "@/hooks/use-providers-snapshot";
import { useSessionStore } from "@/stores/session-store";
import { useToast } from "@/contexts/toast-context";
import { toErrorMessage } from "@/utils/error-messages";
import { useHarnessSwitchStore } from "@/yyc/harness-switch-store";
import {
  levelForModel,
  menuModels,
  pendingHarnessHandoff,
} from "@/yyc/model-menu-state";
import { useViewAsReadOnly } from "@/yyc/view-as";

function harnessDisplayName(
  harness: string,
  t: (key: string, opts?: Record<string, unknown>) => string,
): string {
  if (harness === "antigravity") {
    return t("conversation.model.move.harnessAntigravity", { defaultValue: "Antigravity" });
  }
  if (harness === "claude") {
    return t("conversation.model.move.harnessClaude", { defaultValue: "Claude Code" });
  }
  return harness;
}

/**
 * Option A: Undoable handoff strip docked above the composer whenever a conversation with messages
 * has a picked model on a different harness than its last admitted turn (`admittedHarness`).
 * Derived from server state so it survives reloads and multi-device switching.
 */
export function HarnessHandoffStrip({
  serverId,
  agentId,
}: {
  serverId: string;
  agentId: string;
}) {
  const { t } = useTranslation();
  const toast = useToast();
  const isViewAsReadOnly = useViewAsReadOnly();
  const agent = useSessionStore((state) => state.sessions[serverId]?.agents?.get(agentId) ?? null);
  const client = useSessionStore((state) => state.sessions[serverId]?.client ?? null);
  const move = useHarnessSwitchStore((state) => state.moves[agentId] ?? null);
  const { entries } = useProvidersSnapshot(serverId, { cwd: agent?.cwd });
  const provider = agent?.provider;
  const models = useMemo(
    () => menuModels((entries ?? []).find((entry) => entry.provider === provider)?.models),
    [entries, provider],
  );
  const hasMessages = agent?.lastUserMessageAt != null;
  const handoff = useMemo(
    () => pendingHarnessHandoff(models, agent?.admittedHarness, agent?.model, hasMessages),
    [agent?.admittedHarness, agent?.model, hasMessages, models],
  );
  const isRunning = agent?.status === "running" || agent?.turn.phase === "open";

  const handleUndo = useCallback(() => {
    if (!client || !handoff || isViewAsReadOnly) return;
    const prevId =
      move?.previousModelId &&
      models.some((m) => m.id === move.previousModelId && m.harness === handoff.fromHarness)
        ? move.previousModelId
        : models.find((m) => m.harness === handoff.fromHarness)?.id;
    if (!prevId) return;
    const target = models.find((m) => m.id === prevId);
    const level = target ? levelForModel(target, {}) : null;
    useHarnessSwitchStore.getState().clear(agentId);
    useHarnessSwitchStore
      .getState()
      .setPendingPick(agentId, { modelId: prevId, ...(level ? { level } : {}) });
    client
      .setAgentModel(agentId, prevId)
      .then(() => (level ? client.setAgentThinkingOption(agentId, level) : undefined))
      .catch((err) => {
        useHarnessSwitchStore.getState().setPendingPick(agentId, null);
        toast.error(toErrorMessage(err));
      });
  }, [agentId, client, handoff, isViewAsReadOnly, models, move?.previousModelId, toast]);

  if (!handoff) return null;

  const toName = harnessDisplayName(handoff.toHarness, t);
  const message = isRunning
    ? t("conversation.model.move.handoffAfterReply", {
        harness: toName,
        model: handoff.model.label,
        defaultValue: `After this reply: ${toName} · ${handoff.model.label} (summarises on next send)`,
      })
    : t("conversation.model.move.handoffNext", {
        harness: toName,
        model: handoff.model.label,
        defaultValue: `Next send switches to ${toName} · ${handoff.model.label} (summarises chat)`,
      });

  return (
    <View style={styles.strip} testID="yyc-harness-handoff-strip">
      <Text style={styles.text} numberOfLines={1} ellipsizeMode="tail">
        {`↻ ${message}`}
      </Text>
      {!isViewAsReadOnly ? (
        <Pressable
          onPress={handleUndo}
          accessibilityRole="button"
          testID="yyc-harness-handoff-undo"
          style={({ pressed }) => [styles.undoButton, pressed && styles.undoPressed]}
        >
          <Text style={styles.undoText}>
            {t("conversation.model.move.undo", { defaultValue: "Undo" })}
          </Text>
        </Pressable>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  strip: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[1.5],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  text: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  undoButton: {
    paddingHorizontal: theme.spacing[2],
    paddingVertical: 3,
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface2,
  },
  undoPressed: {
    opacity: 0.75,
  },
  undoText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
  },
}));
