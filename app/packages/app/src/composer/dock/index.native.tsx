import { ComposerDockBackground } from "./internal/background";
export { ComposerDockBackground } from "./internal/background";
export { ComposerFullscreenBody, ComposerFullscreenFooter } from "./internal/fullscreen";
import { ScrollView } from "@/components/ui/scroll-view";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { useIsCompactFormFactor } from "@/constants/layout";
import { HEADER_INNER_HEIGHT } from "@/constants/layout";
import { resolveContentMaxWidth, useAppSettings } from "@/hooks/use-settings";
import { KeyboardTranslateView, useKeyboardShift } from "@/keyboard/shift";
import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from "react";
import { View, type LayoutChangeEvent, type ViewProps, StyleSheet } from "react-native";
import { StyleSheet as ThemedStyleSheet } from "react-native-unistyles";
import Animated, {
  Easing,
  runOnJS,
  useAnimatedReaction,
  useAnimatedStyle,
  useSharedValue,
  withTiming,
  type AnimatedProps,
  type SharedValue,
} from "react-native-reanimated";
import {
  resolveCenteredClearance,
  resolveComposerSlotCapacity,
  updateComposerCapacity,
  type ComposerCapacity,
} from "./internal/capacity";

const FULLSCREEN_OPEN_MS = 240;
const FULLSCREEN_CLOSE_MS = 210;

const ViewportSizing = createContext<SharedValue<ComposerCapacity | undefined> | null>(null);

interface ComposerViewportProps extends ViewProps {
  bottomInset?: number;
  centered?: boolean;
  viewportHeightShared?: SharedValue<number>;
}

/** Measure the stationary space below the header, outside keyboard translation. */
function ComposerViewport({
  children,
  onLayout,
  bottomInset = 0,
  centered = false,
  viewportHeightShared,
  ...props
}: ComposerViewportProps) {
  const measuredHeight = useSharedValue(0);
  const sizing = useSharedValue<ComposerCapacity | undefined>(undefined);
  const { layoutShift, bottomInset: safeAreaBottom } = useKeyboardShift();
  useAnimatedReaction(
    () => ({
      height: measuredHeight.value,
      bottomInset,
      safeAreaBottom: safeAreaBottom.value,
      keyboardShift: layoutShift.value,
      centered,
    }),
    (geometry) => {
      if (geometry.height <= 0) return;
      sizing.value = updateComposerCapacity(sizing.value, geometry);
    },
    [],
  );
  const measureViewport = useCallback(
    (event: LayoutChangeEvent) => {
      const h = event.nativeEvent.layout.height;
      measuredHeight.value = h;
      if (viewportHeightShared) viewportHeightShared.value = h;
      onLayout?.(event);
    },
    [measuredHeight, onLayout, viewportHeightShared],
  );

  return (
    <View testID="composer-viewport" {...props} onLayout={measureViewport} collapsable={false}>
      <ViewportSizing.Provider value={sizing}>{children}</ViewportSizing.Provider>
    </View>
  );
}

/** Bound the complete composer (including its controls), not just the text input. */
function ComposerViewportContent({
  style,
  fullscreen = false,
  ...props
}: AnimatedProps<ViewProps> & { fullscreen?: boolean }) {
  const compact = useIsCompactFormFactor();
  const sizing = useContext(ViewportSizing);
  if (!sizing) throw new Error("ComposerViewportContent requires ComposerViewport");
  const constraint = useAnimatedStyle(() => ({
    // Only viewport changes and keyboard start/end events trigger layout. Motion
    // stays in KeyboardTranslateView and never changes this constraint per frame.
    maxHeight: resolveComposerSlotCapacity(sizing.value, { compact, fullscreen }),
  }));

  return (
    <Animated.View testID="composer-viewport-content" {...props} style={[style, constraint]} />
  );
}

