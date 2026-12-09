import { useEffect, useState } from "react";
import { api } from "@/yyc/api";
import { setProductName } from "@/yyc/product";

export interface RetiredModel {
  id: string;
  label: string;
  message?: string;
}

export interface Me {
  firstName: string | null;
  /** Sharing exists (sandbox mode); a Jarvis 4 session's local mode has none. */
  sharing: boolean;
  /**
   * People start conversations here. False on a deployment that starts every conversation itself (Jarvis 4: each
   * session started in the Jarvis 4 app is one conversation; hermit's `conversations.peopleCreate`): no New chat.
   */
  newConversations: boolean;
  /**
   * People delete and restore conversations here. False on a deployment that ends every conversation itself (Jarvis 4:
   * a retired session's conversation goes with it; hermit's `conversations.peopleDelete`): no Delete, no Recently
   * deleted.
   */
  conversationDelete: boolean;
  /**
   * The server takes a text message sent during a reply into the running turn (pigeon's `midTurn`; aviary magpie M7).
   * False (a server from before that): such a message waits in the composer's queue until the reply ends.
   */
  midTurn: boolean;
  /**
   * People pick each conversation's model and thinking level (pigeon's `modelPick`; hermit's
   * `conversations.peoplePickModel`). False: the model menu shows the choice and changes nothing.
   */
  modelPick: boolean;
  /**
   * The conversation shows a question to the person and a wait on the person as a card (pigeon's `personCards`;
   * hermit's `features.personCards`; yyc/person-cards.tsx). False: those rows are left out.
   */
  personCards: boolean;
  /**
   * Personal project folders with shared context (pigeon's `projects`; hermit's `features.projects`).
   */
  projects: boolean;
  /**
   * Previously offered models that existing conversations may still reference, keyed by model id.
   */
  retiredModels: Readonly<Record<string, RetiredModel>>;
}

const EMPTY_RETIRED: Readonly<Record<string, RetiredModel>> = {};

const DEFAULT_ME: Me = {
  firstName: null,
  sharing: true,
  newConversations: true,
  conversationDelete: true,
  midTurn: false,
  modelPick: false,
  personCards: false,
  projects: false,
  retiredModels: EMPTY_RETIRED,
};
let loadedMe: Me | null = null;

let mePromise: Promise<Me> | null = null;

interface MeBody {
  firstName?: unknown;
  sharing?: unknown;
  newConversations?: unknown;
  conversationDelete?: unknown;
  product?: unknown;
  midTurn?: unknown;
  modelPick?: unknown;
  personCards?: unknown;
  projects?: unknown;
  retiredModels?: unknown;
}

function parseRetiredModels(raw: unknown): Readonly<Record<string, RetiredModel>> {
  if (!Array.isArray(raw) || raw.length === 0) return EMPTY_RETIRED;
  const out: Record<string, RetiredModel> = {};
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    if (typeof rec.id !== "string" || !rec.id || typeof rec.label !== "string" || !rec.label) continue;
    const message = typeof rec.message === "string" && rec.message.trim() ? rec.message.trim() : undefined;
    out[rec.id] = message ? { id: rec.id, label: rec.label, message } : { id: rec.id, label: rec.label };
  }
  return Object.keys(out).length > 0 ? out : EMPTY_RETIRED;
}

/** What the server's answer says: what it offers stays on unless it says no, what is new stays off unless it says yes. */
export function meOf(body: MeBody | null | undefined): Me {
  return {
    firstName: typeof body?.firstName === "string" ? body.firstName : null,
    sharing: body?.sharing !== false,
    newConversations: body?.newConversations !== false,
    conversationDelete: body?.conversationDelete !== false,
    midTurn: body?.midTurn === true,
    modelPick: body?.modelPick === true,
    personCards: body?.personCards === true,
    projects: body?.projects === true,
    retiredModels: parseRetiredModels(body?.retiredModels),
  };
}

/** GET /api/jarvis/me (the router answers it in sandbox mode, the server in local mode), loaded once. */
function loadMe(): Promise<Me> {
  mePromise ??= Promise.race([
    api<MeBody>("/api/jarvis/me")
      .then((body) => {
        setProductName(body?.product);
        loadedMe = meOf(body);
        return loadedMe;
      })
      .catch(() => DEFAULT_ME),
    new Promise<Me>((resolve) => setTimeout(() => resolve(DEFAULT_ME), 3000)),
  ]);
  return mePromise;
}

