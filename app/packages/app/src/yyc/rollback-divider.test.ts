import { describe, expect, it } from "vitest";
import { formatRollbackTime } from "./rollback-divider";

describe("formatRollbackTime", () => {
  it("formats valid ISO timestamps to HH:MM and rejects empty/invalid inputs", () => {
    const out = formatRollbackTime("2026-12-09T14:05:00Z");
    expect(out).toMatch(/^\d{2}:\d{2}$/);
    expect(formatRollbackTime(null)).toBeNull();
    expect(formatRollbackTime(undefined)).toBeNull();
    expect(formatRollbackTime("not-a-date")).toBeNull();
  });
});