/** The keyboard only needs to move a centered form once it reaches the form's resting bottom. */
function useCenteredClearance(safeAreaBottom: number) {
  const [viewportHeight, setViewportHeight] = useState(0);
  const [formBottom, setFormBottom] = useState(0);
  const measureViewport = useCallback((event: LayoutChangeEvent) => {
    setViewportHeight(event.nativeEvent.layout.height);
  }, []);
  const measureForm = useCallback((event: LayoutChangeEvent) => {
    const { y, height } = event.nativeEvent.layout;
    setFormBottom(y + height);
  }, []);
  return {
    value: resolveCenteredClearance({ viewportHeight, safeAreaBottom, formBottom }),
    measureViewport,
    measureForm,
  };
}

interface ComposerDockProps {
  children: [ReactNode, ReactNode, ReactNode?];
  centered?: boolean;
  /**
   * Fullscreen is a layout mode of the same mounted composer: the slot smoothly
   * expands over the stationary viewport and owns keyboard clearance continuously
   * with one animated paddingBottom, while the editor remains mounted and focused.
   */
  fullscreen?: boolean;
}

/** The stationary viewport, translated surface, and bounded composer are one owner. */
export function ComposerDock({
  children: [content, composer, overlay],
  centered = false,
  fullscreen = false,
}: ComposerDockProps) {
  const insets = useSafeAreaInsets();
  const { shift } = useKeyboardShift();
  const contentMaxWidth = resolveContentMaxWidth(useAppSettings().settings);
  const centeredClearance = useCenteredClearance(insets.bottom);

  const viewportHeight = useSharedValue(0);
  const inlineComposerHeight = useSharedValue(140);
  const fullscreenProgress = useSharedValue(fullscreen ? 1 : 0);
  const [overlayActive, setOverlayActive] = useState(fullscreen);

  useEffect(() => {
    if (fullscreen) {
      setOverlayActive(true);
      fullscreenProgress.value = withTiming(1, {
        duration: FULLSCREEN_OPEN_MS,
        easing: Easing.out(Easing.cubic),
      });
    } else if (overlayActive) {
      fullscreenProgress.value = withTiming(
        0,
        {
          duration: FULLSCREEN_CLOSE_MS,
          easing: Easing.out(Easing.cubic),
        },
        (finished) => {
          if (finished) {
            runOnJS(setOverlayActive)(false);
          }
        },
      );
    }
  }, [fullscreen, fullscreenProgress, overlayActive]);

  const measureInlineComposer = useCallback(
    (event: LayoutChangeEvent) => {
      if (!fullscreen && !overlayActive) {
        const h = event.nativeEvent.layout.height;
        if (h > 0) inlineComposerHeight.value = h;
      }
    },
    [fullscreen, inlineComposerHeight, overlayActive],
  );

  // Single continuous UI-thread animation for fullscreen top expansion & keyboard bottom padding.
  const animatedFullscreenSlot = useAnimatedStyle(() => {
    if (!overlayActive) {
      return {};
    }
    const p = fullscreenProgress.value;
    const vh = viewportHeight.value;
    const inlineH = Math.max(inlineComposerHeight.value, 120);
    const startTop = vh > 0 ? Math.max(0, vh - inlineH - shift.value) : 0;
    return {
      top: startTop * (1 - p),
      paddingTop: insets.top * p,
      paddingBottom: insets.bottom + shift.value,
      paddingLeft: insets.left * p,
      paddingRight: insets.right * p,
    };
  }, [insets.bottom, insets.left, insets.right, insets.top, overlayActive]);

  // Continuous keyboard bottom padding for centered fullscreen forms as well.
  const animatedCenteredFullscreenPadding = useAnimatedStyle(() => {
    if (!fullscreen) return {};
    return {
      paddingTop: insets.top,
      paddingBottom: insets.bottom + shift.value,
      paddingLeft: insets.left,
      paddingRight: insets.right,
    };
  }, [fullscreen, insets.bottom, insets.left, insets.right, insets.top]);

  // Preserve the existing centered form's visual balance on tablets.
  const bottomInset = centered && !fullscreen ? HEADER_INNER_HEIGHT + 24 : 0;

  if (centered) {
    // Same tree in both modes. Fullscreen stops centering and translating, hides the
    // setup fields, and lets the composer slot take the whole stationary viewport.
    return (
      <ComposerViewport
        style={
          fullscreen
            ? dockStyles.viewport
            : [dockStyles.centeredViewport, { paddingBottom: bottomInset }]
        }
        bottomInset={bottomInset}
        centered
        viewportHeightShared={viewportHeight}
        onLayout={centeredClearance.measureViewport}
      >
        <KeyboardTranslateView
          style={
            fullscreen ? dockStyles.surface : [dockStyles.centered, { maxWidth: contentMaxWidth }]
          }
          enabled={!fullscreen}
          bottomClearance={centeredClearance.value}
          onLayout={centeredClearance.measureForm}
        >
          <ComposerViewportContent
            style={fullscreen ? dockStyles.surface : dockStyles.composer}
            fullscreen={fullscreen}
          >
            <ScrollView
              style={fullscreen ? dockStyles.hiddenSetup : dockStyles.setup}
              keyboardShouldPersistTaps="handled"
            >
              {content}
            </ScrollView>
            <ComposerViewportContent
              style={fullscreen ? dockStyles.surface : dockStyles.centeredComposer}
              fullscreen={fullscreen}
            >
              <Animated.View
                style={
                  fullscreen
                    ? [dockStyles.surface, animatedCenteredFullscreenPadding]
                    : dockStyles.composer
                }
              >
                <View style={fullscreen ? themedStyles.fullscreenComposer : dockStyles.composer}>
                  {composer}
                </View>
              </Animated.View>
            </ComposerViewportContent>
          </ComposerViewportContent>
          {overlay}
        </KeyboardTranslateView>
      </ComposerViewport>
    );
  }

  return (
    <ComposerViewport style={dockStyles.viewport} viewportHeightShared={viewportHeight}>
      <KeyboardTranslateView style={dockStyles.surface} enabled={!overlayActive}>
        <View
          testID="composer-dock-content"
          collapsable={false}
          style={dockStyles.content}
          pointerEvents="box-none"
        >
          {/* A responder ancestor intercepts native scroll drags on Android Fabric.
              Only unclaimed background touches may reach this sibling. */}
          <ComposerDockBackground style={StyleSheet.absoluteFill} />
          <View style={dockStyles.content} pointerEvents="box-none">
            {content}
          </View>
        </View>
        <ComposerViewportContent
          style={
            overlayActive
              ? [dockStyles.fullscreenSlot, animatedFullscreenSlot]
              : dockStyles.composer
          }
          fullscreen={overlayActive}
          onLayout={measureInlineComposer}
        >
          <View
            style={
              overlayActive
                ? themedStyles.fullscreenComposer
                : [dockStyles.composer, { paddingBottom: insets.bottom }]
            }
          >
            {composer}
          </View>
        </ComposerViewportContent>
        {overlay}
      </KeyboardTranslateView>
    </ComposerViewport>
  );
}

// Plain React Native styles: these land on Reanimated views, which must not carry
// theme-driven Unistyles (docs/unistyles.md). The content width arrives inline.
const dockStyles = StyleSheet.create({
  viewport: { flex: 1, overflow: "hidden" },
  surface: { flex: 1 },
  content: { flex: 1, justifyContent: "flex-end" },
  composer: { width: "100%", flexShrink: 1 },
  fullscreenSlot: { position: "absolute", top: 0, left: 0, right: 0, bottom: 0 },
  centeredViewport: { flex: 1, alignItems: "center", justifyContent: "center" },
  centered: { flexShrink: 1, width: "100%" },
  // Reserve the composer's own capped height before the setup scroll view shrinks.
  centeredComposer: { width: "100%", flexShrink: 0 },
  setup: { flexGrow: 0, flexShrink: 1, minHeight: 0 },
  hiddenSetup: { display: "none" },
});

// The fullscreen composer paints its own surface, including under the safe areas.
const themedStyles = ThemedStyleSheet.create((theme) => ({
  fullscreenComposer: {
    flex: 1,
    justifyContent: "flex-end",
    backgroundColor: theme.colors.surface1,
  },
}));
