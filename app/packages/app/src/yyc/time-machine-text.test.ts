import { describe, expect, it } from "vitest";
import {
  formatRemainingDuration,
  formatThawClock,
  shouldShowTimeMachineCard,
} from "./time-machine-text";

describe("shouldShowTimeMachineCard", () => {
  it("returns false when not frozen", () => {
    expect(shouldShowTimeMachineCard(null, true)).toBe(false);
    expect(shouldShowTimeMachineCard(undefined, false)).toBe(false);
  });

  it("stays quiet for idle auto-freeze without until or detail", () => {
    expect(
      shouldShowTimeMachineCard({ since: new Date("2026-12-02T10:00:00Z"), until: null, detail: null }, false),
    ).toBe(false);
  });

  it("shows card when frozen during an active turn", () => {
    expect(
      shouldShowTimeMachineCard({ since: null, until: null, detail: null }, true),
    ).toBe(true);
  });

  it("shows card when frozen with a scheduled thaw time or detail", () => {
    expect(
      shouldShowTimeMachineCard(
        { since: null, until: new Date("2026-12-02T12:00:00Z"), detail: null },
        false,
      ),
    ).toBe(true);
    expect(
      shouldShowTimeMachineCard(
        { since: null, until: null, detail: "DE0CH/aviary run #99" },
        false,
      ),
    ).toBe(true);
  });
});

describe("formatRemainingDuration", () => {
  const now = new Date("2026-12-02T10:00:00Z");

  it("returns null when until is in the past", () => {
    expect(formatRemainingDuration(new Date("2026-12-02T09:59:00Z"), "en", now)).toBeNull();
  });

  it("formats sub-minute, minutes, and hours in en and zh-HK", () => {
    expect(formatRemainingDuration(new Date("2026-12-02T10:00:30Z"), "en", now)).toBe("<1m");
    expect(formatRemainingDuration(new Date("2026-12-02T10:00:30Z"), "zh-HK", now)).toBe("少於 1 分鐘");
    expect(formatRemainingDuration(new Date("2026-12-02T10:14:00Z"), "en", now)).toBe("~14m");
    expect(formatRemainingDuration(new Date("2026-12-02T10:14:00Z"), "zh-HK", now)).toBe("約 14 分鐘");
    expect(formatRemainingDuration(new Date("2026-12-02T12:00:00Z"), "en", now)).toBe("~2h");
    expect(formatRemainingDuration(new Date("2026-12-02T12:00:00Z"), "zh-HK", now)).toBe("約 2 小時");
    expect(formatRemainingDuration(new Date("2026-12-02T12:10:00Z"), "en", now)).toBe("~2h 10m");
    expect(formatRemainingDuration(new Date("2026-12-02T12:10:00Z"), "zh-HK", now)).toBe("約 2 小時 10 分鐘");
  });
});

describe("formatThawClock", () => {
  it("formats same-day and different-day timestamps", () => {
    const now = new Date("2026-12-02T10:00:00Z");
    const same = formatThawClock(new Date("2026-12-02T11:30:00Z"), "en-GB", now);
    const next = formatThawClock(new Date("2026-12-03T11:30:00Z"), "en-GB", now);
    expect(same).toContain("30");
    expect(next.length).toBeGreaterThan(same.length);
  });
});
