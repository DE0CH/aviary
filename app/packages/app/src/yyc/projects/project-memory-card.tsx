/**
 * Compact non-folded timeline card shown whenever the AI updates `/project/MEMORY.md`
 * or `/project/AGENTS.md`. Matches the visual grammar of `ScheduleToolCard`.
 */
import React, { useEffect } from "react";
import { Pressable, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { BookOpen } from "lucide-react-native";
import { TOUCH_TARGET } from "@/components/ui/control-geometry";
import { useIsCompactFormFactor } from "@/constants/layout";
import { usePanelStore } from "@/stores/panel-store";
import type { Theme } from "@/styles/theme";
import { useSidePanel } from "@/yyc/side-panel";
import type { ProjectMemoryCall } from "./project-memory-text";
import { useProjectsStore } from "./projects-store";

const ThemedBookOpen = withUnistyles(BookOpen);
const foregroundColor = (theme: Theme) => ({ color: theme.colors.foreground });

export function ProjectMemoryToolCard({
  sessionId,
  call,
}: {
  sessionId: string | null;
  call: ProjectMemoryCall;
}) {
  const compact = useIsCompactFormFactor();
  const bumpMemoryRevision = useProjectsStore((s) => s.bumpMemoryRevision);

  useEffect(() => {
    bumpMemoryRevision();
  }, [bumpMemoryRevision, call.filePath, call.summary]);

  const title = call.kind === "instructions" ? "已更新專案指示" : "已更新專案記憶";
  const sub = call.summary ?? (call.kind === "instructions" ? "已儲存至專案指示" : "往後此專案的新對話會自動記住");

  const handleOpenPanel = () => {
    if (!sessionId) return;
    useSidePanel.setState({ shown: { sessionId, kind: "project" } });
    if (compact) usePanelStore.getState().showMobileFileExplorer();
  };

  return (
    <View style={styles.card} testID="project-memory-card">
      <ThemedBookOpen size={16} uniProps={foregroundColor} />
      <View style={styles.cardText}>
        <Text style={styles.cardTitle}>{title}</Text>
        <Text style={styles.cardSub} numberOfLines={2}>
          {sub}
        </Text>
      </View>
      {sessionId ? (
        <Pressable
          testID="project-memory-card-view"
          accessibilityRole="button"
          accessibilityLabel="檢視專案記憶"
          onPress={handleOpenPanel}
          style={({ pressed }) => [styles.viewBtn, pressed && styles.viewBtnPressed]}
        >
          <Text style={styles.viewBtnText}>檢視</Text>
        </Pressable>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  card: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    marginVertical: theme.spacing[1.5],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  cardText: {
    flex: 1,
    minWidth: 0,
    gap: 2,
  },
  cardTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
  },
  cardSub: {
    color: theme.colors.foregroundMuted,
    fontSize: 12,
  },
  viewBtn: {
    minHeight: { xs: TOUCH_TARGET, md: 28 },
    minWidth: { xs: TOUCH_TARGET, md: 48 },
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
    alignItems: "center",
    justifyContent: "center",
  },
  viewBtnPressed: {
    backgroundColor: theme.colors.surface3,
  },
  viewBtnText: {
    color: theme.colors.foreground,
    fontSize: 12,
    fontWeight: theme.fontWeight.medium,
  },
}));
