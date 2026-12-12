/**
 * Something at the bottom of the chat on a phone that appears, changes height or goes (Deyao, 2026-11-20, chosen from
 * mocks): its height eases and its content stays pinned to one edge, so nothing jumps. Pinned to the bottom (a card),
 * only its top edge moves; pinned to the top (a reply growing as it streams), new lines rise into view as the list
 * makes room. The decision is ease-height-motion.ts; web has no motion (ease-height.web.tsx).
 *
 * Until its first layout the content is in normal flow, so a row that was already there never shows a blank frame;
 * after it, the content is measured in an absolutely placed wrapper and the clip around it animates its height.
 */
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { View, type LayoutChangeEvent, type StyleProp, type ViewStyle } from "react-native";
import Animated, {
  Easing,
  runOnJS,
  useAnimatedReaction,
  useAnimatedStyle,
  useReducedMotion,
  useSharedValue,
  withSpring,
  withTiming,
} from "react-native-reanimated";
import { heightMotion, nextHeightDelta, SPRINGS, type HeightCurve } from "./ease-height-motion";

export interface EaseHeightProps {
  children: ReactNode;
  /** The edge the content stays on while the height changes. */
  pin?: "top" | "bottom";
  curve?: HeightCurve;
  /** A new item eases in from zero; otherwise its first layout shows at full height. */
  fromZero?: boolean;
  /** Ease out to zero, then call onLeft (the owner drops it). */
  leaving?: boolean;
  onLeft?: () => void;
  /** Each frame's change of height, on the UI thread (a list keeps the row's top still with it). Must be a worklet. */
  onHeightDelta?: (delta: number) => void;
  /** Called on JS when an open/close height animation begins or settles. */
  onAnimatingChange?: (animating: boolean) => void;
  /** Return to normal flow (unclipped) once the initial open/arrival animation settles. */
  unclipWhenSettled?: boolean;
  /** Follow measured layout height directly without starting a new spring (e.g. while a nested EaseHeight animates). */
  followLayoutImmediately?: boolean;
  style?: StyleProp<ViewStyle>;
  testID?: string;
}

