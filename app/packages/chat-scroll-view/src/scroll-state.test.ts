import { describe, expect, it } from "vitest";
import {
  computeScrollBounds,
  computeVisibleRowRange,
  diffVisibleRowRanges,
  distanceFromBottom,
  distanceFromTop,
  findAnchorRowIndex,
  isOffsetNearBottom,
  reconcileLayoutOffset,
  shouldDisarmPinOnUserScroll,
  type RowVerticalSpan,
  type ScrollGeometry,
} from "./scroll-state";

function iosGeometry(overrides: Partial<ScrollGeometry> = {}): ScrollGeometry {
  return {
    viewportHeight: 700,
    contentHeight: 2000,
    topInset: 0,
    bottomInset: 0,
    negativeTopInset: true,
    ...overrides,
  };
}

function androidGeometry(overrides: Partial<ScrollGeometry> = {}): ScrollGeometry {
  return {
    viewportHeight: 700,
    contentHeight: 2000,
    topInset: 0,
    bottomInset: 0,
    negativeTopInset: false,
    ...overrides,
  };
}

describe("ChatScrollView scroll-state", () => {
  it("keeps header screen Y at 0 pt drift across every frame of an expanding and collapsing row", () => {
    const headerMinY = 1480; // row inside contentChild (top-down coordinates)
    let offsetY = 1300; // scrolled near bottom, detached on tap
    const initialScreenY = headerMinY - offsetY; // 180 pt

    // Simulate 20 opening frames (0 -> +240 pt) and 20 closing frames (+240 -> 0 pt)
    const deltas = [
      ...Array.from({ length: 20 }, () => 12),
      ...Array.from({ length: 20 }, () => -12),
    ];
    let contentHeight = 2000;
    let maxFrameDrift = 0;

    for (const delta of deltas) {
      contentHeight += delta;
      // Expanding/collapsing a row at or below the anchor never shifts the anchor row's minY
      const result = reconcileLayoutOffset({
        geometry: iosGeometry({ contentHeight }),
        currentOffsetY: offsetY,
        pinnedToBottom: false,
        hasInitialPositioned: true,
        isUserInteracting: false,
        anchorDeltaY: 0,
        topInsetDelta: 0,
      });
      offsetY = result.nextOffsetY;
      const screenY = headerMinY - offsetY;
      maxFrameDrift = Math.max(maxFrameDrift, Math.abs(screenY - initialScreenY));
    }

    expect(maxFrameDrift).toBe(0);
    expect(offsetY).toBe(1300);
  });

  it("keeps short conversations at the top with zero overscroll when expanding an item", () => {
    let offsetY = 0;
    let contentHeight = 180;
    const headerMinY = 60;

    // Expand item from 180 -> 420 (still shorter than 700 pt viewport)
    for (let step = 0; step < 12; step += 1) {
      contentHeight += 20;
      const res = reconcileLayoutOffset({
        geometry: iosGeometry({ contentHeight }),
        currentOffsetY: offsetY,
        pinnedToBottom: false,
        hasInitialPositioned: true,
        isUserInteracting: false,
        anchorDeltaY: 0,
        topInsetDelta: 0,
      });
      offsetY = res.nextOffsetY;
      expect(offsetY).toBe(0);
      expect(headerMinY - offsetY).toBe(60);
    }
  });

  it("synchronously tracks bottom while pinned during streaming growth", () => {
    let offsetY = 1300;
    let contentHeight = 2000;

    for (let frame = 0; frame < 15; frame += 1) {
      contentHeight += 18;
      const res = reconcileLayoutOffset({
        geometry: iosGeometry({ contentHeight }),
        currentOffsetY: offsetY,
        pinnedToBottom: true,
        hasInitialPositioned: true,
        isUserInteracting: false,
        anchorDeltaY: 0,
        topInsetDelta: 0,
      });
      expect(res.didChangeOffset).toBe(true);
      offsetY = res.nextOffsetY;
      expect(distanceFromBottom(offsetY, iosGeometry({ contentHeight }))).toBe(0);
    }
  });

  it("never fights the user's finger when dragging during streaming", () => {
    const res = reconcileLayoutOffset({
      geometry: iosGeometry({ contentHeight: 2120 }),
      currentOffsetY: 1250,
      pinnedToBottom: true,
      hasInitialPositioned: true,
      isUserInteracting: true,
      anchorDeltaY: 0,
      topInsetDelta: 0,
    });
    expect(res.didChangeOffset).toBe(false);
    expect(res.nextOffsetY).toBe(1250);

    expect(
      shouldDisarmPinOnUserScroll({
        pinnedToBottom: true,
        isUserInteracting: true,
        previousOffsetY: 1300,
        currentOffsetY: 1294,
        geometry: iosGeometry({ contentHeight: 2000 }),
        threshold: 32,
      }),
    ).toBe(true);
  });

  it("anchors reading position with 0-frame jump when older history prepends at the top", () => {
    // User is near top (offsetY = 20); anchor row was at minY = 32 (screenY = 12).
    // Prepending 1600 pt of older history shifts anchor row to minY = 1632 (anchorDeltaY = +1600).
    const res = reconcileLayoutOffset({
      geometry: iosGeometry({ contentHeight: 3600 }),
      currentOffsetY: 20,
      pinnedToBottom: false,
      hasInitialPositioned: true,
      isUserInteracting: false,
      anchorDeltaY: 1600,
      topInsetDelta: 0,
    });
    expect(res.didChangeOffset).toBe(true);
    expect(res.nextOffsetY).toBe(1620);
    expect(1632 - res.nextOffsetY).toBe(12); // exact same screen Y!
  });

  it("positions at the bottom on the very first layout pass for a new conversation", () => {
    const res = reconcileLayoutOffset({
      geometry: iosGeometry({ contentHeight: 2400 }),
      currentOffsetY: 0,
      pinnedToBottom: true,
      hasInitialPositioned: false,
      isUserInteracting: false,
      anchorDeltaY: 0,
      topInsetDelta: 0,
    });
    expect(res.didChangeOffset).toBe(true);
    expect(res.hasInitialPositioned).toBe(true);
    expect(res.nextOffsetY).toBe(1700);
  });

  it("handles keyboard topInset cleanly on iOS (long and short chats) and Android", () => {
    // iOS long chat: topInset 0 -> 300 keeps maxOffsetY unchanged (1300), minOffsetY = -300
    const iosLong = iosGeometry({ contentHeight: 2000, topInset: 300 });
    expect(computeScrollBounds(iosLong)).toEqual({ minOffsetY: -300, maxOffsetY: 1300 });
    expect(distanceFromTop(-300, iosLong)).toBe(0);
    expect(isOffsetNearBottom(1280, iosLong, 32)).toBe(true);

    // iOS short chat: topInset 0 -> 300 moves pinned offsetY to -300 so messages stay visible below header
    const iosShort = iosGeometry({ contentHeight: 180, topInset: 300 });
    const resShort = reconcileLayoutOffset({
      geometry: iosShort,
      currentOffsetY: 0,
      pinnedToBottom: true,
      hasInitialPositioned: true,
      isUserInteracting: false,
      anchorDeltaY: 0,
      topInsetDelta: 300,
    });
    expect(resShort.nextOffsetY).toBe(-300);

    // Android detached chat: topInset +300 shifts scrollY by +300 so reading position stays locked
    const androidLong = androidGeometry({ contentHeight: 2000, topInset: 300 });
    const resAndroidDetached = reconcileLayoutOffset({
      geometry: androidLong,
      currentOffsetY: 500,
      pinnedToBottom: false,
      hasInitialPositioned: true,
      isUserInteracting: false,
      anchorDeltaY: 0,
      topInsetDelta: 300,
    });
    expect(resAndroidDetached.nextOffsetY).toBe(800);
  });

  it("clamps offset when collapsing a bottom row shrinks maxOffsetY below currentOffsetY", () => {
    const res = reconcileLayoutOffset({
      geometry: iosGeometry({ contentHeight: 1900 }),
      currentOffsetY: 1300,
      pinnedToBottom: false,
      hasInitialPositioned: true,
      isUserInteracting: false,
      anchorDeltaY: 0,
      topInsetDelta: 0,
    });
    expect(res.didChangeOffset).toBe(true);
    expect(res.nextOffsetY).toBe(1200);
  });

  it("finds anchor row and visible overscan range in O(log N) on long lists", () => {
    const rows: RowVerticalSpan[] = [];
    for (let i = 0; i < 500; i += 1) {
      rows.push({ minY: i * 100, maxY: (i + 1) * 100 });
    }
    // Insert a zero-height row at index 100 boundary
    rows.splice(100, 0, { minY: 10000, maxY: 10000 });

    expect(findAnchorRowIndex(rows, 0)).toBe(0);
    expect(findAnchorRowIndex(rows, 9999)).toBe(101); // skips zero-height row at 100
    expect(findAnchorRowIndex(rows, 49950)).toBe(500);
    expect(findAnchorRowIndex(rows, 50000)).toBe(-1);

    const range = computeVisibleRowRange(rows, 10000, 10700);
    expect(range).toEqual({ start: 101, end: 108 });

    const topRange = computeVisibleRowRange(rows, -500, 350);
    expect(topRange).toEqual({ start: 0, end: 4 });

    const bottomRange = computeVisibleRowRange(rows, 49500, 52000);
    expect(bottomRange).toEqual({ start: 496, end: 501 });
  });

  it("diffs overlapping and disjoint visible ranges with O(delta) transitions", () => {
    // Scroll down by 2 rows
    expect(diffVisibleRowRanges({ start: 10, end: 25 }, { start: 12, end: 27 })).toEqual({
      hide: [{ start: 10, end: 12 }],
      show: [{ start: 25, end: 27 }],
    });
    // Scroll up by 1 row
    expect(diffVisibleRowRanges({ start: 10, end: 25 }, { start: 9, end: 24 })).toEqual({
      hide: [{ start: 24, end: 25 }],
      show: [{ start: 9, end: 10 }],
    });
    // No change
    expect(diffVisibleRowRanges({ start: 10, end: 25 }, { start: 10, end: 25 })).toEqual({
      hide: [],
      show: [],
    });
    // Disjoint jump (e.g. jump to bottom)
    expect(diffVisibleRowRanges({ start: 0, end: 15 }, { start: 480, end: 500 })).toEqual({
      hide: [{ start: 0, end: 15 }],
      show: [{ start: 480, end: 500 }],
    });
  });
});
