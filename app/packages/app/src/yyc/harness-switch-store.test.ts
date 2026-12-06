import { describe, expect, it } from "vitest";
import { MOVE_WAITS_MS, moveAfter, useHarnessSwitchStore, type Move } from "./harness-switch-store";

describe("a conversation moved to another harness", () => {
  const waiting: Move = { phase: "waiting", at: 1_000 };

  it("is summed up during its next turn, and only that one", () => {
    expect(moveAfter(null, true, 2_000)).toBeNull();
    expect(moveAfter(waiting, false, 2_000)).toBe(waiting);
    const running = moveAfter(waiting, true, 2_000);
    expect(running).toEqual({ phase: "running", at: 1_000 });
    expect(moveAfter(running, true, 3_000)).toBe(running);
    expect(moveAfter(running, false, 4_000)).toBeNull();
  });

  it("is forgotten when no message follows", () => {
    expect(moveAfter(waiting, false, 1_000 + MOVE_WAITS_MS + 1)).toBeNull();
  });

  it("is made only on Continue", () => {
    const picks: string[] = [];
    const store = useHarnessSwitchStore;
    store.getState().ask({ agentId: "a1", modelLabel: "MiMo", confirm: () => picks.push("a1") });
    store.getState().answer(false);
    expect(picks).toEqual([]);
    expect(store.getState().question).toBeNull();
    expect(store.getState().moves.a1).toBeUndefined();

    store.getState().ask({ agentId: "a1", modelLabel: "MiMo", confirm: () => picks.push("a1") });
    store.getState().answer(true);
    expect(picks).toEqual(["a1"]);
    expect(store.getState().moves.a1?.phase).toBe("waiting");
    store.getState().seen("a1", true);
    expect(store.getState().moves.a1?.phase).toBe("running");
    store.getState().seen("a1", false);
    expect(store.getState().moves.a1).toBeUndefined();
  });

  it("handles mid-turn switch without firing on the old running turn, and clears on revert", () => {
    const store = useHarnessSwitchStore;
    store.getState().recordMove("a2", { runningNow: true, previousModelId: "gemini-4-neon" });
    expect(store.getState().moves.a2?.phase).toBe("waiting-for-idle");
    // Old turn is still running -> stays waiting-for-idle (never prematurely flips to running)
    store.getState().seen("a2", true);
    expect(store.getState().moves.a2?.phase).toBe("waiting-for-idle");
    // Old turn finishes -> arms as waiting for the next user turn
    store.getState().seen("a2", false);
    expect(store.getState().moves.a2?.phase).toBe("waiting");
    // New turn starts -> running
    store.getState().seen("a2", true);
    expect(store.getState().moves.a2?.phase).toBe("running");
    // New turn finishes -> cleared
    store.getState().seen("a2", false);
    expect(store.getState().moves.a2).toBeUndefined();

    // Reverting before send clears the pending move immediately
    store.getState().recordMove("a3", { runningNow: false, previousModelId: "gemini-4-neon" });
    expect(store.getState().moves.a3?.phase).toBe("waiting");
    store.getState().clear("a3");
    expect(store.getState().moves.a3).toBeUndefined();
  });
});
