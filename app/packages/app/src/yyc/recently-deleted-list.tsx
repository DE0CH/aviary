import React, { useCallback, useMemo, useState } from "react";
import { FlatList, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { Folder } from "lucide-react-native";
import { Button } from "@/components/ui/button";
import { useToast } from "@/contexts/toast-api-context";
import type { AggregatedAgent } from "@/hooks/use-aggregated-agents";
import { getHostRuntimeStore } from "@/runtime/host-runtime";
import { SIDEBAR_ROW_LINE_HEIGHT } from "@/styles/density";
import type { Theme } from "@/styles/theme";
import { confirmDialog } from "@/utils/confirm-dialog";
import { buildPurgeProjectConfirm } from "@/yyc/projects/project-lifecycle";
import { purgeProject, type YycProject } from "@/yyc/projects/projects-api";
import { useProjectsStore } from "@/yyc/projects/projects-store";
import {
  buildRecentlyDeletedEntries,
  formatDeletedProjectMeta,
  type RecentlyDeletedEntry,
} from "./recently-deleted-model";

const ThemedFolder = withUnistyles(Folder);
const mutedColor = (theme: Theme) => ({ color: theme.colors.foregroundMuted });

/**
 * 最近刪除 (Recently deleted, docs/paseo-ui.md): projects and conversations deleted in the last
 * 30 days, each with 還原 (back to the active sidebar — for a project, restores the entire project,
 * its shared memory/files, and the conversations deleted with it) and 永久刪除 (gone for good).
 */
export function RecentlyDeletedList({
  agents,
  projects = [],
  search = "",
  onChanged,
}: {
  agents: AggregatedAgent[];
  projects?: YycProject[];
  search?: string;
  onChanged: () => void;
}) {
  const entries = useMemo(
    () => buildRecentlyDeletedEntries({ projects, agents, search }),
    [agents, projects, search],
  );

  return (
    <FlatList<RecentlyDeletedEntry<AggregatedAgent>>
      data={entries}
      keyExtractor={(entry) => entry.key}
      renderItem={({ item }) =>
        item.kind === "project" ? (
          <RecentlyDeletedProjectRow
            project={item.project}
            daysLeft={item.daysLeft}
            onChanged={onChanged}
          />
        ) : (
          <RecentlyDeletedConversationRow
            agent={item.agent}
            daysLeft={item.daysLeft}
            onChanged={onChanged}
          />
        )
      }
      contentContainerStyle={styles.list}
    />
  );
}

function RecentlyDeletedProjectRow({
  project,
  daysLeft,
  onChanged,
}: {
  project: YycProject;
  daysLeft: number | null;
  onChanged: () => void;
}) {
  const { t } = useTranslation();
  const toast = useToast();
  const restoreProject = useProjectsStore((s) => s.restore);
  const [busy, setBusy] = useState(false);

  const handleRestore = useCallback(async () => {
    setBusy(true);
    try {
      await restoreProject(project.id);
      onChanged();
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  }, [onChanged, project.id, restoreProject, toast]);

  const handleDeleteForGood = useCallback(async () => {
    const confirmed = await confirmDialog(buildPurgeProjectConfirm(project));
    if (!confirmed) return;
    setBusy(true);
    try {
      await purgeProject(project.id);
      onChanged();
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  }, [onChanged, project, toast]);

  const meta = formatDeletedProjectMeta({
    conversationCount: project.conversationCount ?? 0,
    daysLeft,
  });

  return (
    <View style={styles.row} testID={`recently-deleted-project-row-${project.id}`}>
      <View style={styles.iconSlot}>
        <ThemedFolder size={16} uniProps={mutedColor} />
      </View>
      <View style={styles.text}>
        <Text style={styles.title} numberOfLines={1}>
          {project.name}
        </Text>
        <Text style={styles.meta}>{meta}</Text>
      </View>
      <Button variant="secondary" size="sm" onPress={() => void handleRestore()} disabled={busy}>
        {t("conversation.deleted.restore")}
      </Button>
      <Button variant="ghost" size="sm" onPress={() => void handleDeleteForGood()} disabled={busy}>
        {t("conversation.deleted.deleteForGood")}
      </Button>
    </View>
  );
}

function RecentlyDeletedConversationRow({
  agent,
  daysLeft,
  onChanged,
}: {
  agent: AggregatedAgent;
  daysLeft: number | null;
  onChanged: () => void;
}) {
  const { t } = useTranslation();
  const toast = useToast();
  const [busy, setBusy] = useState(false);

  const run = useCallback(
    async (
      action: (
        client: NonNullable<ReturnType<ReturnType<typeof getHostRuntimeStore>["getClient"]>>,
      ) => Promise<unknown>,
    ) => {
      const client = getHostRuntimeStore().getClient(agent.serverId);
      if (!client) return;
      setBusy(true);
      try {
        await action(client);
        onChanged();
      } catch (error) {
        toast.error(error instanceof Error ? error.message : String(error));
      } finally {
        setBusy(false);
      }
    },
    [agent.serverId, onChanged, toast],
  );

  const restore = useCallback(() => run((client) => client.refreshAgent(agent.id)), [agent.id, run]);
  const deleteForGood = useCallback(async () => {
    const confirmed = await confirmDialog({
      title: t("conversation.deleted.confirmTitle"),
      message: t("conversation.deleted.confirmMessage", { title: agent.title ?? "" }),
      confirmLabel: t("conversation.deleted.deleteForGood"),
      cancelLabel: t("common.actions.cancel"),
      destructive: true,
    });
    if (confirmed) await run((client) => client.deleteAgent(agent.id));
  }, [agent.id, agent.title, run, t]);

  return (
    <View style={styles.row} testID="recently-deleted-row">
      <View style={styles.text}>
        <Text style={styles.title} numberOfLines={1}>
          {agent.title ?? t("agentList.fallbackTitle")}
        </Text>
        {daysLeft !== null ? (
          <Text style={styles.meta}>{t("conversation.deleted.daysLeft", { count: daysLeft })}</Text>
        ) : null}
      </View>
      <Button variant="secondary" size="sm" onPress={() => void restore()} disabled={busy}>
        {t("conversation.deleted.restore")}
      </Button>
      <Button variant="ghost" size="sm" onPress={() => void deleteForGood()} disabled={busy}>
        {t("conversation.deleted.deleteForGood")}
      </Button>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  list: {
    width: "100%",
    // The chat column's width, which follows the content-width setting.
    maxWidth: theme.contentMaxWidth,
    alignSelf: "center",
    paddingHorizontal: theme.spacing[4],
    paddingVertical: theme.spacing[4],
  },
  row: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingVertical: theme.spacing[3],
    borderBottomWidth: 1,
    borderBottomColor: theme.colors.border,
  },
  iconSlot: {
    width: 22,
    alignItems: "center",
    justifyContent: "center",
  },
  text: {
    flex: 1,
    minWidth: 0,
  },
  title: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    lineHeight: SIDEBAR_ROW_LINE_HEIGHT,
  },
  meta: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    lineHeight: 16,
  },
}));
