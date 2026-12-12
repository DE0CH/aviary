import { memo, useCallback, useMemo, type ReactNode } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { Summary } from "lucide-react-native";
import { IndentRail } from "@/components/indent-rail";
import { ExpandableBadge } from "@/components/message";
import { useOverviewSummaryLabel } from "@/tool-calls/detail-level/overview/label";
import type { CollapsedTurn } from "./model";

const EMPTY_GROUP_IDS: ReadonlySet<string> = new Set();

/**
 * The row a collapsed turn leaves under its user message, styled like a tool-call group.
 * Pressing it opens the turn's rows smoothly in place using ExpandableBadge + EaseHeight.
 */
export const TurnSummaryLine = memo(function TurnSummaryLine({
  turn,
  onExpandedChange,
  renderItems,
  expandedToolCallGroupIds = EMPTY_GROUP_IDS,
}: {
  turn: CollapsedTurn;
  onExpandedChange: (hostId: string, expanded: boolean) => void;
  renderItems?: (turn: CollapsedTurn, expandedToolCallGroupIds: ReadonlySet<string>) => ReactNode;
  expandedToolCallGroupIds?: ReadonlySet<string>;
}) {
  const { t } = useTranslation();
  const { messageCount, tools } = turn.summary;
  const messageParts = useMemo(
    () =>
      messageCount > 0
        ? [
            t(`turnSummary.messages.${messageCount === 1 ? "one" : "other"}`, {
              count: messageCount,
            }),
          ]
        : [],
    [messageCount, t],
  );
  const rawLabel = useOverviewSummaryLabel(tools, messageParts);
  const label = rawLabel.trim().length > 0 ? rawLabel : t("turnSummary.fallback", { defaultValue: "Worked" });
  const toggle = useCallback(
    () => onExpandedChange(turn.hostId, !turn.expanded),
    [onExpandedChange, turn.expanded, turn.hostId],
  );
  const renderDetails = useMemo(
    () =>
      renderItems
        ? () => (
            <View style={styles.content}>
              <IndentRail style={styles.rail}>
                {renderItems(turn, expandedToolCallGroupIds)}
              </IndentRail>
            </View>
          )
        : undefined,
    [expandedToolCallGroupIds, renderItems, turn],
  );

  return (
    <ExpandableBadge
      testID="turn-summary"
      label={label}
      icon={Summary}
      isExpanded={turn.expanded}
      onToggle={toggle}
      renderDetails={renderDetails}
      borderlessWhenExpanded
    />
  );
});

const styles = StyleSheet.create((theme) => ({
  content: {
    paddingTop: theme.spacing[1],
    paddingBottom: theme.spacing[1],
    paddingHorizontal: 13,
  },
  rail: {
    gap: theme.spacing[1],
  },
}));
