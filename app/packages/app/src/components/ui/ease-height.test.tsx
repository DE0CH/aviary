/**
 * @vitest-environment jsdom
 */
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

interface RecordedAnimation {
  kind: "spring" | "timing";
  to: number;
  done?: (finished?: boolean) => void;
}

const animState = vi.hoisted(() => ({
  animations: [] as RecordedAnimation[],
  lastOnLayout: null as null | ((e: { nativeEvent: { layout: { height: number } } }) => void),
  lastOuterStyle: null as unknown,
  lastInnerStyle: null as unknown,
  sharedValues: [] as Array<{ value: number }>,
  reduceMotion: false,
}));

vi.mock("react-native", () => ({
  View: ({
    children,
    onLayout,
    style,
    testID,
  }: React.PropsWithChildren<{
    onLayout?: (e: { nativeEvent: { layout: { height: number } } }) => void;
    style?: unknown;
    testID?: string;
  }>) => {
    if (onLayout) {
      animState.lastOnLayout = onLayout;
      animState.lastInnerStyle = style;
    }
    return React.createElement("div", { "data-testid": testID }, children);
  },
}));

vi.mock("react-native-reanimated", () => ({
  default: {
    View: ({
      children,
      style,
      testID,
      pointerEvents,
    }: React.PropsWithChildren<{ style?: unknown; testID?: string; pointerEvents?: string }>) => {
      animState.lastOuterStyle = style;
      return React.createElement(
        "div",
        { "data-testid": testID, "data-pointer-events": pointerEvents },
        children,
      );
    },
  },
  Easing: { out: (x: unknown) => x, cubic: {} },
  runOnJS: <T extends (...args: unknown[]) => unknown>(fn: T) => fn,
  useAnimatedReaction: () => {},
  useAnimatedStyle: (fn: () => unknown) => fn(),
  useReducedMotion: () => animState.reduceMotion,
  useSharedValue: (initial: number) => {
    const sv = { value: initial };
    animState.sharedValues.push(sv);
    return sv;
  },
  withSpring: (to: number, _cfg: unknown, done?: (finished?: boolean) => void) => {
    animState.animations.push({ kind: "spring", to, done });
    return to;
  },
  withTiming: (to: number, _cfg: unknown, done?: (finished?: boolean) => void) => {
    animState.animations.push({ kind: "timing", to, done });
    return to;
  },
}));

vi.stubGlobal("React", React);
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

import { EaseHeight } from "./ease-height-native";

