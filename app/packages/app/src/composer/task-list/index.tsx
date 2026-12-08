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
 * Floating checklist drawer anchored above the docked steps bar (pin="bottom"), so opening or
 * closing it rises over the bottom of the chat without changing the chat FlatList's viewport height.
 */
export const AgentTaskListDrawer = memo(function AgentTaskListDrawer({
  tasks,
  expanded,
  inlinePosition = false,
}: {
  tasks: TodoEntry[] | undefined;
  expanded: boolean;
  /** Used when rendered inside AgentTaskList directly (standalone/test) rather than the stream overlay slot. */
  inlinePosition?: boolean;
}) {
  const [drawerMounted, setDrawerMounted] = useState(expanded);
  if (expanded && !drawerMounted) setDrawerMounted(true);
  const drawerShown = Boolean(tasks?.length) && (expanded || (!isWeb && drawerMounted));
  const expandedRef = useRef(expanded);
  expandedRef.current = expanded;
  const hideDrawer = useCallback(() => {
    if (!expandedRef.current) setDrawerMounted(false);
  }, []);

  if (!drawerShown || !tasks?.length) return null;

  return (
    <View
      style={[styles.drawerOverlay, inlinePosition && styles.drawerOverlayAboveBar]}
      pointerEvents="box-none"
    >
      <View style={styles.drawerCard}>
        <EaseHeight
          pin="bottom"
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
      </View>
    </View>
  );
});

/**
 * Option B — Docked Live Steps Strip above the composer:
 * A compact docked bar showing live progress (`done/total`), a 2 px progress line, and the active
 * step title. Tapping toggles the floating checklist drawer upward over the bottom of the chat.
 */
export const AgentTaskList = memo(function AgentTaskList({
  tasks,
  expanded,
  onExpandedChange,
  renderInlineDrawer = true,
}: {
  tasks: TodoEntry[] | undefined;
  expanded?: boolean;
  onExpandedChange?: (expanded: boolean) => void;
  /** When false, the parent mounts AgentTaskListDrawer inside the stream overlay container (for Android hit-testing). */
  renderInlineDrawer?: boolean;
}) {
  if (!tasks?.length) return null;
  return (
    <DockedStepsStrip
      tasks={tasks}
      controlledExpanded={expanded}
      onControlledExpandedChange={onExpandedChange}
      renderInlineDrawer={renderInlineDrawer}
    />
  );
});

const DockedStepsStrip = memo(function DockedStepsStrip({
  tasks,
  controlledExpanded,
  onControlledExpandedChange,
  renderInlineDrawer,
}: {
  tasks: TodoEntry[];
  controlledExpanded?: boolean;
  onControlledExpandedChange?: (expanded: boolean) => void;
  renderInlineDrawer: boolean;
}) {
  const { t } = useTranslation();
  const summary = useMemo(() => summarizeSteps(tasks), [tasks]);
  const [uncontrolledExpanded, setUncontrolledExpanded] = useState(false);
  const expanded = controlledExpanded ?? uncontrolledExpanded;
  const setExpanded = useCallback(
    (next: boolean) => {
      if (onControlledExpandedChange) {
        onControlledExpandedChange(next);
      } else {
        setUncontrolledExpanded(next);
      }
    },
    [onControlledExpandedChange],
  );
  const prevAllDoneRef = useRef(summary.allDone);

  // Auto-collapse when a running list transitions to all done.
  useEffect(() => {
    if (summary.allDone && !prevAllDoneRef.current) {
      setExpanded(false);
    }
    prevAllDoneRef.current = summary.allDone;
  }, [setExpanded, summary.allDone]);

  const toggle = useCallback(() => {
    setExpanded(!expanded);
  }, [expanded, setExpanded]);

  const currentLabel = summary.activeTitle
    ? summary.activeTitle
    : summary.allDone
      ? t("message.todo.allCompleted")
      : t("message.todo.title");

  const progressText = `${summary.completed}/${summary.total}`;
  const ariaExpandedProps = isWeb ? { "aria-expanded": expanded } : null;

  return (
    <View style={styles.outer} testID="agent-task-list">
      {renderInlineDrawer ? (
        <AgentTaskListDrawer tasks={tasks} expanded={expanded} inlinePosition />
      ) : null}
      <View style={styles.card}>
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
    position: "relative",
    width: "100%",
    alignItems: "center",
    paddingHorizontal: theme.spacing[4],
    paddingBottom: theme.spacing[2],
    zIndex: 20,
  },
  drawerOverlay: {
    position: "absolute",
    left: 0,
    right: 0,
    bottom: 0,
    alignItems: "center",
    paddingHorizontal: theme.spacing[4],
    paddingBottom: theme.spacing[2],
    zIndex: 20,
  },
  drawerOverlayAboveBar: {
    bottom: "100%",
    paddingBottom: theme.spacing[1],
  },
  drawerCard: {
    width: "100%",
    maxWidth: theme.contentMaxWidth,
    borderRadius: theme.borderRadius.xl,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
    overflow: "hidden",
    ...theme.shadow.md,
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
