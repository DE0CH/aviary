import { beforeEach, describe, expect, it, vi } from "vitest";

// The iOS app shows the history's images, which the server names by path (`/api/blobs/…`): a path alone loads
// nothing in the app, and the server is behind Cloudflare Access (an image that came back as "Couldn't load image").
const platform = vi.hoisted(() => ({ isWeb: false, isNative: true }));
vi.mock("@/constants/platform", () => platform);
vi.mock("expo-constants", () => ({
  default: { expoConfig: { extra: { yycSite: "https://chat.example.org/" }, scheme: "x" } },
}));
vi.mock("expo-secure-store", () => ({
  getItemAsync: async () => null,
  setItemAsync: async () => undefined,
  deleteItemAsync: async () => undefined,
}));
vi.mock("expo-file-system/legacy", () => ({ cacheDirectory: "/tmp/", downloadAsync: vi.fn() }));
vi.mock("expo-sharing", () => ({ shareAsync: vi.fn() }));
vi.mock("react-native", () => ({ Linking: { openURL: vi.fn() } }));

const { openServerFile, serverImageSource } = await import("./open-file");
const { Linking } = await import("react-native");
const { saveAccessToken } = await import("./access-token");

describe("serverImageSource", () => {
  beforeEach(async () => {
    platform.isWeb = false;
    await saveAccessToken("tok");
  });

  it("reads a server path from the server, with the app's Access token", () => {
    expect(serverImageSource("/api/blobs/b1?v=display&sig=s")).toEqual({
      uri: "https://chat.example.org/api/blobs/b1?v=display&sig=s",
      headers: { "cf-access-token": "tok", Cookie: "CF_Authorization=tok" },
    });
  });

  it("sends the token with a full URL on the server too, and to nobody else", () => {
    expect(serverImageSource("https://chat.example.org/api/x").headers).toBeDefined();
    expect(serverImageSource("https://elsewhere.example.org/a.png")).toEqual({
      uri: "https://elsewhere.example.org/a.png",
    });
    expect(serverImageSource("https://chat.example.org.evil.test/a.png")).toEqual({
      uri: "https://chat.example.org.evil.test/a.png",
    });
  });

  it("loads a local file, blob or data URL as it is", () => {
    for (const uri of ["file:///var/a.png", "blob:x", "data:image/png;base64,AA", "//cdn.example.org/a.png"]) {
      expect(serverImageSource(uri)).toEqual({ uri });
    }
  });
});

describe("openServerFile (web)", () => {
  beforeEach(() => {
    platform.isWeb = true;
    vi.mocked(Linking.openURL).mockClear();
  });

  it("uses a same-origin anchor download for attachment URLs (including View As)", async () => {
    const clicked: Array<{ href: string; download: string }> = [];
    const removed = vi.fn();
    const link = {
      href: "",
      download: "",
      rel: "",
      style: { display: "" },
      click() {
        clicked.push({ href: this.href, download: this.download });
      },
      remove: removed,
    };
    const appendChild = vi.fn();
    vi.stubGlobal("document", {
      createElement: vi.fn(() => link),
      body: { appendChild },
    });
    try {
      const url = "/api/jarvis/sessions/s1/files/raw?path=report.pdf&sent=t1&jarvis_view_as=tok";
      await openServerFile(url, "report.pdf");
      expect(clicked).toEqual([{ href: url, download: "report.pdf" }]);
      expect(appendChild).toHaveBeenCalledWith(link);
      expect(removed).toHaveBeenCalledTimes(1);
      expect(Linking.openURL).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("opens inline=1 preview URLs via Linking.openURL", async () => {
    vi.stubGlobal("document", { createElement: vi.fn(), body: { appendChild: vi.fn() } });
    try {
      const url = "/api/jarvis/sessions/s1/files/raw?path=chart.png&inline=1&jarvis_view_as=tok";
      await openServerFile(url, "chart.png");
      expect(Linking.openURL).toHaveBeenCalledWith(url);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
