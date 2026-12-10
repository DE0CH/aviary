import { describe, expect, it } from "vitest";
import { isOomRestartMessage } from "./oom-restart-divider";

describe("isOomRestartMessage", () => {
  it("matches current and historical Tier-2 OOM messages in English and Chinese", () => {
    expect(
      isOomRestartMessage(
        "Out of memory — sandbox restarted cleanly · Workspace & history intact.",
      ),
    ).toBe(true);
    expect(
      isOomRestartMessage("記憶體不足 — 沙盒已自動重新啟動，工作區與對話紀錄保持完整。"),
    ).toBe(true);
    expect(
      isOomRestartMessage(
        "This task ran out of the computer's memory, so the reply is incomplete. Please try a smaller step.",
      ),
    ).toBe(true);
    expect(
      isOomRestartMessage("這次工作用盡了電腦的記憶體，回覆未能完成。請把工作拆細一點再試。"),
    ).toBe(true);
    expect(isOomRestartMessage("turn failed: run.oom")).toBe(true);
  });

  it("ignores unrelated errors and empty strings", () => {
    expect(isOomRestartMessage(null)).toBe(false);
    expect(isOomRestartMessage(undefined)).toBe(false);
    expect(isOomRestartMessage("")).toBe(false);
    expect(isOomRestartMessage("The reply failed. Please try again.")).toBe(false);
    expect(isOomRestartMessage("Disk quota exceeded")).toBe(false);
  });
});
