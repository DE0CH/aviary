import React, { forwardRef, useCallback, useImperativeHandle, useMemo, useRef, useState } from "react";
import {
  Platform,
  View,
  type LayoutChangeEvent,
  type NativeSyntheticEvent,
  type ViewStyle,
} from "react-native";
import { requireNativeViewManager } from "expo-modules-core";
import type {
  ChatContentSizeChangePayload,
  ChatJitterProbeReport,
  ChatPinnedToBottomChangePayload,
  ChatScrollEventPayload,
  ChatScrollViewHandle,
  ChatScrollViewProps,
} from "./types";

interface NativeChatScrollViewProps {
  sessionKey: string;
  followEpoch: number;
  followAnimated: boolean;
  detachEpoch: number;
  topInset: number;
  bottomInset: number;
  nearBottomThreshold: number;
  scrollEnabled: boolean;
  showsVerticalScrollIndicator: boolean;
  contentHeightHint: number;
  jitterProbeTargetId?: string;
  style?: ChatScrollViewProps["style"];
  testID?: string;
  nativeID?: string;
  onLayout?: ChatScrollViewProps["onLayout"];
  onChatScroll?: (event: NativeSyntheticEvent<ChatScrollEventPayload>) => void;
  onChatScrollBeginDrag?: (event: NativeSyntheticEvent<ChatScrollEventPayload>) => void;
  onChatScrollEndDrag?: (event: NativeSyntheticEvent<ChatScrollEventPayload>) => void;
  onChatMomentumScrollBegin?: (event: NativeSyntheticEvent<ChatScrollEventPayload>) => void;
  onChatMomentumScrollEnd?: (event: NativeSyntheticEvent<ChatScrollEventPayload>) => void;
  onPinnedToBottomChange?: (event: NativeSyntheticEvent<ChatPinnedToBottomChangePayload>) => void;
  onChatContentSizeChange?: (event: NativeSyntheticEvent<ChatContentSizeChangePayload>) => void;
  children?: React.ReactNode;
}

interface NativeChatScrollViewRef {
  scrollToBottom?: (animated: boolean) => Promise<void> | void;
  stopFollowing?: () => Promise<void> | void;
  scrollToOffset?: (offsetY: number, animated: boolean) => Promise<void> | void;
  startJitterProbe?: (targetTestId: string) => Promise<void>;
  stopJitterProbe?: () => Promise<ChatJitterProbeReport>;
}

const NativeChatScrollView = requireNativeViewManager<
  NativeChatScrollViewProps & { ref?: React.Ref<NativeChatScrollViewRef> }
>("ChatScrollView");

const CONTENT_CONTAINER_BASE_STYLE: ViewStyle = {
  flexShrink: 0,
  width: "100%",
};

// On iOS Fabric, ExpoView subclasses RCTViewComponentView whose Yoga node defaults to
// overflow: visible rather than ScrollViewShadowNode's overflow: scroll. Setting overflow: "scroll"
// matches RCTScrollView's Yoga semantics so descendants are never constrained to viewport height.
const NATIVE_HOST_STYLE: ViewStyle | undefined =
  Platform.OS === "ios" ? { overflow: "scroll" } : undefined;

const EMPTY_JITTER_REPORT: ChatJitterProbeReport = {
  targetId: "",
  found: false,
  frameCount: 0,
  initialY: null,
  minY: null,
  maxY: null,
  maxFrameToFrameDriftPt: 0,
  maxTotalDriftPt: 0,
  maxOffsetDriftPt: 0,
};

function wrapScrollEvent(event: NativeSyntheticEvent<ChatScrollEventPayload>) {
  const nativeEvent = event.nativeEvent;
  return {
    timeStamp: nativeEvent.timestamp || event.timeStamp || Date.now(),
    nativeEvent,
  };
}

