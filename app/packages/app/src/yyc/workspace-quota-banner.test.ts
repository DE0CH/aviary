import { describe, expect, it } from "vitest";
import type { StreamItem } from "@/types/stream";
import {
  findActiveWorkspaceQuotaErrorId,
  isWorkspaceQuotaError,
} from "./workspace-quota-banner";

describe("isWorkspaceQuotaError", () => {
  it("detects disk quota, EDQUOT, ENOSPC, and quota_exceeded messages", () => {
    expect(isWorkspaceQuotaError("write failed: Disk quota exceeded")).toBe(true);
    expect(isWorkspaceQuotaError("Error: EDQUOT: disk quota exceeded, write")).toBe(true);
    expect(isWorkspaceQuotaError("ENOSPC: no space left on device")).toBe(true);
    expect(isWorkspaceQuotaError("HTTP 507 quota_exceeded")).toBe(true);
    expect(isWorkspaceQuotaError("No space left on device")).toBe(true);
  });

  it("ignores normal messages and unrelated errors", () => {
    expect(isWorkspaceQuotaError(null)).toBe(false);
    expect(isWorkspaceQuotaError(undefined)).toBe(false);
    expect(isWorkspaceQuotaError("Out of memory")).toBe(false);
    expect(isWorkspaceQuotaError("Command exited with code 1")).toBe(false);
  });
});

describe("findActiveWorkspaceQuotaErrorId", () => {
  it("returns the active quota error ID for the current turn and clears on a newer user message", () => {
    const items: StreamItem[] = [
      {
        kind: "user_message",
        id: "u-1",
        text: "save report",
        timestamp: new Date("2026-12-10T10:00:00Z"),
      },
      {
        kind: "notification",
        sourceType: "error",
        id: "err-quota",
        level: "error",
        message: "write /workspace/out.zip: Disk quota exceeded (EDQUOT)",
        timestamp: new Date("2026-12-10T10:00:05Z"),
      },
    ];
    expect(findActiveWorkspaceQuotaErrorId(items)).toBe("err-quota");

    const afterNextTurn: StreamItem[] = [
      ...items,
      {
        kind: "user_message",
        id: "u-2",
        text: "I cleaned it up, try again",
        timestamp: new Date("2026-12-10T10:01:00Z"),
      },
    ];
    expect(findActiveWorkspaceQuotaErrorId(afterNextTurn)).toBeNull();
  });
});
