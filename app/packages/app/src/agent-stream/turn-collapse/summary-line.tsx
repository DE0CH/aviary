import { memo, useCallback, useMemo, type ReactNode } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { Summary } from "lucide-react-native";
import { IndentRail } from "@/components/indent-rail";
import { ExpandableBadge } from "@/components/message";
import { useOverviewSummaryLabel } from "@/tool-calls/detail-level/overview/label";
import type { CollapsedTurn } from "./model";

/**
 * The row a collapsed turn leaves under its user message, styled like a tool-call group.
 * Pressing it opens the turn's rows smoothly in place using ExpandableBadge + EaseHeight.
 */
export const TurnSummaryLine = memo(function TurnSummaryLine({
  turn,
  onExpandedChange,
  renderItems,
}: {
  turn: CollapsedTurn;
  onExpandedChange: (hostId: string, expanded: boolean) => void;
  renderItems?: (turn: CollapsedTurn) => ReactNode;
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
  const label = useOverviewSummaryLabel(tools, messageParts);
  const toggle = useCallback(
    () => onExpandedChange(turn.hostId, !turn.expanded),
    [onExpandedChange, turn.expanded, turn.hostId],
  );
  const renderDetails = useMemo(
    () =>
      renderItems
        ? () => (
            <View style={styles.content}>
              <IndentRail style={styles.rail}>{renderItems(turn)}</IndentRail>
            </View>
          )
        : undefined,
    [renderItems, turn],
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
      unclipWhenSettled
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