export function EaseHeight({
  children,
  pin = "bottom",
  curve = "ease",
  fromZero = false,
  leaving = false,
  onLeft,
  onHeightDelta,
  onAnimatingChange,
  unclipWhenSettled = false,
  followLayoutImmediately = false,
  style,
  testID,
}: EaseHeightProps) {
  const reduceMotion = useReducedMotion();
  const height = useSharedValue(0);
  const lastReportedHeight = useSharedValue(0);
  const [clipped, setClipped] = useState(fromZero);
  // Once Reanimated writes a numeric `height` to this Fabric ShadowNode, keep managing height
  // through `height.value` (even after `unclipWhenSettled` turns clipping off) because Fabric's
  // animated-prop commit hook retains the last numeric height when `height` is omitted or "auto".
  const [heightManaged, setHeightManaged] = useState(fromZero);
  const enableClip = () => {
    setClipped(true);
    setHeightManaged(true);
  };
  const first = useRef(true);
  const measuredHeightRef = useRef<number | null>(null);
  const lastTargetRef = useRef<number | null>(null);
  const resizeRafRef = useRef<number | null>(null);
  const leavingRef = useRef(leaving);
  const onLeftRef = useRef(onLeft);
  const onAnimatingChangeRef = useRef(onAnimatingChange);
  const followLayoutRef = useRef(followLayoutImmediately);
  const isAnimatingRef = useRef(false);
  const animGenRef = useRef(0);

  const cancelResizeRaf = () => {
    if (resizeRafRef.current !== null) {
      cancelAnimationFrame(resizeRafRef.current);
      resizeRafRef.current = null;
    }
  };

  onLeftRef.current = onLeft;
  onAnimatingChangeRef.current = onAnimatingChange;
  followLayoutRef.current = followLayoutImmediately;

  const setAnimating = (next: boolean) => {
    if (isAnimatingRef.current === next) return;
    isAnimatingRef.current = next;
    onAnimatingChangeRef.current?.(next);
  };

  const onOpenSettled = (gen: number) => {
    if (gen !== animGenRef.current) return;
    isAnimatingRef.current = false;
    // Always notify false on settle so a pre-locked anchor (e.g. Reduce Motion set-motion) is released.
    onAnimatingChangeRef.current?.(false);
    if (unclipWhenSettled && !leavingRef.current) {
      setClipped(false);
    }
  };

  const onCloseSettled = (gen: number) => {
    if (gen !== animGenRef.current) return;
    isAnimatingRef.current = false;
    if (leavingRef.current) {
      // Unmount first via onLeft() while the list anchor stays held (maintainVisibleContentPosition
      // stays disabled across the unmount commit). Callers with an outer anchor release it on the
      // next frame after unmount; callers without onLeft release immediately.
      if (onLeftRef.current) {
        onLeftRef.current();
      } else {
        onAnimatingChangeRef.current?.(false);
      }
    } else {
      onAnimatingChangeRef.current?.(false);
    }
  };

  const go = (to: number, closing = false) => {
    const target = Math.max(0, to);
    lastTargetRef.current = target;
    const motion = heightMotion({ to: target, first: first.current, fromZero, curve, reduceMotion });
    const wasFirst = first.current;
    first.current = false;
    const gen = ++animGenRef.current;
    const done = closing
      ? (finished?: boolean) => {
          "worklet";
          if (finished) runOnJS(onCloseSettled)(gen);
        }
      : (finished?: boolean) => {
          "worklet";
          if (finished) runOnJS(onOpenSettled)(gen);
        };
    if (motion.kind === "set") {
      height.value = motion.to;
      if (wasFirst && !fromZero) {
        lastReportedHeight.value = motion.to;
      }
      if (closing) {
        onCloseSettled(gen);
      } else {
        onOpenSettled(gen);
      }
    } else if (motion.kind === "timing") {
      setAnimating(true);
      height.value = withTiming(motion.to, { duration: motion.duration, easing: Easing.out(Easing.cubic) }, done);
    } else {
      setAnimating(true);
      height.value = withSpring(motion.to, SPRINGS[motion.spring], done);
    }
  };

  // Mark animating before first paint when opening from zero so the list can pause
  // maintainVisibleContentPosition before the first animated height frame commits.
  useLayoutEffect(() => {
    if (fromZero && !leaving && !reduceMotion) {
      setAnimating(true);
    }
    return () => {
      cancelResizeRaf();
      setAnimating(false);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- mount/unmount lifecycle only
  }, []);

  const onLayout = (event: LayoutChangeEvent) => {
    const nextHeight = event.nativeEvent.layout.height;
    const prevHeight = measuredHeightRef.current;
    measuredHeightRef.current = nextHeight;
    if (leavingRef.current) return;
    if (followLayoutRef.current && !first.current) {
      // A nested EaseHeight is driving the motion; track the measured outer height directly so we
      // don't launch a second cascading spring on every layout tick at 120 Hz, and keep height.value
      // (and row-anchor keepTop deltas) in sync even when the outer wrapper is already unclipped.
      // Release our own animating flag if an outer spring was still in flight so activeAnchorsRef
      // can never leak when animGenRef invalidates its onOpenSettled callback.
      cancelResizeRaf();
      if (isAnimatingRef.current) {
        setAnimating(false);
      }
      animGenRef.current += 1;
      const clamped = Math.max(0, nextHeight);
      lastTargetRef.current = clamped;
      height.value = clamped;
      if (!clipped && !unclipWhenSettled) enableClip();
      return;
    }
    if (unclipWhenSettled && !first.current && !clipped) {
      // Settled unclipped: update height.value directly (without launching an outer spring or
      // emitting a duplicate keepTop delta) so Fabric grows/shrinks with nested content.
      cancelResizeRaf();
      const clamped = Math.max(0, nextHeight);
      lastTargetRef.current = clamped;
      lastReportedHeight.value = clamped;
      height.value = clamped;
      return;
    }
    if (
      !first.current &&
      prevHeight !== null &&
      Math.abs(nextHeight - prevHeight) < 0.5 &&
      !isAnimatingRef.current &&
      resizeRafRef.current === null
    ) {
      return;
    }
    if (!first.current && !reduceMotion) {
      // Coalesce multi-pass Fabric onLayout ticks (e.g. QuestionFormCard switching questions
      // while MarkdownRenderer remeasures) into a single spring on the next animation frame so
      // transient intermediate measurements never launch competing opposite-direction springs.
      setAnimating(true);
      if (resizeRafRef.current === null) {
        resizeRafRef.current = requestAnimationFrame(() => {
          resizeRafRef.current = null;
          if (leavingRef.current) return;
          const latest = measuredHeightRef.current;
          if (latest === null) return;
          const target = Math.max(0, latest);
          if (
            Math.abs(target - height.value) < 0.5 &&
            (lastTargetRef.current === null || Math.abs(target - lastTargetRef.current) < 0.5)
          ) {
            setAnimating(false);
            return;
          }
          go(target);
          if (!clipped && !unclipWhenSettled) enableClip();
        });
      }
      return;
    }
    go(nextHeight);
    if (!clipped && !unclipWhenSettled) enableClip();
  };

  useLayoutEffect(() => {
    const wasLeaving = leavingRef.current;
    leavingRef.current = leaving;
    let closeRaf: number | null = null;
    if (leaving) {
      cancelResizeRaf();
      if (!clipped && measuredHeightRef.current !== null) {
        // Re-clip from the exact settled height before springing closed.
        const start = Math.max(0, measuredHeightRef.current);
        lastReportedHeight.value = start;
        height.value = start;
        enableClip();
      }
      // Defer frame 1 of the close spring by one animation frame so Fabric commits
      // maintainVisibleContentPosition=undefined (set synchronously on tap) before any height
      // shrink reaches RCTScrollViewComponentView — matching how opens wait for onLayout.
      if (reduceMotion) {
        go(0, true);
      } else {
        setAnimating(true);
        closeRaf = requestAnimationFrame(() => {
          closeRaf = null;
          if (leavingRef.current) {
            go(0, true);
          }
        });
      }
    } else if (wasLeaving && measuredHeightRef.current !== null) {
      // Interrupted mid-close (re-opened before unmount): immediately reverse from current height.
      go(measuredHeightRef.current, false);
    }
    return () => {
      if (closeRaf !== null) {
        cancelAnimationFrame(closeRaf);
      }
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- runs when leaving toggles
  }, [leaving]);

  useEffect(() => {
    if (!leaving && unclipWhenSettled && !first.current && !isAnimatingRef.current && clipped) {
      setClipped(false);
    }
  }, [clipped, leaving, unclipWhenSettled]);

  const clipStyle = useAnimatedStyle(
    () => (heightManaged ? { height: Math.max(0, height.value) } : {}),
    [heightManaged],
  );

  useAnimatedReaction(
    () => Math.max(0, height.value),
    (now, before) => {
      const delta = nextHeightDelta({
        now,
        before,
        lastReported: lastReportedHeight.value,
        fromZero,
      });
      lastReportedHeight.value = now;
      if (onHeightDelta && delta !== 0) onHeightDelta(delta);
    },
    [fromZero, onHeightDelta],
  );
  return (
    <Animated.View
      style={[clipped ? CLIP : UNCLIPPED, style, clipStyle]}
      pointerEvents={leaving ? "none" : "auto"}
      testID={testID}
    >
      <View
        collapsable={false}
        onLayout={onLayout}
        style={heightManaged ? (pin === "top" ? PINNED_TOP : PINNED_BOTTOM) : null}
      >
        {children}
      </View>
    </Animated.View>
  );
}

const CLIP = { overflow: "hidden" } as const;
const UNCLIPPED = { overflow: "visible" } as const;
const PINNED_TOP = { position: "absolute", left: 0, right: 0, top: 0 } as const;
const PINNED_BOTTOM = { position: "absolute", left: 0, right: 0, bottom: 0 } as const;
