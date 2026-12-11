/**
 * Pure deterministic scroll-reconciliation state machine for top-down ChatScrollView.
 *
 * Mirrored 1:1 in ios/ChatScrollView.swift and android/.../ChatScrollView.kt so the exact
 * coordinate math (all 5 cases: row expand/collapse, bottom-pinned streaming, top prepend,
 * initial/switch open, keyboard topInset) can be exhaustively unit-tested in JS.
 */

export interface ScrollGeometry {
  viewportHeight: number;
  contentHeight: number;
  topInset: number;
  bottomInset: number;
  /** iOS UIScrollView uses negative minOffsetY = -topInset; Android ScrollView uses minOffsetY = 0 with padded content. */
  negativeTopInset: boolean;
}

export interface ScrollBounds {
  minOffsetY: number;
  maxOffsetY: number;
}

export function computeScrollBounds(geometry: ScrollGeometry): ScrollBounds {
  const viewportHeight = Math.max(0, geometry.viewportHeight);
  const contentHeight = Math.max(0, geometry.contentHeight);
  const topInset = Math.max(0, geometry.topInset);
  const bottomInset = Math.max(0, geometry.bottomInset);

  if (geometry.negativeTopInset) {
    const minOffsetY = -topInset;
    const maxOffsetY = Math.max(minOffsetY, contentHeight + bottomInset - viewportHeight);
    return { minOffsetY, maxOffsetY };
  }

  const totalHeight = topInset + contentHeight + bottomInset;
  return {
    minOffsetY: 0,
    maxOffsetY: Math.max(0, totalHeight - viewportHeight),
  };
}

export function clampOffsetY(offsetY: number, bounds: ScrollBounds): number {
  return Math.min(bounds.maxOffsetY, Math.max(bounds.minOffsetY, offsetY));
}

export function distanceFromBottom(offsetY: number, geometry: ScrollGeometry): number {
  const { maxOffsetY } = computeScrollBounds(geometry);
  return Math.max(0, maxOffsetY - offsetY);
}

export function distanceFromTop(offsetY: number, geometry: ScrollGeometry): number {
  const { minOffsetY } = computeScrollBounds(geometry);
  return Math.max(0, offsetY - minOffsetY);
}

export function isOffsetNearBottom(
  offsetY: number,
  geometry: ScrollGeometry,
  threshold: number,
): boolean {
  return distanceFromBottom(offsetY, geometry) <= Math.max(0, threshold);
}

export interface LayoutReconcileInput {
  geometry: ScrollGeometry;
  currentOffsetY: number;
  pinnedToBottom: boolean;
  hasInitialPositioned: boolean;
  isUserInteracting: boolean;
  /** Change in anchor row's minY inside contentChild since the last layout pass (0 when no prepend/above-viewport growth). */
  anchorDeltaY: number;
  /** Change in topInset since the last layout pass (Android pads contentChild, so offsetY shifts by topInsetDelta when detached). */
  topInsetDelta: number;
}

export interface LayoutReconcileResult {
  nextOffsetY: number;
  didChangeOffset: boolean;
  hasInitialPositioned: boolean;
}

const EPSILON = 0.25;

/**
 * Single synchronous reconciliation rule executed inside layoutSubviews() / onLayout.
 *
 * - Pinned to bottom (streaming, initial open, conversation switch): keep offsetY at maxOffsetY.
 * - Detached + anchorDeltaY != 0 (older history prepend / above-viewport image load): shift offsetY by +anchorDeltaY.
 * - Detached + Android topInsetDelta != 0: shift offsetY by +topInsetDelta so reading position stays locked.
 * - Detached + expanding/collapsing a row at or below the anchor row: anchorDeltaY === 0 -> NO-OP (0 px header drift).
 */
