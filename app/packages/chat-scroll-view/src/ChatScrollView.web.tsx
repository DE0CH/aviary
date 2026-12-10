import React, { forwardRef, useImperativeHandle } from "react";
import { ScrollView } from "react-native";
import type { ChatJitterProbeReport, ChatScrollViewHandle, ChatScrollViewProps } from "./types";

const EMPTY_REPORT: ChatJitterProbeReport = {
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

/** Web fallback so web builds and SSR can safely import @getpaseo/chat-scroll-view without native modules. */
export const ChatScrollView = forwardRef<ChatScrollViewHandle, ChatScrollViewProps>(
  function ChatScrollViewWeb(
    {
      style,
      contentContainerStyle,
      scrollEnabled = true,
      showsVerticalScrollIndicator = true,
      testID,
      nativeID,
      onLayout,
      onContentSizeChange,
      children,
    },
    ref,
  ) {
    useImperativeHandle(
      ref,
      () => ({
        scrollToBottom() {},
        stopFollowing() {},
        scrollToOffset() {},
        async startJitterProbe() {},
        async stopJitterProbe() {
          return EMPTY_REPORT;
        },
      }),
      [],
    );

    return (
      <ScrollView
        style={style}
        contentContainerStyle={contentContainerStyle}
        scrollEnabled={scrollEnabled}
        showsVerticalScrollIndicator={showsVerticalScrollIndicator}
        testID={testID}
        nativeID={nativeID}
        onLayout={onLayout}
        onContentSizeChange={onContentSizeChange}
      >
        {children}
      </ScrollView>
    );
  },
);
