/**
 * Header controls for a conversation belonging to a personal project:
 * - `ProjectMemoryChip`: opens the docked/overlay right-hand `專案記憶` side panel.
 * - `ProjectBreadcrumb`: compact folder pill linking back to Project Home (`/projects/[id]`).
 */
import React, { useEffect } from "react";
import { Pressable, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { router, type Href } from "expo-router";
import { BookOpen, Folder } from "lucide-react-native";
import { TOUCH_TARGET } from "@/components/ui/control-geometry";
import type { Theme } from "@/styles/theme";
import { HeaderChip } from "@/yyc/header-chip";
import { useProjectsAvailable } from "@/yyc/me";
import { useSidePanelToggle } from "@/yyc/side-panel";
import { useProjectsStore } from "./projects-store";

const ThemedBookOpen = withUnistyles(BookOpen);
const ThemedFolder = withUnistyles(Folder);
const mutedColor = (theme: Theme) => ({ color: theme.colors.foregroundMuted });

export function ProjectMemoryChip({
  sessionId,
  projectId,
}: {
  sessionId: string | null;
  projectId: string | null | undefined;
}) {
  const available = useProjectsAvailable();
  const { open, toggle } = useSidePanelToggle(sessionId, "project");
  if (!available || !sessionId || !projectId) return null;
  return (
    <HeaderChip
      testID="project-memory-chip"
      icon={<ThemedBookOpen size={13} uniProps={mutedColor} />}
      label="專案記憶"
      labelOnPhone={false}
      open={open}
      onPress={toggle}
      accessibilityLabel="專案記憶"
    />
  );
}

export function ProjectBreadcrumb({
  projectId,
}: {
  projectId: string | null | undefined;
}) {
  const available = useProjectsAvailable();
  const project = useProjectsStore((s) =>
    projectId ? s.projects.find((p) => p.id === projectId) ?? null : null,
  );
  const loaded = useProjectsStore((s) => s.loaded);
  const refresh = useProjectsStore((s) => s.refresh);

  useEffect(() => {
    if (available && projectId && !loaded) {
      void refresh();
    }
  }, [available, loaded, projectId, refresh]);

  if (!available || !projectId) return null;
  const label = project?.name ?? "專案";
  return (
    <Pressable
      testID="project-breadcrumb"
      accessibilityRole="button"
      accessibilityLabel={`開啟專案 ${label}`}
      onPress={() => router.push(`/projects/${encodeURIComponent(projectId)}` as Href)}
      style={styles.target}
    >
      {({ pressed }) => (
        <View style={[styles.pill, pressed && styles.pillPressed]}>
          <ThemedFolder size={13} uniProps={mutedColor} />
          <Text style={styles.label} numberOfLines={1}>
            {label}
          </Text>
        </View>
      )}
    </Pressable>
  );
}

const styles = StyleSheet.create((theme) => ({
  target: {
    minHeight: { xs: TOUCH_TARGET, md: 0 },
    justifyContent: "center",
    marginVertical: { xs: -10, md: 0 },
    maxWidth: 180,
  },
  pill: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    paddingHorizontal: theme.spacing[2],
    paddingVertical: theme.spacing[0.5],
    borderRadius: theme.borderRadius.md,
    backgroundColor: theme.colors.surface2,
  },
  pillPressed: {
    backgroundColor: theme.colors.surface3,
  },
  label: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
    flexShrink: 1,
  },
}));