export function reconcileLayoutOffset(input: LayoutReconcileInput): LayoutReconcileResult {
  const { geometry, currentOffsetY, pinnedToBottom, isUserInteracting } = input;
  const bounds = computeScrollBounds(geometry);

  if (geometry.viewportHeight <= 0 || geometry.contentHeight <= 0) {
    return {
      nextOffsetY: currentOffsetY,
      didChangeOffset: false,
      hasInitialPositioned: input.hasInitialPositioned,
    };
  }

  if (pinnedToBottom) {
    if (isUserInteracting) {
      return {
        nextOffsetY: currentOffsetY,
        didChangeOffset: false,
        hasInitialPositioned: input.hasInitialPositioned,
      };
    }
    const targetY = bounds.maxOffsetY;
    const needsMove = !input.hasInitialPositioned || Math.abs(currentOffsetY - targetY) > EPSILON;
    return {
      nextOffsetY: needsMove ? targetY : currentOffsetY,
      didChangeOffset: needsMove,
      hasInitialPositioned: true,
    };
  }

  // Detached (user reading history or expanded a row):
  const insetCompensation = geometry.negativeTopInset ? 0 : input.topInsetDelta;
  const totalDelta = input.anchorDeltaY + insetCompensation;
  if (Math.abs(totalDelta) > EPSILON) {
    const targetY = clampOffsetY(currentOffsetY + totalDelta, bounds);
    return {
      nextOffsetY: targetY,
      didChangeOffset: Math.abs(targetY - currentOffsetY) > EPSILON,
      hasInitialPositioned: true,
    };
  }

  // Clamp only if content shrunk so currentOffsetY is now past the valid range (when not dragging/bouncing).
  if (!isUserInteracting) {
    if (currentOffsetY > bounds.maxOffsetY + EPSILON) {
      return {
        nextOffsetY: bounds.maxOffsetY,
        didChangeOffset: true,
        hasInitialPositioned: true,
      };
    }
    if (currentOffsetY < bounds.minOffsetY - EPSILON) {
      return {
        nextOffsetY: bounds.minOffsetY,
        didChangeOffset: true,
        hasInitialPositioned: true,
      };
    }
  }

  return {
    nextOffsetY: currentOffsetY,
    didChangeOffset: false,
    hasInitialPositioned: true,
  };
}

/**
 * Decide whether a user scroll gesture should clear pinnedToBottom synchronously on the UI thread.
 * Any upward movement (offsetY decreasing below maxOffsetY - 1) while dragging immediately disarms
 * pinning so a subsequent streaming frame can never yank the user back down.
 */
export function shouldDisarmPinOnUserScroll(input: {
  pinnedToBottom: boolean;
  isUserInteracting: boolean;
  previousOffsetY: number;
  currentOffsetY: number;
  geometry: ScrollGeometry;
  threshold: number;
}): boolean {
  if (!input.pinnedToBottom || !input.isUserInteracting) {
    return false;
  }
  const movedUp = input.currentOffsetY < input.previousOffsetY - 0.5;
  if (movedUp && distanceFromBottom(input.currentOffsetY, input.geometry) > 2) {
    return true;
  }
  return !isOffsetNearBottom(input.currentOffsetY, input.geometry, input.threshold);
}

export interface RowVerticalSpan {
  minY: number;
  maxY: number;
}

export interface RowIndexRange {
  start: number;
  end: number;
}

/**
 * O(log N) binary search for the first non-empty row whose maxY exceeds `visibleTop` (in row-list
 * coordinates). Requires monotonically ordered top-down rows (column flex container).
 */
export function findAnchorRowIndex(
  rows: readonly RowVerticalSpan[],
  visibleTop: number,
): number {
  let lo = 0;
  let hi = rows.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (rows[mid].maxY <= visibleTop + 1) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  while (lo < rows.length && rows[lo].maxY - rows[lo].minY <= 0) {
    lo += 1;
  }
  return lo < rows.length ? lo : -1;
}

/**
 * O(log N) visible row index range [start, end) intersecting [windowTop, windowBottom].
 * Mirrored in ios/ChatScrollView.swift for native viewport culling of off-screen rows.
 */
export function computeVisibleRowRange(
  rows: readonly RowVerticalSpan[],
  windowTop: number,
  windowBottom: number,
): RowIndexRange {
  const count = rows.length;
  if (count === 0 || windowBottom <= windowTop) {
    return { start: 0, end: 0 };
  }

  let lo = 0;
  let hi = count;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (rows[mid].maxY <= windowTop) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  const start = lo;

  lo = start;
  hi = count;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (rows[mid].minY < windowBottom) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  const end = lo;

  return { start, end };
}

/**
 * Returns the minimal index ranges to hide and unhide when moving from `prev` to `next`,
 * touching only O(delta) rows per scroll frame.
 */
export function diffVisibleRowRanges(
  prev: RowIndexRange,
  next: RowIndexRange,
): { hide: RowIndexRange[]; show: RowIndexRange[] } {
  const hide: RowIndexRange[] = [];
  const show: RowIndexRange[] = [];

  if (prev.end <= next.start || next.end <= prev.start) {
    if (prev.start < prev.end) hide.push(prev);
    if (next.start < next.end) show.push(next);
    return { hide, show };
  }

  if (prev.start < next.start) {
    hide.push({ start: prev.start, end: next.start });
  } else if (next.start < prev.start) {
    show.push({ start: next.start, end: prev.start });
  }

  if (prev.end > next.end) {
    hide.push({ start: next.end, end: prev.end });
  } else if (next.end > prev.end) {
    show.push({ start: prev.end, end: next.end });
  }

  return { hide, show };
}