describe("EaseHeight (native)", () => {
  let container: HTMLElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    animState.animations = [];
    animState.lastOnLayout = null;
    animState.lastOuterStyle = null;
    animState.lastInnerStyle = null;
    animState.sharedValues = [];
    animState.reduceMotion = false;
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  const flushRaf = () =>
    act(async () => {
      await new Promise((resolve) => requestAnimationFrame(() => resolve(undefined)));
    });

  it("reverses smoothly when re-opened mid-close without firing onLeft", async () => {
    const onLeft = vi.fn();
    const animatingChanges: boolean[] = [];

    act(() => {
      root.render(
        <EaseHeight
          pin="top"
          curve="open"
          fromZero
          leaving={false}
          onLeft={onLeft}
          onAnimatingChange={(a) => animatingChanges.push(a)}
          testID="details"
        >
          <span>body</span>
        </EaseHeight>,
      );
    });
    expect(animatingChanges).toEqual([true]);

    // First layout measures 180px and springs open
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 180 } } });
    });
    expect(animState.animations).toHaveLength(1);
    expect(animState.animations[0]?.to).toBe(180);

    // User taps to close mid-open (before open animation finishes)
    act(() => {
      root.render(
        <EaseHeight
          pin="top"
          curve="open"
          fromZero
          leaving
          onLeft={onLeft}
          onAnimatingChange={(a) => animatingChanges.push(a)}
          testID="details"
        >
          <span>body</span>
        </EaseHeight>,
      );
    });
    await flushRaf();
    expect(animState.animations).toHaveLength(2);
    expect(animState.animations[1]?.to).toBe(0);
    // Still continuously animating (anchor stayed locked)
    expect(animatingChanges).toEqual([true]);
    expect(container.querySelector('[data-testid="details"]')?.getAttribute("data-pointer-events")).toBe(
      "none",
    );

    const closeAnim = animState.animations[1]!;

    // User taps again to re-open mid-close!
    act(() => {
      root.render(
        <EaseHeight
          pin="top"
          curve="open"
          fromZero
          leaving={false}
          onLeft={onLeft}
          onAnimatingChange={(a) => animatingChanges.push(a)}
          testID="details"
        >
          <span>body</span>
        </EaseHeight>,
      );
    });
    // Must immediately start springing back to the remembered 180px height
    expect(animState.animations).toHaveLength(3);
    expect(animState.animations[2]?.to).toBe(180);

    // Even if a stale close callback fires (cancelled or racing), onLeft MUST NOT run
    // and animating must stay true until the re-open animation settles.
    act(() => {
      closeAnim.done?.(false);
      closeAnim.done?.(true);
    });
    expect(onLeft).not.toHaveBeenCalled();
    expect(animatingChanges).toEqual([true]);

    // Settling the re-open animation ends animating cleanly
    act(() => {
      animState.animations[2]?.done?.(true);
    });
    expect(animatingChanges.at(-1)).toBe(false);
    expect(onLeft).not.toHaveBeenCalled();
  });

  it("calls onLeft once a close animation finishes undisturbed", async () => {
    const onLeft = vi.fn();

    act(() => {
      root.render(
        <EaseHeight pin="top" curve="open" fromZero leaving={false} onLeft={onLeft}>
          <span>body</span>
        </EaseHeight>,
      );
    });
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 120 } } });
    });
    act(() => {
      animState.animations[0]?.done?.(true);
    });

    act(() => {
      root.render(
        <EaseHeight pin="top" curve="open" fromZero leaving onLeft={onLeft}>
          <span>body</span>
        </EaseHeight>,
      );
    });
    await flushRaf();
    expect(animState.animations[1]?.to).toBe(0);
    act(() => {
      animState.animations[1]?.done?.(true);
    });
    expect(onLeft).toHaveBeenCalledTimes(1);
  });

  it("stops clipping after initial arrival when unclipWhenSettled is true", () => {
    act(() => {
      root.render(
        <EaseHeight pin="top" curve="follow" fromZero unclipWhenSettled>
          <span>live tool row</span>
        </EaseHeight>,
      );
    });
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 40 } } });
    });
    expect(animState.animations).toHaveLength(1);
    act(() => {
      animState.animations[0]?.done?.(true);
    });
    // Subsequent child height changes (e.g. expanding tool details) must NOT trigger an outer spring
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 240 } } });
    });
    expect(animState.animations).toHaveLength(1);
  });

  it("ignores redundant onLayout events with unchanged height once settled", () => {
    const animatingChanges: boolean[] = [];
    act(() => {
      root.render(
        <EaseHeight
          pin="top"
          curve="open"
          fromZero
          leaving={false}
          onAnimatingChange={(a) => animatingChanges.push(a)}
        >
          <span>body</span>
        </EaseHeight>,
      );
    });
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 150 } } });
    });
    act(() => {
      animState.animations[0]?.done?.(true);
    });
    expect(animState.animations).toHaveLength(1);
    expect(animatingChanges).toEqual([true, false]);

    // Same height reported again on a sibling re-render must not start a no-op spring or re-lock anchor
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 150.2 } } });
    });
    expect(animState.animations).toHaveLength(1);
    expect(animatingChanges).toEqual([true, false]);
  });

  it("tracks layout height directly without cascading springs when followLayoutImmediately is true", () => {
    act(() => {
      root.render(
        <EaseHeight pin="top" curve="open" fromZero leaving={false} followLayoutImmediately={false}>
          <span>outer</span>
        </EaseHeight>,
      );
    });
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 120 } } });
    });
    act(() => {
      animState.animations[0]?.done?.(true);
    });
    expect(animState.animations).toHaveLength(1);

    // Child starts animating: outer EaseHeight switches to followLayoutImmediately and tracks directly
    act(() => {
      root.render(
        <EaseHeight pin="top" curve="open" fromZero leaving={false} followLayoutImmediately>
          <span>outer</span>
        </EaseHeight>,
      );
    });
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 165 } } });
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 220 } } });
    });
    // Still only the original 1 spring — no cascading springs spawned on inner layout ticks
    expect(animState.animations).toHaveLength(1);
    expect(animState.sharedValues.at(-2)?.value).toBe(220);
  });

  it("releases animating flag without leaking when followLayoutImmediately interrupts an in-flight spring", () => {
    const animatingChanges: boolean[] = [];
    act(() => {
      root.render(
        <EaseHeight
          pin="top"
          curve="open"
          fromZero
          leaving={false}
          followLayoutImmediately={false}
          onAnimatingChange={(a) => animatingChanges.push(a)}
        >
          <span>outer</span>
        </EaseHeight>,
      );
    });
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 120 } } });
    });
    expect(animatingChanges).toEqual([true]);

    // Nested child starts animating before outer spring settles.
    act(() => {
      root.render(
        <EaseHeight
          pin="top"
          curve="open"
          fromZero
          leaving={false}
          followLayoutImmediately
          onAnimatingChange={(a) => animatingChanges.push(a)}
        >
          <span>outer</span>
        </EaseHeight>,
      );
    });
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 200 } } });
    });
    expect(animatingChanges).toEqual([true, false]);
  });

  it("re-clips from the latest unclipped height when leaving flips true after unclipWhenSettled", async () => {
    const onLeft = vi.fn();
    act(() => {
      root.render(
        <EaseHeight pin="top" curve="open" fromZero unclipWhenSettled leaving={false} onLeft={onLeft}>
          <span>turn</span>
        </EaseHeight>,
      );
    });
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 140 } } });
    });
    act(() => {
      animState.animations[0]?.done?.(true);
    });
    // Settling unclipped removes overflow clipping while keeping height driven by height.value
    // so Fabric updates height immediately when nested children grow instead of freezing at 140.
    expect(animState.lastOuterStyle).toEqual(
      expect.arrayContaining([expect.objectContaining({ overflow: "visible" })]),
    );
    expect(animState.lastInnerStyle).toEqual(expect.objectContaining({ position: "absolute" }));
    // Nested child opens while unclipped: height.value tracks 320 directly without an outer spring
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 320 } } });
    });
    expect(animState.animations).toHaveLength(1);
    expect(animState.sharedValues.at(-2)?.value).toBe(320);

    // Closing starts cleanly from 320 -> 0 and calls onLeft when settled
    act(() => {
      root.render(
        <EaseHeight pin="top" curve="open" fromZero unclipWhenSettled leaving onLeft={onLeft}>
          <span>turn</span>
        </EaseHeight>,
      );
    });
    expect(animState.lastOuterStyle).toEqual(
      expect.arrayContaining([expect.objectContaining({ overflow: "hidden" })]),
    );
    expect(animState.lastInnerStyle).toEqual(expect.objectContaining({ position: "absolute" }));
    await flushRaf();
    expect(animState.animations).toHaveLength(2);
    expect(animState.animations[1]?.to).toBe(0);
    act(() => {
      animState.animations[1]?.done?.(true);
    });
    expect(onLeft).toHaveBeenCalledTimes(1);
  });

  it("coalesces rapid multi-pass onLayout ticks when already mounted into a single spring", async () => {
    const animatingChanges: boolean[] = [];
    act(() => {
      root.render(
        <EaseHeight
          pin="bottom"
          curve="open"
          fromZero
          leaving={false}
          onAnimatingChange={(a) => animatingChanges.push(a)}
        >
          <span>question card</span>
        </EaseHeight>,
      );
    });
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 300 } } });
    });
    act(() => {
      animState.animations[0]?.done?.(true);
    });
    expect(animState.animations).toHaveLength(1);
    expect(animatingChanges).toEqual([true, false]);

    // Switching questions causes a transient 140pt layout pass before Markdown measures 320pt
    act(() => {
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 140 } } });
      animState.lastOnLayout?.({ nativeEvent: { layout: { height: 320 } } });
    });
    // No competing shrink spring launched synchronously before the frame coalesces
    expect(animState.animations).toHaveLength(1);
    expect(animatingChanges).toEqual([true, false, true]);

    await flushRaf();
    expect(animState.animations).toHaveLength(2);
    expect(animState.animations[1]?.to).toBe(320);

    act(() => {
      animState.animations[1]?.done?.(true);
    });
    expect(animatingChanges).toEqual([true, false, true, false]);
  });
});
