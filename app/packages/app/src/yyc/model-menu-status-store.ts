import { create } from "zustand";

/**
 * Unavailable-model state published by the lazy-loaded model menu so the composer can
 * visually disable Send and show the inline error line (hidden while the menu is expanded)
 * without pulling the model menu chunk into the entry bundle.
 */
export interface UnavailableModelStatus {
  modelId: string;
  message: string;
  menuOpen: boolean;
}

export const useModelMenuStatusStore = create<{
  byAgent: Record<string, UnavailableModelStatus>;
  setStatus: (agentId: string, status: UnavailableModelStatus | null) => void;
}>((set) => ({
  byAgent: {},
  setStatus: (agentId, status) =>
    set((state) => {
      const prev = state.byAgent[agentId] ?? null;
      if (
        prev === status ||
        (prev !== null &&
          status !== null &&
          prev.modelId === status.modelId &&
          prev.message === status.message &&
          prev.menuOpen === status.menuOpen)
      ) {
        return state;
      }
      const next = { ...state.byAgent };
      if (status) next[agentId] = status;
      else delete next[agentId];
      return { byAgent: next };
    }),
}));

export function useUnavailableModelStatus(agentId: string | null | undefined): UnavailableModelStatus | null {
  return useModelMenuStatusStore((state) => (agentId ? (state.byAgent[agentId] ?? null) : null));
}
