import { describe, expect, it } from "vitest";
import {
  heightMotion,
  nextAnchoredScrollOffset,
  nextHeightDelta,
  SPRINGS,
  withLeaving,
} from "./ease-height-motion";

describe("heightMotion", () => {
  const base = { to: 120, first: false, fromZero: false, curve: "ease" as const, reduceMotion: false };

  it("eases a change of height over 240 ms", () => {
    expect(heightMotion(base)).toEqual({ kind: "timing", to: 120, duration: 240 });
  });

  it("shows a row that was already there at its height at once (history, a remount)", () => {
    expect(heightMotion({ ...base, first: true })).toEqual({ kind: "set", to: 120 });
  });

  it("eases a new row in from zero when asked to", () => {
    expect(heightMotion({ ...base, first: true, fromZero: true })).toEqual({ kind: "timing", to: 120, duration: 240 });
  });

  it("follows on the follow spring and opens on the open spring", () => {
    expect(heightMotion({ ...base, curve: "follow" })).toEqual({ kind: "spring", to: 120, spring: "follow" });
    expect(heightMotion({ ...base, curve: "open" })).toEqual({ kind: "spring", to: 120, spring: "open" });
  });

  it("sets every height at once with Reduce Motion on", () => {
    expect(heightMotion({ ...base, reduceMotion: true })).toEqual({ kind: "set", to: 120 });
    expect(heightMotion({ ...base, to: 0, reduceMotion: true })).toEqual({ kind: "set", to: 0 });
  });
});

describe("withLeaving", () => {
  const key = (s: string) => s;

  it("keeps an item that went, marked leaving, where it was", () => {
    const shown = [
      { item: "a", leaving: false },
      { item: "b", leaving: false },
      { item: "c", leaving: false },
    ];
    expect(withLeaving(shown, ["a", "c"], key)).toEqual([
      { item: "a", leaving: false },
      { item: "b", leaving: true },
      { item: "c", leaving: false },
    ]);
  });

  it("adds new items and takes back one that returns", () => {
    const shown = [{ item: "a", leaving: true }];
    expect(withLeaving(shown, ["a", "b"], key)).toEqual([
      { item: "a", leaving: false },
      { item: "b", leaving: false },
    ]);
  });

  it("keeps the newest copy of an item that is still there", () => {
    const shown = [{ item: { id: "a", v: 1 }, leaving: false }];
    expect(withLeaving(shown, [{ id: "a", v: 2 }], (x) => x.id)).toEqual([{ item: { id: "a", v: 2 }, leaving: false }]);
  });
});

describe("SPRINGS", () => {
  it("clamps overshoot and settles cleanly without a long sub-pixel tail", () => {
    expect(SPRINGS.open.overshootClamping).toBe(true);
    expect(SPRINGS.follow.overshootClamping).toBe(true);
    expect(SPRINGS.open.restDisplacementThreshold).toBeGreaterThanOrEqual(0.5);
    expect(SPRINGS.open.restSpeedThreshold).toBeGreaterThanOrEqual(5);
  });
});

describe("nextAnchoredScrollOffset", () => {
  it("adds delta inside scrollable bounds", () => {
    expect(
      nextAnchoredScrollOffset({
        current: 120,
        delta: 45,
        contentHeight: 2000,
        viewportHeight: 800,
      }),
    ).toBe(165);
  });

  it("never scrolls negative when closing near the bottom", () => {
    expect(
      nextAnchoredScrollOffset({
        current: 10,
        delta: -40,
        contentHeight: 2000,
        viewportHeight: 800,
      }),
    ).toBe(0);
  });

  it("clamps to maxOffset on short conversations so it never enters rubber-band overscroll", () => {
    expect(
      nextAnchoredScrollOffset({
        current: 0,
        delta: 180,
        contentHeight: 500,
        viewportHeight: 800,
      }),
    ).toBe(0);
    expect(
      nextAnchoredScrollOffset({
        current: 0,
        delta: 180,
        contentHeight: 900,
        viewportHeight: 800,
      }),
    ).toBe(100);
  });

  it("falls back to non-negative clamping when viewport or content is not yet measured", () => {
    expect(
      nextAnchoredScrollOffset({
        current: 0,
        delta: 80,
        contentHeight: 0,
        viewportHeight: 0,
      }),
    ).toBe(80);
    expect(
      nextAnchoredScrollOffset({
        current: 50,
        delta: 30,
        contentHeight: 0,
        viewportHeight: 800,
      }),
    ).toBe(80);
  });
});

describe("nextHeightDelta", () => {
  it("reports the initial opening tick when fromZero is true even if before is null", () => {
    expect(
      nextHeightDelta({
        now: 4.5,
        before: null,
        lastReported: 0,
        fromZero: true,
      }),
    ).toBe(4.5);
    expect(
      nextHeightDelta({
        now: 0,
        before: null,
        lastReported: 0,
        fromZero: true,
      }),
    ).toBe(0);
  });

  it("ignores the initial mount height when fromZero is false", () => {
    expect(
      nextHeightDelta({
        now: 120,
        before: null,
        lastReported: 0,
        fromZero: false,
      }),
    ).toBe(0);
  });

  it("reports subsequent deltas relative to lastReported", () => {
    expect(
      nextHeightDelta({
        now: 42,
        before: 18,
        lastReported: 18,
        fromZero: true,
      }),
    ).toBe(24);
    expect(
      nextHeightDelta({
        now: 10,
        before: 42,
        lastReported: 42,
        fromZero: true,
      }),
    ).toBe(-32);
  });
});