export const ChatScrollView = forwardRef<ChatScrollViewHandle, ChatScrollViewProps>(
  function ChatScrollView(
    {
      sessionKey,
      followEpoch = 0,
      followAnimated = false,
      detachEpoch = 0,
      topInset = 0,
      bottomInset = 0,
      nearBottomThreshold = 32,
      scrollEnabled = true,
      showsVerticalScrollIndicator = true,
      jitterProbeTargetId,
      style,
      contentContainerStyle,
      testID,
      nativeID,
      onLayout,
      onScroll,
      onScrollBeginDrag,
      onScrollEndDrag,
      onMomentumScrollBegin,
      onMomentumScrollEnd,
      onPinnedToBottomChange,
      onContentSizeChange,
      children,
    },
    ref,
  ) {
    const nativeRef = useRef<NativeChatScrollViewRef | null>(null);
    const [contentHeightHint, setContentHeightHint] = useState(0);

    const handleContentLayout = useCallback((event: LayoutChangeEvent) => {
      const nextHeight = Math.max(0, event.nativeEvent.layout.height);
      setContentHeightHint((prev) => (Math.abs(nextHeight - prev) > 0.5 ? nextHeight : prev));
    }, []);

    useImperativeHandle(
      ref,
      () => ({
        scrollToBottom(animated = false) {
          void nativeRef.current?.scrollToBottom?.(animated);
        },
        stopFollowing() {
          void nativeRef.current?.stopFollowing?.();
        },
        scrollToOffset(offsetY: number, animated = false) {
          void nativeRef.current?.scrollToOffset?.(offsetY, animated);
        },
        async startJitterProbe(targetTestId: string) {
          await nativeRef.current?.startJitterProbe?.(targetTestId);
        },
        async stopJitterProbe() {
          const result = await nativeRef.current?.stopJitterProbe?.();
          return result ?? EMPTY_JITTER_REPORT;
        },
      }),
      [],
    );

    const handleChatScroll = useCallback(
      (event: NativeSyntheticEvent<ChatScrollEventPayload>) => {
        onScroll?.(wrapScrollEvent(event));
      },
      [onScroll],
    );

    const handleChatScrollBeginDrag = useCallback(
      (event: NativeSyntheticEvent<ChatScrollEventPayload>) => {
        onScrollBeginDrag?.(wrapScrollEvent(event));
      },
      [onScrollBeginDrag],
    );

    const handleChatScrollEndDrag = useCallback(
      (event: NativeSyntheticEvent<ChatScrollEventPayload>) => {
        onScrollEndDrag?.(wrapScrollEvent(event));
      },
      [onScrollEndDrag],
    );

    const handleChatMomentumScrollBegin = useCallback(
      (event: NativeSyntheticEvent<ChatScrollEventPayload>) => {
        onMomentumScrollBegin?.(wrapScrollEvent(event));
      },
      [onMomentumScrollBegin],
    );

    const handleChatMomentumScrollEnd = useCallback(
      (event: NativeSyntheticEvent<ChatScrollEventPayload>) => {
        onMomentumScrollEnd?.(wrapScrollEvent(event));
      },
      [onMomentumScrollEnd],
    );

    const handlePinnedToBottomChange = useCallback(
      (event: NativeSyntheticEvent<ChatPinnedToBottomChangePayload>) => {
        onPinnedToBottomChange?.(Boolean(event.nativeEvent.pinned));
      },
      [onPinnedToBottomChange],
    );

    const handleChatContentSizeChange = useCallback(
      (event: NativeSyntheticEvent<ChatContentSizeChangePayload>) => {
        onContentSizeChange?.(event.nativeEvent.width, event.nativeEvent.height);
      },
      [onContentSizeChange],
    );

    const mergedHostStyle = useMemo(
      () => (NATIVE_HOST_STYLE ? [style, NATIVE_HOST_STYLE] : style),
      [style],
    );

    const mergedContentStyle = useMemo(
      () => [contentContainerStyle, CONTENT_CONTAINER_BASE_STYLE],
      [contentContainerStyle],
    );

    return (
      <NativeChatScrollView
        ref={nativeRef}
        sessionKey={sessionKey}
        followEpoch={followEpoch}
        followAnimated={followAnimated}
        detachEpoch={detachEpoch}
        topInset={topInset}
        bottomInset={bottomInset}
        nearBottomThreshold={nearBottomThreshold}
        scrollEnabled={scrollEnabled}
        showsVerticalScrollIndicator={showsVerticalScrollIndicator}
        contentHeightHint={contentHeightHint}
        jitterProbeTargetId={jitterProbeTargetId}
        style={mergedHostStyle}
        testID={testID}
        nativeID={nativeID}
        onLayout={onLayout}
        onChatScroll={onScroll ? handleChatScroll : undefined}
        onChatScrollBeginDrag={onScrollBeginDrag ? handleChatScrollBeginDrag : undefined}
        onChatScrollEndDrag={onScrollEndDrag ? handleChatScrollEndDrag : undefined}
        onChatMomentumScrollBegin={onMomentumScrollBegin ? handleChatMomentumScrollBegin : undefined}
        onChatMomentumScrollEnd={onMomentumScrollEnd ? handleChatMomentumScrollEnd : undefined}
        onPinnedToBottomChange={onPinnedToBottomChange ? handlePinnedToBottomChange : undefined}
        onChatContentSizeChange={onContentSizeChange ? handleChatContentSizeChange : undefined}
      >
        <View collapsable={false} style={mergedContentStyle} onLayout={handleContentLayout}>
          {children}
        </View>
      </NativeChatScrollView>
    );
  },
);
