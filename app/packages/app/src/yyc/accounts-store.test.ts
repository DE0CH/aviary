import { describe, expect, it } from "vitest";
import {
  oauthProviderForHarness,
  visiblePersonalAccountForHarness,
  type OAuthAccountSummary,
} from "./accounts-store";

describe("BYOA accounts Option B STRICT helpers", () => {
  it("maps antigravity -> google and claude -> claude", () => {
    expect(oauthProviderForHarness("antigravity")).toBe("google");
    expect(oauthProviderForHarness("claude")).toBe("claude");
    expect(oauthProviderForHarness("qwen")).toBeNull();
  });

  it("omits personal accounts when disconnected or showInModelSelector is false", () => {
    const disconnected: OAuthAccountSummary[] = [
      { provider: "google", connected: false, showInModelSelector: true },
      { provider: "claude", connected: true, email: "me@example.com", showInModelSelector: false },
    ];
    expect(visiblePersonalAccountForHarness(disconnected, "antigravity")).toBeNull();
    expect(visiblePersonalAccountForHarness(disconnected, "claude")).toBeNull();
  });

  it("returns personal account only when connected AND showInModelSelector is true", () => {
    const accounts: OAuthAccountSummary[] = [
      {
        provider: "google",
        connected: true,
        email: "tony.leung@gmail.com",
        plan: "Google AI Ultra",
        showInModelSelector: true,
      },
    ];
    const visible = visiblePersonalAccountForHarness(accounts, "antigravity");
    expect(visible?.email).toBe("tony.leung@gmail.com");
    expect(visiblePersonalAccountForHarness(accounts, "claude")).toBeNull();
  });
});
