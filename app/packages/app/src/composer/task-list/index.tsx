import { ChevronDown, ChevronUp } from "lucide-react-native";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Pressable, ScrollView, Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import {
  resolveTaskStatus,
  TaskListRow,
  TaskStatusIcon,
  type ResolvedTaskStatus,
} from "@/components/task-list-row";
import { EaseHeight } from "@/components/ui/ease-height";
import { isWeb } from "@/constants/platform";
import type { Theme } from "@/styles/theme";
import type { TodoEntry } from "@/types/stream";

const ThemedChevronUp = withUnistyles(ChevronUp);
const ThemedChevronDown = withUnistyles(ChevronDown);
const mutedIcon = (theme: Theme) => ({ color: theme.colors.foregroundMuted });

export interface StepsStripSummary {
  completed: number;
  finished: number;
  total: number;
  progressPct: number;
  status: ResolvedTaskStatus;
  activeTitle: string | null;
  allDone: boolean;
}

/** Pure summary computation for the docked live steps strip. */
export function summarizeSteps(tasks: readonly TodoEntry[]): StepsStripSummary {
  const total = tasks.length;
  let completed = 0;
  let finished = 0;
  let failed = 0;
  let activeTask: TodoEntry | null = null;

  for (const task of tasks) {
    const status = resolveTaskStatus(task);
    if (status === "completed") {
      completed += 1;
      finished += 1;
    } else if (status === "skipped") {
      finished += 1;
    } else if (status === "failed") {
      failed += 1;
    } else if (status === "in_progress" && !activeTask) {
      activeTask = task;
    }
  }

  const allDone = total > 0 && finished === total;
  const progressPct = total > 0 ? Math.round((finished / total) * 100) : 0;
  const status: ResolvedTaskStatus = allDone
    ? "completed"
    : activeTask
      ? "in_progress"
      : failed > 0
        ? "failed"
        : "pending";
  const activeTitle = activeTask
    ? activeTask.activeForm?.trim() || activeTask.text
    : null;

  return { completed, finished, total, progressPct, status, activeTitle, allDone };
}

/**
 * Option B — Docked Live Steps Strip above the composer:
 * A compact docked bar showing live progress (`done/total`), a 2 px progress line, and the active
 * step title. Tapping toggles the full checklist drawer upward above the bar.
 */
export const AgentTaskList = memo(function AgentTaskList({
  tasks,
}: {
  tasks: TodoEntry[] | undefined;
}) {
  if (!tasks?.length) return null;
  return <DockedStepsStrip tasks={tasks} />;
});

const DockedStepsStrip = memo(function DockedStepsStrip({ tasks }: { tasks: TodoEntry[] }) {
  const { t } = useTranslation();
  const summary = useMemo(() => summarizeSteps(tasks), [tasks]);
  const [expanded, setExpanded] = useState(false);
  const [drawerMounted, setDrawerMounted] = useState(false);
  if (expanded && !drawerMounted) setDrawerMounted(true);
  const drawerShown = expanded || (!isWeb && drawerMounted);
  const expandedRef = useRef(expanded);
  expandedRef.current = expanded;
  const hideDrawer = useCallback(() => {
    if (!expandedRef.current) setDrawerMounted(false);
  }, []);
  const prevAllDoneRef = useRef(summary.allDone);

  // Auto-collapse when a running list transitions to all done.
  useEffect(() => {
    if (summary.allDone && !prevAllDoneRef.current) {
      setExpanded(false);
    }
    prevAllDoneRef.current = summary.allDone;
  }, [summary.allDone]);

  const toggle = useCallback(() => {
    setExpanded((prev) => !prev);
  }, []);

  const currentLabel = summary.activeTitle
    ? summary.activeTitle
    : summary.allDone
      ? t("message.todo.allCompleted")
      : t("message.todo.title");

  const progressText = `${summary.completed}/${summary.total}`;
  const ariaExpandedProps = isWeb ? { "aria-expanded": expanded } : null;

  return (
    <View style={styles.outer} testID="agent-task-list">
      <View style={styles.card}>
        {drawerShown ? (
          <EaseHeight
            pin="top"
            curve="open"
            fromZero
            leaving={!expanded}
            onLeft={hideDrawer}
          >
            <ScrollView
              style={styles.drawerScroll}
              contentContainerStyle={styles.drawerContent}
              testID="agent-task-list-drawer"
            >
              {tasks.map((task, index) => (
                <TaskListRow key={task.id ?? `${index}:${task.text}`} task={task} />
              ))}
            </ScrollView>
          </EaseHeight>
        ) : null}
        <View style={styles.progressTrack} accessibilityElementsHidden>
          <View style={[styles.progressFill, { width: `${summary.progressPct}%` }]} />
        </View>
        <Pressable
          onPress={toggle}
          accessibilityRole="button"
          accessibilityLabel={`${progressText} ${currentLabel}`}
          accessibilityState={{ expanded }}
          {...ariaExpandedProps}
          testID="agent-task-list-header"
          style={({ pressed }) => [styles.bar, pressed && styles.barPressed]}
        >
          <TaskStatusIcon status={summary.status} />
          <Text style={styles.count}>{progressText}</Text>
          <Text style={styles.current} numberOfLines={1}>
            {currentLabel}
          </Text>
          {expanded ? (
            <ThemedChevronDown size={15} uniProps={mutedIcon} />
          ) : (
            <ThemedChevronUp size={15} uniProps={mutedIcon} />
          )}
        </Pressable>
      </View>
    </View>
  );
});

const styles = StyleSheet.create((theme) => ({
  outer: {
    width: "100%",
    alignItems: "center",
    paddingHorizontal: theme.spacing[4],
    paddingBottom: theme.spacing[2],
  },
  card: {
    width: "100%",
    maxWidth: theme.contentMaxWidth,
    borderRadius: theme.borderRadius.xl,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
    overflow: "hidden",
  },
  drawerScroll: {
    flexGrow: 0,
    maxHeight: 240,
    backgroundColor: theme.colors.surface0,
  },
  drawerContent: {
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    gap: theme.spacing[2],
  },
  progressTrack: {
    height: 2,
    width: "100%",
    backgroundColor: theme.colors.surface3,
  },
  progressFill: {
    height: "100%",
    backgroundColor: theme.colors.accent,
  },
  bar: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    minHeight: { xs: 44, md: 36 },
    paddingVertical: theme.spacing[2],
  },
  barPressed: {
    backgroundColor: theme.colors.surface2,
  },
  count: {
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
    color: theme.colors.foregroundMuted,
    fontVariant: ["tabular-nums"],
  },
  current: {
    flex: 1,
    minWidth: 0,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
    color: theme.colors.foreground,
  },
}));
