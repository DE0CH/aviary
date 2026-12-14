import { useCallback, useEffect, useState } from "react";
import { Linking, Platform, Pressable, Switch, Text, TextInput, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { SettingsCard, SettingsSection } from "@/components/settings";
import {
  useAccountsStore,
  type OAuthAccountSummary,
  type OAuthProviderId,
} from "@/yyc/accounts-store";

const PROVIDER_META: Record<
  OAuthProviderId,
  { name: string; disconnectedHint: string; planPlaceholder: string }
> = {
  google: {
    name: "Google",
    disconnectedHint: "Use your personal Google AI subscription for Antigravity models.",
    planPlaceholder: "Google AI Ultra (optional)",
  },
  claude: {
    name: "Claude",
    disconnectedHint: "Use your personal Claude subscription for Claude Code models.",
    planPlaceholder: "Claude Max (optional)",
  },
};

function harnessSubtitle(harness?: string, provider?: string): string {
  const h =
    harness === "antigravity"
      ? "Antigravity"
      : harness === "claude"
        ? "Claude Code"
        : harness === "qwen"
          ? "Qwen Code"
          : harness || "Claude Code";
  return provider ? `${h} · ${provider}` : h;
}

export function AccountsSection() {
  const accounts = useAccountsStore((s) => s.accounts);
  const orgName = useAccountsStore((s) => s.orgName);
  const orgModels = useAccountsStore((s) => s.orgModels);
  const error = useAccountsStore((s) => s.error);
  const refresh = useAccountsStore((s) => s.refresh);
  const connect = useAccountsStore((s) => s.connect);
  const startOAuth = useAccountsStore((s) => s.startOAuth);
  const exchangeOAuth = useAccountsStore((s) => s.exchangeOAuth);
  const setShowInModelSelector = useAccountsStore((s) => s.setShowInModelSelector);
  const disconnect = useAccountsStore((s) => s.disconnect);

  const [connectingProvider, setConnectingProvider] = useState<OAuthProviderId | null>(null);
  const [oauthPending, setOauthPending] = useState<{
    provider: OAuthProviderId;
    state: string;
    mode: "redirect" | "callback_paste";
    authorizeUrl: string;
  } | null>(null);
  const [callbackDraft, setCallbackDraft] = useState("");
  const [emailDraft, setEmailDraft] = useState("");
  const [planDraft, setPlanDraft] = useState("");
  const [tokenDraft, setTokenDraft] = useState("");
  const [busyProvider, setBusyProvider] = useState<OAuthProviderId | null>(null);
  const [formError, setFormError] = useState<string | null>(null);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    if (Platform.OS !== "web" || typeof window === "undefined") return;
    const onMessage = (ev: MessageEvent) => {
      if (ev.origin !== window.location.origin) return;
      const data = ev.data as { type?: string; provider?: string; ok?: boolean; message?: string } | null;
      if (data?.type !== "aviary-oauth-complete") return;
      if (data.ok) {
        setOauthPending(null);
        setFormError(null);
        void refresh();
      } else if (data.message) {
        setFormError(data.message);
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [refresh]);

  const openBrowser = useCallback((url: string) => {
    if (Platform.OS === "web" && typeof window !== "undefined") {
      const popup = window.open(url, "aviary-oauth", "popup=yes,width=520,height=680");
      if (!popup) {
        window.location.assign(url);
      }
      return;
    }
    void Linking.openURL(url);
  }, []);

  const handleOpenConnect = useCallback(
    async (provider: OAuthProviderId) => {
      setFormError(null);
      setConnectingProvider(null);
      setOauthPending(null);
      setCallbackDraft("");
      if (provider === "google") {
        setBusyProvider(provider);
        try {
          const started = await startOAuth(provider);
          setOauthPending({
            provider,
            state: started.state,
            mode: started.mode,
            authorizeUrl: started.authorizeUrl,
          });
          openBrowser(started.authorizeUrl);
          return;
        } catch (err) {
          setFormError(err instanceof Error ? err.message : "Could not start Google OAuth.");
          return;
        } finally {
          setBusyProvider(null);
        }
      }
      setConnectingProvider(provider);
      setEmailDraft("");
      setPlanDraft("");
      setTokenDraft("");
    },
    [openBrowser, startOAuth],
  );

  const handleCancelConnect = useCallback(() => {
    setConnectingProvider(null);
    setOauthPending(null);
    setCallbackDraft("");
    setFormError(null);
  }, []);

  const handleSubmitOAuthCallback = useCallback(async () => {
    if (!oauthPending) return;
    if (!callbackDraft.trim()) {
      setFormError("Paste the redirect URL from Google to finish connecting.");
      return;
    }
    setBusyProvider(oauthPending.provider);
    setFormError(null);
    try {
      await exchangeOAuth(oauthPending.provider, oauthPending.state, callbackDraft.trim());
      setOauthPending(null);
      setCallbackDraft("");
    } catch (err) {
      setFormError(err instanceof Error ? err.message : "Could not finish Google sign-in.");
    } finally {
      setBusyProvider(null);
    }
  }, [callbackDraft, exchangeOAuth, oauthPending]);

  const handleSubmitConnect = useCallback(async () => {
    if (!connectingProvider) return;
    if (!emailDraft.trim() || !tokenDraft.trim()) {
      setFormError("Account email and OAuth token are required.");
      return;
    }
    setBusyProvider(connectingProvider);
    setFormError(null);
    try {
      await connect(connectingProvider, {
        email: emailDraft.trim(),
        plan: planDraft.trim(),
        refreshToken: tokenDraft.trim(),
        showInModelSelector: true,
      });
      setConnectingProvider(null);
      setEmailDraft("");
      setPlanDraft("");
      setTokenDraft("");
    } catch (err) {
      setFormError(err instanceof Error ? err.message : "Could not connect account.");
    } finally {
      setBusyProvider(null);
    }
  }, [connect, connectingProvider, emailDraft, planDraft, tokenDraft]);

  const handleDisconnect = useCallback(
    async (provider: OAuthProviderId) => {
      setBusyProvider(provider);
      try {
        await disconnect(provider);
      } finally {
        setBusyProvider(null);
      }
    },
    [disconnect],
  );

  const renderProviderRow = (account: OAuthAccountSummary, isLast: boolean) => {
    const meta = PROVIDER_META[account.provider];
    const isBusy = busyProvider === account.provider;
    const isEditing = connectingProvider === account.provider;
    const subtitle = account.connected
      ? [account.email, account.plan].filter(Boolean).join(" · ")
      : meta.disconnectedHint;

    return (
      <View
        key={account.provider}
        style={[styles.providerBlock, !isLast && styles.rowDivider]}
        testID={`accounts-provider-${account.provider}`}
      >
        <View style={styles.providerHeader}>
          <View style={styles.providerInfo}>
            <View style={styles.titleLine}>
              <Text style={styles.providerName}>{meta.name}</Text>
              <View
                style={[
                  styles.statusBadge,
                  account.connected ? styles.statusBadgeConnected : styles.statusBadgeDisconnected,
                ]}
              >
                <Text
                  style={[
                    styles.statusText,
                    account.connected ? styles.statusTextConnected : styles.statusTextDisconnected,
                  ]}
                >
                  {account.connected ? "Connected" : "Not connected"}
                </Text>
              </View>
            </View>
            <Text style={styles.subtitle} numberOfLines={2}>
              {subtitle}
            </Text>
          </View>
          {account.connected ? (
            <Pressable
              accessibilityRole="button"
              disabled={isBusy}
              onPress={() => void handleDisconnect(account.provider)}
              style={({ pressed }) => [styles.actionBtn, styles.disconnectBtn, pressed && styles.pressed]}
              testID={`accounts-disconnect-${account.provider}`}
            >
              <Text style={styles.disconnectText}>{isBusy ? "…" : "Disconnect"}</Text>
            </Pressable>
          ) : (
            <Pressable
              accessibilityRole="button"
              disabled={isBusy}
              onPress={() => void handleOpenConnect(account.provider)}
              style={({ pressed }) => [styles.actionBtn, styles.connectBtn, pressed && styles.pressed]}
              testID={`accounts-connect-${account.provider}`}
            >
              <Text style={styles.connectText}>{isBusy ? "…" : "Connect"}</Text>
            </Pressable>
          )}
        </View>

        {account.connected ? (
          <View style={styles.toggleRow} testID={`accounts-show-toggle-${account.provider}`}>
            <Text style={styles.toggleLabel}>Show in model selector</Text>
            <Switch
              value={account.showInModelSelector}
              onValueChange={(next) => void setShowInModelSelector(account.provider, next)}
              accessibilityLabel={`Show ${meta.name} in model selector`}
            />
          </View>
        ) : null}

        {oauthPending?.provider === account.provider ? (
          <View style={styles.connectForm} testID={`accounts-oauth-flow-${account.provider}`}>
            {oauthPending.mode === "callback_paste" ? (
              <>
                <Text style={styles.subtitle}>
                  Finish signing in with Google in the new tab, then paste the redirected URL here.
                </Text>
                <TextInput
                  value={callbackDraft}
                  onChangeText={setCallbackDraft}
                  placeholder="http://localhost:51121/oauth-callback?code=..."
                  placeholderTextColor="#a1a1aa"
                  autoCapitalize="none"
                  autoCorrect={false}
                  style={styles.input}
                />
                {formError ? <Text style={styles.errorText}>{formError}</Text> : null}
                <View style={styles.formActions}>
                  <Pressable
                    accessibilityRole="button"
                    onPress={() => openBrowser(oauthPending.authorizeUrl)}
                    style={({ pressed }) => [styles.actionBtn, styles.cancelBtn, pressed && styles.pressed]}
                  >
                    <Text style={styles.cancelText}>Reopen Google</Text>
                  </Pressable>
                  <Pressable
                    accessibilityRole="button"
                    onPress={handleCancelConnect}
                    style={({ pressed }) => [styles.actionBtn, styles.cancelBtn, pressed && styles.pressed]}
                  >
                    <Text style={styles.cancelText}>Cancel</Text>
                  </Pressable>
                  <Pressable
                    accessibilityRole="button"
                    disabled={isBusy}
                    onPress={() => void handleSubmitOAuthCallback()}
                    style={({ pressed }) => [styles.actionBtn, styles.connectBtn, pressed && styles.pressed]}
                  >
                    <Text style={styles.connectText}>{isBusy ? "Connecting…" : "Finish"}</Text>
                  </Pressable>
                </View>
              </>
            ) : (
              <>
                <Text style={styles.subtitle}>
                  Complete Google sign-in in the popup window. This page will update automatically.
                </Text>
                {formError ? <Text style={styles.errorText}>{formError}</Text> : null}
                <View style={styles.formActions}>
                  <Pressable
                    accessibilityRole="button"
                    onPress={() => openBrowser(oauthPending.authorizeUrl)}
                    style={({ pressed }) => [styles.actionBtn, styles.cancelBtn, pressed && styles.pressed]}
                  >
                    <Text style={styles.cancelText}>Reopen Google</Text>
                  </Pressable>
                  <Pressable
                    accessibilityRole="button"
                    onPress={handleCancelConnect}
                    style={({ pressed }) => [styles.actionBtn, styles.cancelBtn, pressed && styles.pressed]}
                  >
                    <Text style={styles.cancelText}>Cancel</Text>
                  </Pressable>
                </View>
              </>
            )}
          </View>
        ) : null}

        {!oauthPending && !isEditing && formError && account.provider === "google" ? (
          <Text style={styles.errorText}>{formError}</Text>
        ) : null}

        {isEditing ? (
          <View style={styles.connectForm} testID={`accounts-connect-form-${account.provider}`}>
            <TextInput
              value={emailDraft}
              onChangeText={setEmailDraft}
              placeholder="Account email (e.g. name@gmail.com)"
              placeholderTextColor="#a1a1aa"
              autoCapitalize="none"
              autoCorrect={false}
              keyboardType="email-address"
              style={styles.input}
            />
            <TextInput
              value={planDraft}
              onChangeText={setPlanDraft}
              placeholder={meta.planPlaceholder}
              placeholderTextColor="#a1a1aa"
              style={styles.input}
            />
            <TextInput
              value={tokenDraft}
              onChangeText={setTokenDraft}
              placeholder="Personal OAuth refresh token"
              placeholderTextColor="#a1a1aa"
              autoCapitalize="none"
              autoCorrect={false}
              secureTextEntry
              style={styles.input}
            />
            {formError ? <Text style={styles.errorText}>{formError}</Text> : null}
            <View style={styles.formActions}>
              <Pressable
                accessibilityRole="button"
                onPress={handleCancelConnect}
                style={({ pressed }) => [styles.actionBtn, styles.cancelBtn, pressed && styles.pressed]}
              >
                <Text style={styles.cancelText}>Cancel</Text>
              </Pressable>
              <Pressable
                accessibilityRole="button"
                disabled={isBusy}
                onPress={() => void handleSubmitConnect()}
                style={({ pressed }) => [styles.actionBtn, styles.connectBtn, pressed && styles.pressed]}
              >
                <Text style={styles.connectText}>{isBusy ? "Saving…" : "Save"}</Text>
              </Pressable>
            </View>
          </View>
        ) : null}
      </View>
    );
  };

  const orgHeading = orgName ? `PROVIDED BY ${orgName.toUpperCase()}` : "PROVIDED BY ORGANIZATION";

  return (
    <View testID="settings-accounts-section">
      <SettingsSection title="YOUR ACCOUNTS">
        <SettingsCard>
          {accounts.map((account, idx) => renderProviderRow(account, idx === accounts.length - 1))}
        </SettingsCard>
        {error ? <Text style={styles.errorText}>{error}</Text> : null}
      </SettingsSection>

      {orgModels.length > 0 ? (
        <SettingsSection title={orgHeading}>
          <SettingsCard>
            {orgModels.map((m, idx) => (
              <View
                key={m.value}
                style={[styles.orgModelRow, idx < orgModels.length - 1 && styles.rowDivider]}
                testID={`accounts-org-model-${m.value}`}
              >
                <Text style={styles.orgModelName}>{m.label?.trim() || m.value}</Text>
                <Text style={styles.subtitle}>{harnessSubtitle(m.harness, m.provider)}</Text>
              </View>
            ))}
          </SettingsCard>
        </SettingsSection>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  providerBlock: {
    paddingVertical: theme.spacing[3],
    paddingHorizontal: theme.spacing[3],
    gap: theme.spacing[2],
  },
  rowDivider: {
    borderBottomWidth: theme.borderWidth[1],
    borderBottomColor: theme.colors.border,
  },
  providerHeader: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[3],
  },
  providerInfo: {
    flex: 1,
    gap: 3,
  },
  titleLine: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    flexWrap: "wrap",
  },
  providerName: {
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
    color: theme.colors.foreground,
  },
  statusBadge: {
    paddingHorizontal: 7,
    paddingVertical: 2,
    borderRadius: theme.borderRadius.full,
  },
  statusBadgeConnected: {
    backgroundColor: "rgba(108, 177, 123, 0.16)",
  },
  statusBadgeDisconnected: {
    backgroundColor: "rgba(161, 161, 170, 0.14)",
  },
  statusText: {
    fontSize: 11,
    fontWeight: theme.fontWeight.medium,
  },
  statusTextConnected: {
    color: "#6cb17b",
  },
  statusTextDisconnected: {
    color: "#a1a1aa",
  },
  subtitle: {
    fontSize: theme.fontSize.sm,
    color: theme.colors.foregroundMuted,
  },
  actionBtn: {
    paddingHorizontal: theme.spacing[3],
    paddingVertical: 6,
    borderRadius: theme.borderRadius.md,
    borderWidth: theme.borderWidth[1],
  },
  connectBtn: {
    backgroundColor: theme.colors.primary,
    borderColor: theme.colors.primary,
  },
  connectText: {
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
    color: theme.colors.primaryForeground,
  },
  disconnectBtn: {
    backgroundColor: "transparent",
    borderColor: "rgba(216, 132, 123, 0.4)",
  },
  disconnectText: {
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
    color: "#d8847b",
  },
  cancelBtn: {
    backgroundColor: "transparent",
    borderColor: theme.colors.border,
  },
  cancelText: {
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
    color: theme.colors.foreground,
  },
  pressed: {
    opacity: 0.72,
  },
  toggleRow: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    paddingTop: theme.spacing[2],
    borderTopWidth: theme.borderWidth[1],
    borderTopColor: theme.colors.border,
  },
  toggleLabel: {
    fontSize: theme.fontSize.sm,
    color: theme.colors.foreground,
  },
  connectForm: {
    gap: theme.spacing[2],
    paddingTop: theme.spacing[2],
  },
  input: {
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    borderRadius: theme.borderRadius.md,
    paddingHorizontal: theme.spacing[3],
    paddingVertical: 8,
    fontSize: theme.fontSize.sm,
    color: theme.colors.foreground,
    backgroundColor: theme.colors.surface0,
  },
  formActions: {
    flexDirection: "row",
    justifyContent: "flex-end",
    gap: theme.spacing[2],
  },
  errorText: {
    fontSize: theme.fontSize.sm,
    color: "#d8847b",
    marginTop: 4,
  },
  orgModelRow: {
    paddingVertical: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    gap: 2,
  },
  orgModelName: {
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
    color: theme.colors.foreground,
  },
}));
