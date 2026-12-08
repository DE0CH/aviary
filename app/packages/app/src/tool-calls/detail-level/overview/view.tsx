import React, { memo, useCallback, useRef, type ReactNode } from "react";
import { ScrollView as RNScrollView } from "react-native";
import { ScrollView as GHScrollView } from "react-native-gesture-handler";
import { Wrench } from "lucide-react-native";
import { StyleSheet } from "react-native-unistyles";
import { IndentRail } from "@/components/indent-rail";
import { ExpandableBadge } from "@/components/message";
import { isWeb } from "@/constants/platform";
import type { StreamItem } from "@/types/stream";
import { useOverviewSummaryLabel } from "./label";
import type { OverviewToolCallGroup } from "./model";

const ScrollView = isWeb ? RNScrollView : GHScrollView;

interface OverviewGroupProps {
  group: OverviewToolCallGroup;
  expanded: boolean;
  isLastInSequence: boolean;
  onExpandedChange: (groupId: string, expanded: boolean) => void;
  renderCall?: (
    call: Extract<StreamItem, { kind: "tool_call" }>,
    isLast: boolean,
  ) => ReactNode;
  renderChildren?: () => ReactNode;
  children?: ReactNode;
}

const TOOL_CALL_GROUP_MAX_HEIGHT = 400;

export const OverviewToolCallGroupView = memo(function OverviewToolCallGroupView({
  group,
  expanded,
  isLastInSequence,
  onExpandedChange,
  renderCall,
  renderChildren,
  children,
}: OverviewGroupProps) {
  const scrollRef = useRef<RNScrollView>(null);
  const aggregateSummary = useOverviewSummaryLabel(group.summary);
  const scrollToLatest = useCallback(() => {
    scrollRef.current?.scrollToEnd({ animated: false });
  }, []);
  const toggle = useCallback(() => {
    onExpandedChange(group.run.id, !expanded);
  }, [expanded, group.run.id, onExpandedChange]);
  const renderDetails = useCallback(
    () => (
      <ScrollView
        ref={scrollRef as never}
        style={styles.scroll}
        contentContainerStyle={styles.content}
        nestedScrollEnabled
        showsVerticalScrollIndicator
        onContentSizeChange={group.isLoading ? scrollToLatest : undefined}
      >
        <IndentRail>
          {renderCall
            ? group.run.calls.map((call, index) => (
                <React.Fragment key={call.id}>
                  {renderCall(call, index === group.run.calls.length - 1)}
                </React.Fragment>
              ))
            : renderChildren
              ? renderChildren()
              : children}
        </IndentRail>
      </ScrollView>
    ),
    [children, group.isLoading, group.run.calls, renderCall, renderChildren, scrollToLatest],
  );

  // Opens in place on every screen, as a single tool call does (Deyao, 2026-11-20: no bottom sheet on a phone)
  return (
    <ExpandableBadge
      testID="tool-call-group"
      label={aggregateSummary}
      icon={Wrench}
      isLoading={group.isLoading}
      isExpanded={expanded}
      isLastInSequence={isLastInSequence}
      onToggle={toggle}
      renderDetails={renderDetails}
      borderlessWhenExpanded
    />
  );
});

const styles = StyleSheet.create((theme) => ({
  scroll: {
    maxHeight: TOOL_CALL_GROUP_MAX_HEIGHT,
  },
  content: {
    paddingTop: theme.spacing[1],
    paddingHorizontal: 13,
  },
}));
