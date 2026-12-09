import { describe, expect, it } from "vitest";
import { useModelMenuStatusStore } from "./model-menu-status-store";

describe("model-menu-status-store", () => {
  it("tracks unavailable model status per agent, toggles menuOpen, and clears cleanly", () => {
    const store = useModelMenuStatusStore.getState();
    store.setStatus("a1", {
      modelId: "google/gemini-4-carbon",
      message: "Gemini 4 Carbon 太貴，已停用。請選擇其他模型繼續對話。",
      menuOpen: false,
    });
    expect(useModelMenuStatusStore.getState().byAgent.a1).toEqual({
      modelId: "google/gemini-4-carbon",
      message: "Gemini 4 Carbon 太貴，已停用。請選擇其他模型繼續對話。",
      menuOpen: false,
    });

    // Expanding the menu updates menuOpen so the composer hides the error line while keeping Send disabled
    store.setStatus("a1", {
      modelId: "google/gemini-4-carbon",
      message: "Gemini 4 Carbon 太貴，已停用。請選擇其他模型繼續對話。",
      menuOpen: true,
    });
    expect(useModelMenuStatusStore.getState().byAgent.a1?.menuOpen).toBe(true);

    // Picking a valid model clears the entry
    store.setStatus("a1", null);
    expect(useModelMenuStatusStore.getState().byAgent.a1).toBeUndefined();
  });
});
