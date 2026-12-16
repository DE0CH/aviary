import { describe, expect, it } from "vitest";
import { formatRollbackTime, isRollbackRecoveryMessage, parseRollbackMessage } from "./rollback-divider";

describe("isRollbackRecoveryMessage", () => {
  it("matches structured <rollback-recovery> and legacy system-notice replays only", () => {
    expect(
      isRollbackRecoveryMessage(
        '<rollback-recovery checkpoint="2026-12-16T06:38:00Z">\n[System notice: Restored to checkpoint 06:38 after host failure]\n\ncontinue\n</rollback-recovery>',
      ),
    ).toBe(true);
    expect(
      isRollbackRecoveryMessage(
        "[System notice: Restored to checkpoint 06:38 after host failure; external actions between 06:38 and now may already have succeeded — verify git/CI/external state before retrying side effects.]\n\ncontinue",
      ),
    ).toBe(true);
    expect(isRollbackRecoveryMessage("continue")).toBe(false);
    expect(isRollbackRecoveryMessage(null)).toBe(false);
  });
});

describe("formatRollbackTime", () => {
  it("formats valid ISO timestamps to HH:MM and rejects empty/invalid inputs", () => {
    const out = formatRollbackTime("2026-12-09T14:05:00Z");
    expect(out).toMatch(/^\d{2}:\d{2}$/);
    expect(formatRollbackTime(null)).toBeNull();
    expect(formatRollbackTime(undefined)).toBeNull();
    expect(formatRollbackTime("not-a-date")).toBeNull();
  });
});

describe("parseRollbackMessage", () => {
  it("matches rollback error messages and extracts ISO checkpoint timestamp", () => {
    expect(parseRollbackMessage("Host interrupted — rolled back to checkpoint 2026-12-11T09:10:00Z")).toEqual({
      matched: true,
      takenAt: "2026-12-11T09:10:00Z",
    });
    expect(parseRollbackMessage("主機中斷 — 已回復至先前檢查點。")).toEqual({
      matched: true,
      takenAt: null,
    });
    expect(parseRollbackMessage("Out of memory — sandbox restarted cleanly")).toBeNull();
  });
});
