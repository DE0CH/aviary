import { describe, expect, it } from "vitest";
import { formatRollbackTime, parseRollbackMessage } from "./rollback-divider";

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
