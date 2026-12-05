/**
 * How something at the bottom of the chat on a phone changes height (Deyao, 2026-11-20, chosen from mocks): its height
 * eases and its content stays pinned to one edge (components/ui/ease-height.tsx), so nothing jumps. The decision for
 * one layout change is here, alone; the animation is the component's.
 */

export type HeightCurve = "ease" | "follow" | "open";

export type HeightMotion =
  | { kind: "set"; to: number }
  | { kind: "timing"; to: number; duration: number }
  | { kind: "spring"; to: number; spring: "follow" | "open" };

export const EASE_DURATION_MS = 240;

/**
 * The follow spring keeps up with a stream without overshoot; the open spring snaps cleanly without
 * overshoot or a long invisible settling tail (which previously bounced scroll on close and delayed
 * unmount/interrupts by several hundred ms).
 */
export const SPRINGS = {
  follow: {
    damping: 26,
    stiffness: 220,
    mass: 1,
    overshootClamping: true,
    restDisplacementThreshold: 0.5,
    restSpeedThreshold: 5,
  },
  open: {
    damping: 28,
    stiffness: 320,
    mass: 1,
    overshootClamping: true,
    restDisplacementThreshold: 0.5,
    restSpeedThreshold: 5,
  },
} as const;

/**
 * Next scroll offset for an inverted chat list holding a growing/shrinking row's header still.
 * Clamps at 0 (no negative rubber-band overscroll on close) and at maxOffset when content/viewport
 * are measured (no rubber-band overscroll past the top of a short conversation).
 */
export function nextAnchoredScrollOffset(input: {
  current: number;
  delta: number;
  contentHeight: number;
  viewportHeight: number;
}): number {
  "worklet";
  const raw = Math.max(0, input.current + input.delta);
  if (input.viewportHeight <= 0 || input.contentHeight <= 0) return raw;
  const maxOffset = Math.max(0, input.contentHeight - input.viewportHeight);
  return Math.min(raw, maxOffset);
}

/**
 * Frame-to-frame height delta for an animated EaseHeight box.
 * When mounted with `fromZero: true`, the rendered height started at 0, so if the reaction first
 * runs after the initial spring tick has already moved `now > 0` (`before === null`), that opening
 * delta (`now - lastReported`) must still be reported so the inverted list anchor does not lose
 * the first 1–5 pt and shift rows above upward.
 */
export function nextHeightDelta(input: {
  now: number;
  before: number | null;
  lastReported: number;
  fromZero: boolean;
}): number {
  "worklet";
  if (input.before === null && !input.fromZero) return 0;
  return input.now - input.lastReported;
}

export interface HeightChange {
  /** The content's height, or 0 for an item that is going. */
  to: number;
  /** Nothing has been shown yet: the first layout. */
  first: boolean;
  /** A new item eases in from zero; otherwise its first layout shows at full height (history, a remount). */
  fromZero: boolean;
  curve: HeightCurve;
  reduceMotion: boolean;
}

export function heightMotion(change: HeightChange): HeightMotion {
  if (change.reduceMotion || (change.first && !change.fromZero)) return { kind: "set", to: change.to };
  if (change.curve === "ease") return { kind: "timing", to: change.to, duration: EASE_DURATION_MS };
  return { kind: "spring", to: change.to, spring: change.curve };
}

export interface Shown<T> {
  item: T;
  leaving: boolean;
}

/**
 * The items to draw: the current ones in order, and one that went kept where it was, marked leaving, so it can ease
 * out before it is dropped (its row says when).
 */
export function withLeaving<T>(shown: Shown<T>[], current: T[], key: (item: T) => string): Shown<T>[] {
  const now = new Map(current.map((item) => [key(item), item]));
  const out: Shown<T>[] = [];
  const placed = new Set<string>();
  let next = 0;
  for (const entry of shown) {
    const k = key(entry.item);
    const still = now.get(k);
    if (still === undefined) {
      out.push({ item: entry.item, leaving: true });
      continue;
    }
    // current items up to and including this one, in their order
    while (next < current.length) {
      const item = current[next++]!;
      const ik = key(item);
      if (placed.has(ik)) continue;
      placed.add(ik);
      out.push({ item, leaving: false });
      if (ik === k) break;
    }
  }
  for (; next < current.length; next++) {
    const item = current[next]!;
    if (!placed.has(key(item))) out.push({ item, leaving: false });
  }
  return out;
}
