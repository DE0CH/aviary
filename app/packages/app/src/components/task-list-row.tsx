import { Circle, CircleCheck, CircleDot, CircleMinus, CircleX } from "lucide-react-native";
import { memo } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import type { Theme } from "@/styles/theme";
import type { TodoEntry } from "@/types/stream";

const ThemedCircle = withUnistyles(Circle);
const ThemedCircleCheck = withUnistyles(CircleCheck);
const ThemedCircleDot = withUnistyles(CircleDot);
const ThemedCircleMinus = withUnistyles(CircleMinus);
const ThemedCircleX = withUnistyles(CircleX);

const extraMutedIcon = (theme: Theme) => ({ color: theme.colors.foregroundExtraMuted });
const runningIcon = (theme: Theme) => ({ color: theme.colors.statusDotRunning });
const successIcon = (theme: Theme) => ({ color: theme.colors.statusSuccess });
const dangerIcon = (theme: Theme) => ({ color: theme.colors.statusDanger });

export type ResolvedTaskStatus = "completed" | "in_progress" | "skipped" | "failed" | "pending";

export function resolveTaskStatus(task: TodoEntry): ResolvedTaskStatus {
  if (task.completed || task.status === "completed") return "completed";
  if (task.status === "in_progress") return "in_progress";
  if (task.status === "skipped") return "skipped";
  if (task.status === "failed") return "failed";
  return "pending";
}

export function TaskStatusIcon({ status }: { status: ResolvedTaskStatus }) {
  switch (status) {
    case "completed":
      return <ThemedCircleCheck size={16} uniProps={successIcon} />;
    case "in_progress":
      return <ThemedCircleDot size={16} uniProps={runningIcon} />;
    case "skipped":
      return <ThemedCircleMinus size={16} uniProps={extraMutedIcon} />;
    case "failed":
      return <ThemedCircleX size={16} uniProps={dangerIcon} />;
    default:
      // A pending task's ring is a status mark, not a checkbox. At the muted step it carries the
      // weight of an enabled control and invites a click that does nothing, so it sits one step back
      // from the text it marks.
      return <ThemedCircle size={16} uniProps={extraMutedIcon} />;
  }
}

export const TaskListRow = memo(function TaskListRow({ task }: { task: TodoEntry }) {
  const { t } = useTranslation();
  const status = resolveTaskStatus(task);
  const text = status === "in_progress" && task.activeForm ? task.activeForm : task.text;

  return (
    <View style={styles.row} accessibilityLabel={text}>
      <TaskStatusIcon status={status} />
      <Text
        numberOfLines={1}
        style={[
          styles.text,
          status === "in_progress" && styles.runningText,
          status === "completed" && styles.completedText,
          status === "skipped" && styles.skippedText,
          status === "failed" && styles.failedText,
        ]}
      >
        {text}
      </Text>
      {status === "skipped" ? (
        <View style={styles.skippedTag}>
          <Text style={styles.skippedTagText}>{t("message.todo.status.skipped")}</Text>
        </View>
      ) : null}
      {status === "failed" ? (
        <View style={styles.failedTag}>
          <Text style={styles.failedTagText}>{t("message.todo.status.failed")}</Text>
        </View>
      ) : null}
    </View>
  );
});

const styles = StyleSheet.create((theme) => ({
  row: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  // Grows and shrinks, but keeps an `auto` basis: a zero-basis label reports no intrinsic width,
  // and a container that sizes itself to its content — the composer track panel — measures the
  // row as empty and truncates it against a surface that had room to spare.
  text: {
    flexGrow: 1,
    flexShrink: 1,
    flexBasis: "auto",
    minWidth: 0,
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
  },
  runningText: {
    color: theme.colors.foreground,
    fontWeight: theme.fontWeight.medium,
  },
  completedText: {
    color: theme.colors.foregroundExtraMuted,
    textDecorationLine: "line-through",
  },
  skippedText: {
    color: theme.colors.foregroundExtraMuted,
    fontStyle: "italic",
  },
  failedText: {
    color: theme.colors.statusDanger,
    fontWeight: theme.fontWeight.medium,
  },
  skippedTag: {
    paddingHorizontal: theme.spacing[2],
    paddingVertical: 1,
    borderRadius: theme.borderRadius.sm,
    backgroundColor: theme.colors.surface2,
  },
  skippedTagText: {
    fontSize: 11,
    color: theme.colors.foregroundMuted,
  },
  failedTag: {
    paddingHorizontal: theme.spacing[2],
    paddingVertical: 1,
    borderRadius: theme.borderRadius.sm,
    backgroundColor: theme.colors.statusDangerTint,
  },
  failedTagText: {
    fontSize: 11,
    color: theme.colors.statusDanger,
  },
}));
