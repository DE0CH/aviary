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
