import { useCallback, useEffect, useMemo, useState } from "react";
import { Platform, Pressable, Text, useWindowDimensions, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { ChevronDown, Info } from "lucide-react-native";
import {
  isNativeModelMenuSupported,
  NativeModelMenuButton,
  type NativeModelMenuConfig,
  type NativeModelMenuSelectPayload,
} from "@getpaseo/chat-scroll-view";
import type { DraftAgentControlsProps } from "@/composer/agent-controls";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { isWeb } from "@/constants/platform";
import { useToast } from "@/contexts/toast-context";
import { useProvidersSnapshot } from "@/hooks/use-providers-snapshot";
import { useSessionStore } from "@/stores/session-store";
import type { Theme } from "@/styles/theme";
import { densityIconProps } from "@/styles/density";
import { touchSize } from "@/components/ui/control-geometry";
import { toErrorMessage } from "@/utils/error-messages";
import { useAccountsStore, visiblePersonalAccountForHarness } from "@/yyc/accounts-store";
import { useHarnessSwitchStore } from "@/yyc/harness-switch-store";
import { useModelPickAvailable, useRetiredModels } from "@/yyc/me";
import { useModelMenuStatusStore } from "@/yyc/model-menu-status-store";
import {
  formatUnavailableModelLabel,
  groupModelsByHarness,
  harnessBadge,
  levelForModel,
  menuDefaults,
  menuModels,
  menuState,
  menuWidth,
  movesHarnessFrom,
  pickSettled,
  rememberLevel,
  runningModel,
  shownChoice,
  type LevelsByModel,
  type MenuModel,
  type PendingPick,
} from "@/yyc/model-menu-state";
import { LevelLabelProbe, ThinkingLevels } from "@/yyc/model-menu-levels";

const ThemedInfo = withUnistyles(Info);
const ThemedChevron = withUnistyles(ChevronDown);
const mutedColor = (theme: { colors: { foregroundMuted: string } }) => ({ color: theme.colors.foregroundMuted });
const dangerColor = (theme: { colors: { statusDanger: string } }) => ({ color: theme.colors.statusDanger });
const mutedSmGlyph = densityIconProps("sm", mutedColor as (theme: Theme) => { color: string });
const dangerSmGlyph = densityIconProps("sm", dangerColor as (theme: Theme) => { color: string });

export type AuthSource = "org" | "personal";

interface Choice {
  models: MenuModel[];
  modelId: string | null | undefined;
  authSource: AuthSource;
  level: string | null | undefined;
  selectModel: (modelId: string, authSource?: AuthSource) => void;
  selectLevel: (level: string) => void;
  /** The running reply's model, when a model picked during the reply waits for the next one. */
  running?: MenuModel | null;
  /** Server-reported harness of the conversation's last admitted turn (null for drafts). */
  admittedHarness?: string | null;
  /** Whether the conversation already has user messages (a cross-harness switch will summarise). */
  hasMessages?: boolean;
  /** Commit a cross-harness switch after confirmation. */
  confirmHarnessSwitch?: (modelId: string, authSource?: AuthSource) => void;
}

/** Whether a model in a harness can be run via that harness's personal BYOA OAuth subscription. */
export function supportsPersonalOAuth(entry: MenuModel): boolean {
  const id = entry.id.toLowerCase();
  if (entry.harness === "antigravity") {
    // Native Google / Gemini models support personal Google OAuth; third-party gateway models (e.g. deepseek/*, glm/*) do not.
    return !id.includes("/") || id.startsWith("google/") || id.startsWith("gemini");
  }
  if (entry.harness === "claude") {
    return !id.includes("/") || id.startsWith("anthropic/") || id.startsWith("claude");
  }
  return false;
}

const LEVELS_KEY = "yyc.levels-by-model";
let levelsByModel: LevelsByModel | null = null;
function rememberedLevels(): LevelsByModel {
  if (levelsByModel) return levelsByModel;
  let stored: unknown = null;
  try {
    stored = JSON.parse(globalThis.localStorage?.getItem(LEVELS_KEY) ?? "null");
  } catch {
    stored = null;
  }
  const levels: Record<string, string> = {};
  if (stored && typeof stored === "object") {
    for (const [id, level] of Object.entries(stored)) if (typeof level === "string") levels[id] = level;
  }
  levelsByModel = levels;
  return levels;
}
function rememberPickedLevel(modelId: string | null | undefined, level: string): void {
  if (!modelId) return;
  levelsByModel = rememberLevel(rememberedLevels(), modelId, level);
  try {
    globalThis.localStorage?.setItem(LEVELS_KEY, JSON.stringify(levelsByModel));
  } catch {
    // no storage (private mode, native): remembered for this visit only
  }
}

const PICK_SHOWN_MS = 10_000;
const startedDrafts = new Set<string>();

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

function useDraftChoice(agentId: string, draft: DraftAgentControlsProps): Choice {
  const models = useMemo(() => menuModels(draft.models), [draft.models]);
  const { onSelectModel, onSelectThinkingOption, selectedModel, selectedThinkingOptionId } = draft;
  useEffect(() => {
    if (models.length === 0 || startedDrafts.has(agentId)) return;
    startedDrafts.add(agentId);
    const start = menuDefaults(models);
    if (start.modelId && start.modelId !== selectedModel) onSelectModel(start.modelId);
    if (start.level && start.level !== selectedThinkingOptionId) onSelectThinkingOption(start.level);
  }, [agentId, models, onSelectModel, onSelectThinkingOption, selectedModel, selectedThinkingOptionId]);
  const [draftAuthSource, setDraftAuthSource] = useState<AuthSource>("org");
  const selectModel = useCallback(
    (modelId: string, authSource: AuthSource = "org") => {
      setDraftAuthSource(authSource);
      onSelectModel(modelId);
      const model = models.find((entry) => entry.id === modelId);
      const level = model ? levelForModel(model, rememberedLevels()) : null;
      if (level) onSelectThinkingOption(level);
    },
    [models, onSelectModel, onSelectThinkingOption],
  );
  const selectLevel = useCallback(
    (level: string) => {
      rememberPickedLevel(menuState(models, selectedModel, null).model?.id, level);
      onSelectThinkingOption(level);
    },
    [models, onSelectThinkingOption, selectedModel],
  );
  return {
    models,
    modelId: selectedModel,
    authSource: draftAuthSource,
    level: selectedThinkingOptionId,
    selectModel,
    selectLevel,
  };
}

function useConversationChoice(serverId: string, agentId: string): Choice {
  const toast = useToast();
  const agent = useSessionStore((state) => state.sessions[serverId]?.agents?.get(agentId) ?? null);
  const client = useSessionStore((state) => state.sessions[serverId]?.client ?? null);
  const { entries } = useProvidersSnapshot(serverId, { cwd: agent?.cwd });
  const provider = agent?.provider;
  const models = useMemo(
    () => menuModels((entries ?? []).find((entry) => entry.provider === provider)?.models),
    [entries, provider],
  );
  const server = useMemo(
    () => ({ modelId: agent?.model, level: agent?.thinkingOptionId }),
    [agent?.model, agent?.thinkingOptionId],
  );
  const pending = useHarnessSwitchStore((state) => state.pendingPicks[agentId] ?? null);
  const setPending = useCallback(
    (next: PendingPick | null | ((before: PendingPick | null) => PendingPick | null)) => {
      const current = useHarnessSwitchStore.getState().pendingPicks[agentId] ?? null;
      const resolved = typeof next === "function" ? next(current) : next;
      useHarnessSwitchStore.getState().setPendingPick(agentId, resolved);
    },
    [agentId],
  );
  useEffect(() => {
    if (!pending) return undefined;
    if (pickSettled(server, pending)) {
      setPending(null);
      return undefined;
    }
    const timer = setTimeout(() => setPending(null), PICK_SHOWN_MS);
    return () => clearTimeout(timer);
  }, [pending, server, setPending]);
  const refused = useCallback(
    (error: unknown) => {
      setPending(null);
      useHarnessSwitchStore.getState().clear(agentId);
      toast.error(toErrorMessage(error));
    },
    [agentId, setPending, toast],
  );
  const shown = shownChoice(server, pending);
  const hasMessages = agent?.lastUserMessageAt != null;
  const admittedHarness =
    agent?.admittedHarness ?? menuState(models, agent?.runtimeInfo?.model ?? server.modelId, null).model?.harness ?? null;
  const isRunning = agent?.status === "running" || agent?.turn.phase === "open";

  const [pendingAuthSource, setPendingAuthSource] = useState<AuthSource | null>(null);
  const serverAuthSource: AuthSource = agent?.authSource === "personal" ? "personal" : "org";
  useEffect(() => {
    if (pendingAuthSource && pendingAuthSource === serverAuthSource) {
      setPendingAuthSource(null);
    }
  }, [pendingAuthSource, serverAuthSource]);
  const activeAuthSource: AuthSource = pendingAuthSource ?? serverAuthSource;

  const commitModel = useCallback(
    (modelId: string, isCrossHarness: boolean, authSource: AuthSource = "org") => {
      if (!client) return;
      const model = models.find((entry) => entry.id === modelId);
      const level = model ? levelForModel(model, rememberedLevels()) : null;
      const prevModelId = menuState(models, shown.modelId, null).model?.id;
      if (isCrossHarness) {
        useHarnessSwitchStore.getState().recordMove(agentId, {
          runningNow: isRunning,
          previousModelId: prevModelId,
        });
      } else {
        // Switching back to the admitted harness clears any pending carry-over cleanly.
        useHarnessSwitchStore.getState().clear(agentId);
      }
      setPending({ modelId, ...(level ? { level } : {}) });
      setPendingAuthSource(authSource);
      client
        .setAgentModel(agentId, modelId, authSource)
        .then(() => (level ? client.setAgentThinkingOption(agentId, level) : undefined))
        .catch((err) => {
          setPendingAuthSource(null);
          refused(err);
        });
    },
    [agentId, client, isRunning, models, refused, setPending, shown.modelId],
  );

  const selectModel = useCallback(
    (modelId: string, authSource: AuthSource = "org") => {
      commitModel(modelId, false, authSource);
    },
    [commitModel],
  );
  const confirmHarnessSwitch = useCallback(
    (modelId: string, authSource: AuthSource = "org") => {
      commitModel(modelId, true, authSource);
    },
    [commitModel],
  );
  const selectLevel = useCallback(
    (level: string) => {
      if (!client) return;
      rememberPickedLevel(menuState(models, shown.modelId, null).model?.id, level);
      setPending((before) => ({ ...before, level }));
      client.setAgentThinkingOption(agentId, level).catch(refused);
    },
    [agentId, client, models, refused, setPending, shown.modelId],
  );
  const running = runningModel(models, agent?.status === "running", agent?.runtimeInfo?.model, shown.modelId);
  return {
    models,
    modelId: shown.modelId,
    authSource: activeAuthSource,
    level: shown.level,
    selectModel,
    selectLevel,
    running,
    admittedHarness,
    hasMessages,
    confirmHarnessSwitch,
  };
}

function DraftModelMenu({ agentId, draft }: { agentId: string; draft: DraftAgentControlsProps }) {
  return <ModelMenu choice={useDraftChoice(agentId, draft)} />;
}

function ConversationModelMenu({ serverId, agentId }: { serverId: string; agentId: string }) {
  return <ModelMenu agentId={agentId} choice={useConversationChoice(serverId, agentId)} />;
}

export function YycModelMenu(props: { serverId: string; agentId: string; draft: DraftAgentControlsProps | undefined }) {
  if (props.draft) return <DraftModelMenu agentId={props.agentId} draft={props.draft} />;
  return <ConversationModelMenu serverId={props.serverId} agentId={props.agentId} />;
}

function ModelMenu({ agentId, choice }: { agentId?: string; choice: Choice }) {
  const { t } = useTranslation();
  const canPick = useModelPickAvailable();
  const retiredModels = useRetiredModels();
  const accounts = useAccountsStore((s) => s.accounts);
  const ensureAccountsLoaded = useAccountsStore((s) => s.ensureLoaded);
  const { width: windowWidth } = useWindowDimensions();
  const state = menuState(choice.models, choice.modelId, choice.level);
  const groups = useMemo(() => groupModelsByHarness(state.models), [state.models]);
  const multiHarness = groups.length > 1;
  const levelLabel = useCallback((level: string) => t(`conversation.model.level.${level}`, { defaultValue: level }), [t]);
  const [labelWidth, setLabelWidth] = useState<number | null>(null);
  const rowKey = state.row.join(" ");
  const rowLabels = useMemo(() => (rowKey ? rowKey.split(" ").map(levelLabel) : []), [rowKey, levelLabel]);
  const [open, setOpen] = useState(false);
  // In-popover confirmation state for web/Android (iOS uses native UIAlertController inside NativeModelMenuButton).
  const [confirmTarget, setConfirmTarget] = useState<{ entry: MenuModel; authSource: AuthSource } | null>(null);

  useEffect(() => {
    if (canPick) ensureAccountsLoaded();
  }, [canPick, ensureAccountsLoaded]);

  const unavailableId = state.unavailableModelId;
  const unavailableLabel = unavailableId ? formatUnavailableModelLabel(unavailableId, retiredModels) : null;
  const unavailableMessage = unavailableId
    ? (retiredModels[unavailableId]?.message?.trim() ||
        t("conversation.model.unavailable", { model: unavailableLabel ?? unavailableId }))
    : null;

  useEffect(() => {
    if (!agentId) return;
    useModelMenuStatusStore.getState().setStatus(
      agentId,
      canPick && unavailableId && unavailableMessage
        ? { modelId: unavailableId, message: unavailableMessage, menuOpen: open }
        : null,
    );
  }, [agentId, canPick, open, unavailableId, unavailableMessage]);

  useEffect(() => {
    if (!agentId) return undefined;
    return () => {
      useModelMenuStatusStore.getState().setStatus(agentId, null);
    };
  }, [agentId]);

  const handleOpenChange = useCallback((next: boolean) => {
    setOpen(next);
    if (!next) setConfirmTarget(null);
  }, []);

  const handlePickModel = useCallback(
    (entry: MenuModel, authSource: AuthSource = "org") => {
      if (
        choice.hasMessages &&
        choice.confirmHarnessSwitch &&
        movesHarnessFrom(choice.models, choice.admittedHarness, choice.modelId, entry.id)
      ) {
        setConfirmTarget({ entry, authSource });
        return;
      }
      setConfirmTarget(null);
      choice.selectModel(entry.id, authSource);
    },
    [choice],
  );

  const handleConfirmSwitch = useCallback(() => {
    if (!confirmTarget || !choice.confirmHarnessSwitch) return;
    const { entry, authSource } = confirmTarget;
    setConfirmTarget(null);
    setOpen(false);
    choice.confirmHarnessSwitch(entry.id, authSource);
  }, [choice, confirmTarget]);

  const handleCancelConfirm = useCallback(() => {
    setConfirmTarget(null);
  }, []);

  const handleNativeSelectModel = useCallback(
    (payload: NativeModelMenuSelectPayload) => {
      if (payload.confirmedCrossHarness && choice.confirmHarnessSwitch) {
        choice.confirmHarnessSwitch(payload.modelId, payload.authSource);
      } else {
        choice.selectModel(payload.modelId, payload.authSource);
      }
    },
    [choice],
  );

  const activeAuthSource = choice.authSource;
  const model = state.model;
  const baselineHarness = choice.admittedHarness ?? model?.harness ?? "";

  const nativeConfig = useMemo<NativeModelMenuConfig>(() => {
    const offeredLevels = new Set(model?.levels ?? []);
    return {
      thinkingTitle: t("conversation.model.thinking"),
      thinkingLevels: state.row.map((lvl) => ({
        id: lvl,
        label: levelLabel(lvl),
        selected: state.level === lvl,
        enabled: offeredLevels.has(lvl),
      })),
      sections: groups.map((group) => {
        const personalAccount = visiblePersonalAccountForHarness(accounts, group.harness);
        const isOtherHarness = Boolean(
          multiHarness && choice.hasMessages && baselineHarness && group.harness !== baselineHarness,
        );
        const items: NativeModelMenuConfig["sections"][number]["items"] = [];
        for (const entry of group.models) {
          const requiresConfirm = Boolean(
            choice.hasMessages &&
              choice.confirmHarnessSwitch &&
              movesHarnessFrom(choice.models, choice.admittedHarness, choice.modelId, entry.id),
          );
          const confirmMeta = requiresConfirm
            ? {
                confirmTitle: t("conversation.model.move.routeTitle", {
                  model: entry.label,
                  harness: harnessDisplayName(entry.harness, t),
                  defaultValue: `Switch to ${entry.label} (${harnessDisplayName(entry.harness, t)})?`,
                }),
                confirmMessage: t("conversation.model.move.message"),
                confirmButtonLabel: t("conversation.model.move.continue", { defaultValue: "Switch on next send" }),
                cancelButtonLabel: t("common.actions.cancel"),
              }
            : {};
          // Option B STRICT: default org API row is completely quiet (no "API" or "Org API" badge/subtitle).
          items.push({
            id: entry.id,
            label: isOtherHarness ? `${entry.label}  ↻` : entry.label,
            authSource: "org",
            selected: model !== null && entry.id === model.id && activeAuthSource === "org",
            requiresConfirm,
            ...confirmMeta,
          });
          // Personal BYOA row: rendered ONLY when connected AND showInModelSelector is ON.
          if (personalAccount && supportsPersonalOAuth(entry)) {
            items.push({
              id: entry.id,
              label: isOtherHarness ? `${entry.label}  ↻` : entry.label,
              authSource: "personal",
              selected: model !== null && entry.id === model.id && activeAuthSource === "personal",
              email: personalAccount.email || undefined,
              requiresConfirm,
              ...confirmMeta,
            });
          }
        }
        return {
          harness: group.harness,
          title: harnessDisplayName(group.harness, t).toUpperCase(),
          items,
        };
      }),
    };
  }, [
    accounts,
    activeAuthSource,
    baselineHarness,
    choice.admittedHarness,
    choice.confirmHarnessSwitch,
    choice.hasMessages,
    choice.modelId,
    choice.models,
    groups,
    levelLabel,
    model,
    multiHarness,
    state.level,
    state.row,
    t,
  ]);

  if (!state.model && !unavailableId) return null;
  const displayLabel = model ? model.label : (unavailableLabel ?? unavailableId ?? "");
  if (!canPick) {
    return (
      <View style={styles.trigger} testID="yyc-model-label">
        <Text style={styles.label} numberOfLines={1}>
          {displayLabel}
        </Text>
      </View>
    );
  }
  const running = choice.running ?? null;
  const picked = model && state.level ? `${displayLabel} · ${levelLabel(state.level)}` : displayLabel;
  const summary = running ? t("conversation.model.runningThenPicked", { running: running.label, picked }) : picked;
  // Highlight the trigger in danger red while closed so staff see where to click; calm back to muted once expanded.
  const showUnavailableTrigger = unavailableId !== null && !open;

  const triggerPillContents = (
    <>
      {running ? (
        <Text style={styles.running} numberOfLines={1} testID="yyc-model-running">
          {`${running.label} →`}
        </Text>
      ) : null}
      <Text style={showUnavailableTrigger ? styles.labelUnavailable : styles.label} numberOfLines={1}>
        {displayLabel}
      </Text>
      {multiHarness && model ? (
        <View
          style={[
            styles.harnessBadge,
            model.harness === "claude" ? styles.harnessBadgeCc : styles.harnessBadgeAg,
          ]}
          testID="yyc-model-harness-badge"
        >
          <Text style={styles.harnessBadgeText}>{harnessBadge(model.harness)}</Text>
        </View>
      ) : null}
      {model && activeAuthSource === "personal" ? (
        <View style={styles.personalBadge} testID="yyc-model-personal-badge">
          <Text style={styles.personalBadgeText}>Personal</Text>
        </View>
      ) : null}
      {model && state.level ? (
        <Text style={styles.level} numberOfLines={1}>
          {`· ${levelLabel(state.level)}`}
        </Text>
      ) : null}
      <ThemedChevron uniProps={showUnavailableTrigger ? dangerSmGlyph : mutedSmGlyph} />
    </>
  );

  // Stage 1 Native iOS UIKit: UIButton.showsMenuAsPrimaryAction = true keeps the keyboard open
  // and presents the native iOS 17+ .small .palette thinking row + Option B STRICT sections.
  if (Platform.OS === "ios" && isNativeModelMenuSupported()) {
    return (
      <NativeModelMenuButton
        config={nativeConfig}
        accessibilityLabel={t("conversation.model.menuLabel", { model: summary })}
        testID="yyc-model-menu"
        style={styles.trigger}
        onSelectModel={handleNativeSelectModel}
        onSelectThinkingLevel={choice.selectLevel}
      >
        {triggerPillContents}
      </NativeModelMenuButton>
    );
  }

  return (
    <DropdownMenu open={open} onOpenChange={handleOpenChange}>
      <DropdownMenuTrigger
        testID="yyc-model-menu"
        style={styles.trigger}
        accessibilityRole="button"
        accessibilityLabel={t("conversation.model.menuLabel", { model: summary })}
      >
        {triggerPillContents}
      </DropdownMenuTrigger>
      {rowLabels.length > 0 ? <LevelLabelProbe labels={rowLabels} onWidest={setLabelWidth} /> : null}
      <DropdownMenuContent
        side="top"
        align="start"
        width={menuWidth(labelWidth, state.row.length, windowWidth)}
        sheetTitle={t("conversation.model.title")}
      >
        {confirmTarget ? (
          <View style={styles.confirmBox} testID="yyc-harness-switch-inline">
            <View style={styles.confirmRoute}>
              <View style={styles.routePill}>
                <Text style={styles.routePillText}>{harnessDisplayName(baselineHarness, t)}</Text>
              </View>
              <Text style={styles.routeArrow}>→</Text>
              <View style={[styles.routePill, styles.routePillTarget]}>
                <Text style={styles.routePillText}>{harnessDisplayName(confirmTarget.entry.harness, t)}</Text>
              </View>
            </View>
            <Text style={styles.confirmTitle}>
              {t("conversation.model.move.routeTitle", {
                model: confirmTarget.entry.label,
                harness: harnessDisplayName(confirmTarget.entry.harness, t),
                defaultValue: `Switch to ${confirmTarget.entry.label} (${harnessDisplayName(confirmTarget.entry.harness, t)})?`,
              })}
            </Text>
            <Text style={styles.confirmMessage}>{t("conversation.model.move.message")}</Text>
            <View style={styles.confirmActions}>
              <Pressable
                onPress={handleCancelConfirm}
                accessibilityRole="button"
                testID="yyc-harness-switch-cancel"
                style={({ pressed }) => [styles.confirmBtn, styles.confirmBtnSecondary, pressed && styles.btnPressed]}
              >
                <Text style={styles.confirmBtnText}>{t("common.actions.cancel")}</Text>
              </Pressable>
              <Pressable
                onPress={handleConfirmSwitch}
                accessibilityRole="button"
                testID="yyc-harness-switch-continue"
                style={({ pressed }) => [styles.confirmBtn, styles.confirmBtnPrimary, pressed && styles.btnPressed]}
              >
                <Text style={styles.confirmBtnPrimaryText}>
                  {t("conversation.model.move.continue", { defaultValue: "Switch on next send" })}
                </Text>
              </Pressable>
            </View>
          </View>
        ) : (
          <>
            {!multiHarness ? (
              <View style={styles.heading}>
                <Text style={styles.headingText}>{t("conversation.model.title")}</Text>
                <Tooltip delayDuration={150} enabledOnDesktop enabledOnMobile>
                  <TooltipTrigger
                    accessibilityRole="button"
                    accessibilityLabel={t("conversation.model.infoLabel")}
                    hitSlop={isWeb ? undefined : 8}
                    style={styles.info}
                  >
                    <ThemedInfo uniProps={mutedSmGlyph} />
                  </TooltipTrigger>
                  <TooltipContent side="top">
                    <Text style={styles.tooltipText}>{t("conversation.model.info")}</Text>
                  </TooltipContent>
                </Tooltip>
              </View>
            ) : null}

            {groups.map((group, groupIndex) => {
              const isOtherHarness = Boolean(
                multiHarness && choice.hasMessages && baselineHarness && group.harness !== baselineHarness,
              );
              const personalAccount = visiblePersonalAccountForHarness(accounts, group.harness);
              return (
                <View key={group.harness}>
                  {groupIndex > 0 ? <DropdownMenuSeparator /> : null}
                  {multiHarness ? (
                    <View style={styles.sectionHeader}>
                      <Text style={styles.sectionTitle}>
                        {harnessDisplayName(group.harness, t).toUpperCase()}
                      </Text>
                      {choice.hasMessages ? (
                        <Text style={isOtherHarness ? styles.sectionHintWarn : styles.sectionHint}>
                          {isOtherHarness
                            ? t("conversation.model.move.summarisesHint", { defaultValue: "↻ summarises chat" })
                            : t("conversation.model.move.currentHarness", { defaultValue: "Current harness" })}
                        </Text>
                      ) : null}
                    </View>
                  ) : null}
                  {group.models.map((entry) => (
                    <View key={entry.id}>
                      <DropdownMenuItem
                        testID={`yyc-model-${entry.id}`}
                        selected={model !== null && entry.id === model.id && activeAuthSource === "org"}
                        active={model !== null && entry.id === model.id && activeAuthSource === "org"}
                        closeOnSelect={false}
                        onSelect={() => handlePickModel(entry, "org")}
                      >
                        {isOtherHarness ? `${entry.label}  ↻` : entry.label}
                      </DropdownMenuItem>
                      {personalAccount && supportsPersonalOAuth(entry) ? (
                        <DropdownMenuItem
                          testID={`yyc-model-${entry.id}-personal`}
                          selected={model !== null && entry.id === model.id && activeAuthSource === "personal"}
                          active={model !== null && entry.id === model.id && activeAuthSource === "personal"}
                          closeOnSelect={false}
                          onSelect={() => handlePickModel(entry, "personal")}
                          description={personalAccount.email || undefined}
                          trailing={
                            <View style={styles.personalBadge}>
                              <Text style={styles.personalBadgeText}>Personal</Text>
                            </View>
                          }
                        >
                          {isOtherHarness ? `${entry.label}  ↻` : entry.label}
                        </DropdownMenuItem>
                      ) : null}
                    </View>
                  ))}
                </View>
              );
            })}

            {state.row.length > 0 ? (
              <>
                <DropdownMenuSeparator />
                <View style={styles.heading}>
                  <Text style={styles.headingText}>{t("conversation.model.thinking")}</Text>
                  {model !== null && model.levels.length === 0 ? (
                    <Text style={styles.headingNote}>{t("conversation.model.thinkingUnavailable")}</Text>
                  ) : null}
                </View>
                <ThinkingLevels
                  row={state.row}
                  offered={model?.levels ?? []}
                  picked={state.level}
                  label={levelLabel}
                  onPick={choice.selectLevel}
                />
              </>
            ) : null}
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

const styles = StyleSheet.create((theme) => ({
  trigger: {
    alignSelf: "center",
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    minHeight: touchSize(28),
    minWidth: 0,
    flexShrink: 1,
  },
  label: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.normal,
    flexShrink: 1,
    minWidth: 0,
  },
  labelUnavailable: {
    color: theme.colors.statusDanger,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
    flexShrink: 1,
    minWidth: 0,
  },
  running: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.normal,
    opacity: 0.6,
    flexShrink: 2,
    minWidth: 0,
  },
  harnessBadge: {
    paddingHorizontal: 5,
    paddingVertical: 1,
    borderRadius: theme.borderRadius.sm,
    borderWidth: 1,
    borderColor: theme.colors.border,
    flexShrink: 0,
  },
  harnessBadgeAg: {
    backgroundColor: theme.colors.surface2,
  },
  harnessBadgeCc: {
    backgroundColor: theme.colors.surface2,
    borderColor: theme.colors.accent,
  },
  harnessBadgeText: {
    color: theme.colors.foreground,
    fontSize: 10,
    fontWeight: theme.fontWeight.semibold,
  },
  personalBadge: {
    paddingHorizontal: 6,
    paddingVertical: 1.5,
    borderRadius: theme.borderRadius.full,
    backgroundColor: "rgba(96, 165, 250, 0.18)",
    flexShrink: 0,
  },
  personalBadgeText: {
    color: "#93c5fd",
    fontSize: 10,
    fontWeight: theme.fontWeight.semibold,
  },
  level: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.normal,
    flexShrink: 0,
  },
  heading: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    paddingTop: { xs: 0, md: theme.spacing[2] },
    paddingBottom: { xs: 0, md: theme.spacing[1] },
  },
  sectionHeader: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    paddingTop: theme.spacing[2],
    paddingBottom: theme.spacing[1],
  },
  sectionTitle: {
    color: theme.colors.foregroundMuted,
    fontSize: 11,
    fontWeight: theme.fontWeight.semibold,
    letterSpacing: 0.4,
  },
  sectionHint: {
    color: theme.colors.foregroundMuted,
    fontSize: 11,
  },
  sectionHintWarn: {
    color: theme.colors.accent,
    fontSize: 11,
    fontWeight: theme.fontWeight.medium,
  },
  info: {
    width: touchSize(18),
    height: touchSize(18),
    marginLeft: { xs: -13, md: 0 },
    alignItems: "center",
    justifyContent: "center",
  },
  headingText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  headingNote: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    marginLeft: "auto",
  },
  tooltipText: {
    color: theme.colors.popoverForeground,
    fontSize: theme.fontSize.sm,
    maxWidth: 260,
  },
  confirmBox: {
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    gap: theme.spacing[2],
  },
  confirmRoute: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1.5],
  },
  routePill: {
    paddingHorizontal: theme.spacing[2],
    paddingVertical: 2,
    borderRadius: theme.borderRadius.full,
    backgroundColor: theme.colors.surface2,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  routePillTarget: {
    borderColor: theme.colors.accent,
  },
  routePillText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
  },
  routeArrow: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  confirmTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
  },
  confirmMessage: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    lineHeight: theme.fontSize.sm * 1.5,
  },
  confirmActions: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingTop: theme.spacing[1],
  },
  confirmBtn: {
    flex: 1,
    minHeight: touchSize(32),
    borderRadius: theme.borderRadius.md,
    alignItems: "center",
    justifyContent: "center",
    paddingHorizontal: theme.spacing[2],
  },
  confirmBtnSecondary: {
    backgroundColor: theme.colors.surface2,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  confirmBtnPrimary: {
    backgroundColor: theme.colors.accent,
  },
  btnPressed: {
    opacity: 0.8,
  },
  confirmBtnText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
  },
  confirmBtnPrimaryText: {
    color: theme.colors.accentForeground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
  },
}));
