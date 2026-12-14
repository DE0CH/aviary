import { create } from "zustand";
import { api } from "@/yyc/api";

export type OAuthProviderId = "google" | "claude";

export interface OAuthAccountSummary {
  provider: OAuthProviderId;
  connected: boolean;
  email?: string;
  plan?: string;
  showInModelSelector: boolean;
  connectedAt?: string | null;
}

export interface OrgModelSummary {
  value: string;
  label?: string;
  harness?: string;
  provider?: string;
}

interface AccountsApiResponse {
  accounts: OAuthAccountSummary[];
  orgName?: string;
  orgModels?: OrgModelSummary[];
}

export interface OAuthStartResult {
  authorizeUrl: string;
  state: string;
  mode: "redirect" | "callback_paste";
}

export interface ConnectAccountInput {
  email: string;
  plan?: string;
  refreshToken: string;
  showInModelSelector?: boolean;
}

interface AccountsStoreState {
  loaded: boolean;
  loading: boolean;
  error: string | null;
  accounts: OAuthAccountSummary[];
  orgName: string;
  orgModels: OrgModelSummary[];
  refresh: () => Promise<void>;
  ensureLoaded: () => void;
  connect: (provider: OAuthProviderId, input: ConnectAccountInput) => Promise<void>;
  startOAuth: (provider: OAuthProviderId) => Promise<OAuthStartResult>;
  exchangeOAuth: (provider: OAuthProviderId, state: string, callbackUrl: string) => Promise<void>;
  setShowInModelSelector: (provider: OAuthProviderId, show: boolean) => Promise<void>;
  disconnect: (provider: OAuthProviderId) => Promise<void>;
}

const DEFAULT_ACCOUNTS: OAuthAccountSummary[] = [
  { provider: "google", connected: false, showInModelSelector: true },
  { provider: "claude", connected: false, showInModelSelector: true },
];

export function oauthProviderForHarness(harness: string): OAuthProviderId | null {
  if (harness === "antigravity") return "google";
  if (harness === "claude") return "claude";
  return null;
}

export function visiblePersonalAccountForHarness(
  accounts: readonly OAuthAccountSummary[],
  harness: string,
): OAuthAccountSummary | null {
  const provider = oauthProviderForHarness(harness);
  if (!provider) return null;
  const account = accounts.find((entry) => entry.provider === provider);
  if (!account || !account.connected || !account.showInModelSelector) return null;
  return account;
}

export const useAccountsStore = create<AccountsStoreState>((set, get) => ({
  loaded: false,
  loading: false,
  error: null,
  accounts: DEFAULT_ACCOUNTS,
  orgName: "",
  orgModels: [],

  async refresh() {
    if (get().loading) return;
    set({ loading: true, error: null });
    try {
      const res = await api<AccountsApiResponse>("/api/jarvis/accounts", { method: "GET" });
      set({
        loaded: true,
        loading: false,
        error: null,
        accounts: Array.isArray(res?.accounts) && res.accounts.length > 0 ? res.accounts : DEFAULT_ACCOUNTS,
        orgName: typeof res?.orgName === "string" ? res.orgName : "",
        orgModels: Array.isArray(res?.orgModels) ? res.orgModels : [],
      });
    } catch (err) {
      set({
        loaded: true,
        loading: false,
        error: err instanceof Error ? err.message : "Could not load accounts",
      });
    }
  },

  ensureLoaded() {
    const state = get();
    if (!state.loaded && !state.loading) {
      void state.refresh();
    }
  },

  async connect(provider, input) {
    const updated = await api<OAuthAccountSummary>(`/api/jarvis/accounts/${provider}`, {
      method: "PUT",
      body: JSON.stringify({
        email: input.email.trim(),
        plan: input.plan?.trim() ?? "",
        refreshToken: input.refreshToken.trim(),
        showInModelSelector: input.showInModelSelector ?? true,
      }),
    });
    set((state) => ({
      accounts: state.accounts.map((entry) => (entry.provider === provider ? updated : entry)),
      error: null,
    }));
  },

  async startOAuth(provider) {
    return api<OAuthStartResult>(`/api/jarvis/accounts/${provider}/oauth/start`, {
      method: "GET",
    });
  },

  async exchangeOAuth(provider, oauthState, callbackUrl) {
    const updated = await api<OAuthAccountSummary>(`/api/jarvis/accounts/${provider}/oauth/exchange`, {
      method: "POST",
      body: JSON.stringify({
        state: oauthState,
        callbackUrl: callbackUrl.trim(),
      }),
    });
    set((state) => ({
      accounts: state.accounts.map((entry) => (entry.provider === provider ? updated : entry)),
      error: null,
    }));
  },

  async setShowInModelSelector(provider, show) {
    // Optimistically update the switch, then persist.
    const previous = get().accounts;
    set({
      accounts: previous.map((entry) =>
        entry.provider === provider ? { ...entry, showInModelSelector: show } : entry,
      ),
    });
    try {
      const updated = await api<OAuthAccountSummary>(`/api/jarvis/accounts/${provider}`, {
        method: "PATCH",
        body: JSON.stringify({ showInModelSelector: show }),
      });
      set((state) => ({
        accounts: state.accounts.map((entry) => (entry.provider === provider ? updated : entry)),
        error: null,
      }));
    } catch (err) {
      set({
        accounts: previous,
        error: err instanceof Error ? err.message : "Could not update account preference",
      });
    }
  },

  async disconnect(provider) {
    const updated = await api<OAuthAccountSummary>(`/api/jarvis/accounts/${provider}`, {
      method: "DELETE",
    });
    set((state) => ({
      accounts: state.accounts.map((entry) => (entry.provider === provider ? updated : entry)),
      error: null,
    }));
  },
}));
