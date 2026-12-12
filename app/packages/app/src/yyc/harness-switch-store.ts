import { create } from "zustand";
import type { PendingPick } from "@/yyc/model-menu-state";

// A model pick that moves a conversation to another harness (yyc/model-menu.tsx): the question asked first,
// the last model used on the previous harness (for 1-tap Undo), and the conversations whose next reply begins
// by summing up what came before (docs/paseo-ui.md).

/** How long a confirmed move waits for its turn before it is forgotten (the person never sent a message). */
export const MOVE_WAITS_MS = 30 * 60_000;

export interface HarnessSwitchQuestion {
  agentId: string;
  /** The model picked, as the menu names it. */
  modelLabel: string;
  /** Makes the pick. */
  confirm: () => void;
}

/**
 * A conversation that moved:
 * - `waiting-for-idle`: picked mid-turn while the OLD harness is still running; waits for the old turn to end first.
 * - `waiting`: idle and armed for the next user turn.
 * - `running`: the new harness's carry-over turn is actively running.
 */
export interface Move {
  phase: "waiting-for-idle" | "waiting" | "running";
  at: number;
  /** Previous model id to restore if the user taps Undo before sending. */
  previousModelId?: string;
}

/** A move after the conversation's turn was seen running or not; `null` once it is over. */
export function moveAfter(move: Move | null, running: boolean, now: number): Move | null {
  if (!move) return null;
  if (move.phase === "waiting-for-idle") {
    if (running) return now - move.at > MOVE_WAITS_MS ? null : move;
    return { ...move, phase: "waiting", at: now };
  }
  if (running) return move.phase === "running" ? move : { ...move, phase: "running" };
  if (move.phase === "running") return null;
  return now - move.at > MOVE_WAITS_MS ? null : move;
}

export const useHarnessSwitchStore = create<{
  question: HarnessSwitchQuestion | null;
  moves: Record<string, Move>;
  pendingPicks: Record<string, PendingPick>;
  ask: (question: HarnessSwitchQuestion) => void;
  answer: (confirmed: boolean) => void;
  setPendingPick: (agentId: string, pick: PendingPick | null) => void;
  recordMove: (agentId: string, opts: { runningNow: boolean; previousModelId?: string }) => void;
  clear: (agentId: string) => void;
  seen: (agentId: string, running: boolean) => void;
}>((set, get) => ({
  question: null,
  moves: {},
  pendingPicks: {},
  ask: (question) => set({ question }),
  setPendingPick: (agentId, pick) =>
    set((state) => {
      const pendingPicks = { ...state.pendingPicks };
      if (pick) pendingPicks[agentId] = pick;
      else delete pendingPicks[agentId];
      return { pendingPicks };
    }),
  answer: (confirmed) => {
    const question = get().question;
    if (!question) return;
    if (!confirmed) {
      set({ question: null });
      return;
    }
    set((state) => ({
      question: null,
      moves: { ...state.moves, [question.agentId]: { phase: "waiting", at: Date.now() } },
    }));
    question.confirm();
  },
  recordMove: (agentId, { runningNow, previousModelId }) =>
    set((state) => ({
      moves: {
        ...state.moves,
        [agentId]: {
          phase: runningNow ? "waiting-for-idle" : "waiting",
          at: Date.now(),
          ...(previousModelId ? { previousModelId } : {}),
        },
      },
    })),
  clear: (agentId) =>
    set((state) => {
      if (!(agentId in state.moves)) return state;
      const moves = { ...state.moves };
      delete moves[agentId];
      return { moves };
    }),
  seen: (agentId, running) => {
    const before = get().moves[agentId] ?? null;
    const after = moveAfter(before, running, Date.now());
    if (after === before) return;
    set((state) => {
      const moves = { ...state.moves };
      if (after) moves[agentId] = after;
      else delete moves[agentId];
      return { moves };
    });
  },
}));
