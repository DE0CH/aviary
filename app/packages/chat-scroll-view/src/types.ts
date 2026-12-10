import type { ReactNode } from "react";
import type { StyleProp, ViewStyle } from "react-native";

export interface ChatScrollEventPayload {
  contentOffset: { x: number; y: number };
  contentSize: { width: number; height: number };
  layoutMeasurement: { width: number; height: number };
  timestamp: number;
}

export interface ChatScrollEvent {
  timeStamp: number;
  nativeEvent: ChatScrollEventPayload;
}

export interface ChatContentSizeChangePayload {
  width: number;
  height: number;
}

export interface ChatPinnedToBottomChangePayload {
  pinned: boolean;
}

export interface ChatJitterProbeReport {
  targetId: string;
  found: boolean;
  frameCount: number;
  initialY: number | null;
  minY: number | null;
  maxY: number | null;
  maxFrameToFrameDriftPt: number;
  maxTotalDriftPt: number;
  maxOffsetDriftPt: number;
  contentHeight?: number;
  contentChildBoundsHeight?: number;
  contentChildFrameMaxY?: number;
  visualContentMaxY?: number;
  contentHeightHint?: number;
  scrollViewContentHeight?: number;
  viewportHeight?: number;
  contentOffsetY?: number;
  maxOffsetY?: number;
  pinnedToBottom?: boolean;
  topInset?: number;
  bottomInset?: number;
}

export interface ChatScrollViewHandle {
  scrollToBottom(animated?: boolean): void;
  stopFollowing(): void;
  scrollToOffset(offsetY: number, animated?: boolean): void;
  startJitterProbe(targetTestId: string): Promise<void>;
  stopJitterProbe(): Promise<ChatJitterProbeReport>;
}

export interface ChatScrollViewProps {
  /** Conversation / session identifier. Changing it resets native bottom-pinning and anchors. */
  sessionKey: string;
  /** Increment to arm native pinned-to-bottom tracking and scroll to the visual bottom. */
  followEpoch?: number;
  /** Whether the latest followEpoch transition should animate when already within range. */
  followAnimated?: boolean;
  /** Increment to synchronously disarm pinned-to-bottom in the same Fabric mount transaction. */
  detachEpoch?: number;
  /** Extra top inset (e.g. settled keyboard shift when wrapped in KeyboardTranslateView). */
  topInset?: number;
  /** Extra bottom inset. */
  bottomInset?: number;
  /** Distance from visual bottom (in points/dp) treated as near-bottom / pinned. */
  nearBottomThreshold?: number;
  scrollEnabled?: boolean;
  showsVerticalScrollIndicator?: boolean;
  /** Optional testID / accessibilityIdentifier to probe frame-by-frame during simulator tests. */
  jitterProbeTargetId?: string;
  style?: StyleProp<ViewStyle>;
  contentContainerStyle?: StyleProp<ViewStyle>;
  testID?: string;
  nativeID?: string;
  onLayout?: (event: {
    nativeEvent: { layout: { x: number; y: number; width: number; height: number } };
  }) => void;
  onScroll?: (event: ChatScrollEvent) => void;
  onScrollBeginDrag?: (event: ChatScrollEvent) => void;
  onScrollEndDrag?: (event: ChatScrollEvent) => void;
  onMomentumScrollBegin?: (event: ChatScrollEvent) => void;
  onMomentumScrollEnd?: (event: ChatScrollEvent) => void;
  onPinnedToBottomChange?: (pinned: boolean) => void;
  onContentSizeChange?: (width: number, height: number) => void;
  children?: ReactNode;
}