function loadFirstName(): Promise<string | null> {
  return loadMe().then((me) => me.firstName);
}

/** Whether to offer sharing: true until the server says otherwise. */
export function useSharingAvailable(): boolean {
  const [sharing, setSharing] = useState(true);
  useEffect(() => {
    let live = true;
    void loadMe().then((me) => {
      if (live) setSharing(me.sharing);
    });
    return () => {
      live = false;
    };
  }, []);
  return sharing;
}

/** Whether people pick a conversation's model and thinking level: false until the server says so (`modelPick`). */
export function useModelPickAvailable(): boolean {
  const [available, setAvailable] = useState(loadedMe?.modelPick ?? false);
  useEffect(() => {
    let live = true;
    void loadMe().then((me) => {
      if (live) setAvailable(me.modelPick);
    });
    return () => {
      live = false;
    };
  }, []);
  return available;
}

/** Retired model labels and messages reported by `/api/jarvis/me`, keyed by model id. */
export function useRetiredModels(): Readonly<Record<string, RetiredModel>> {
  const [retired, setRetired] = useState<Readonly<Record<string, RetiredModel>>>(
    loadedMe?.retiredModels ?? EMPTY_RETIRED,
  );
  useEffect(() => {
    let live = true;
    void loadMe().then((me) => {
      if (live) setRetired(me.retiredModels);
    });
    return () => {
      live = false;
    };
  }, []);
  return retired;
}

/** Whether the conversation shows the question and wait cards: false until the server says so (`personCards`). */
export function usePersonCardsAvailable(): boolean {
  const [available, setAvailable] = useState(loadedMe?.personCards ?? false);
  useEffect(() => {
    let live = true;
    void loadMe().then((me) => {
      if (live) setAvailable(me.personCards);
    });
    return () => {
      live = false;
    };
  }, []);
  return available;
}

/** Whether personal project folders are enabled: false until the server says so (`projects`). */
export function useProjectsAvailable(): boolean {
  const [available, setAvailable] = useState(loadedMe?.projects ?? false);
  useEffect(() => {
    let live = true;
    void loadMe().then((me) => {
      if (live) setAvailable(me.projects);
    });
    return () => {
      live = false;
    };
  }, []);
  return available;
}

/** Whether people start conversations here: true until the server says otherwise (yyc/me.ts `newConversations`). */
export function useNewConversationsAvailable(): boolean {
  const [available, setAvailable] = useState(loadedMe?.newConversations ?? true);
  useEffect(() => {
    let live = true;
    void loadMe().then((me) => {
      if (live) setAvailable(me.newConversations);
    });
    return () => {
      live = false;
    };
  }, []);
  return available;
}

/** Whether people delete conversations here: true until the server says otherwise (`conversationDelete`). */
export function useConversationDeleteAvailable(): boolean {
  const [available, setAvailable] = useState(loadedMe?.conversationDelete ?? true);
  useEffect(() => {
    let live = true;
    void loadMe().then((me) => {
      if (live) setAvailable(me.conversationDelete);
    });
    return () => {
      live = false;
    };
  }, []);
  return available;
}

/** Whether a text message sent during a reply joins it: false until the server says so (yyc/me.ts `midTurn`). */
export function useMidTurnAvailable(): boolean {
  const [available, setAvailable] = useState(loadedMe?.midTurn ?? false);
  useEffect(() => {
    let live = true;
    void loadMe().then((me) => {
      if (live) setAvailable(me.midTurn);
    });
    return () => {
      live = false;
    };
  }, []);
  return available;
}

/** The same, read outside React (a keyboard action): true until `/api/jarvis/me` has answered otherwise. */
export function newConversationsAvailable(): boolean {
  void loadMe();
  return loadedMe?.newConversations ?? true;
}

/** undefined until the answer is in (the greeting stays blank meanwhile, so it never swaps), then the name or null. */
export function useFirstName(): string | null | undefined {
  const [firstName, setFirstName] = useState<string | null | undefined>(undefined);
  useEffect(() => {
    let live = true;
    void loadFirstName().then((name) => {
      if (live) setFirstName(name);
    });
    return () => {
      live = false;
    };
  }, []);
  return firstName;
}
