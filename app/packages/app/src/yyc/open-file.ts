import { Linking } from "react-native";
import * as FileSystem from "expo-file-system/legacy";
import * as Sharing from "expo-sharing";
import { isWeb } from "@/constants/platform";
import { accessHeaders } from "@/yyc/access-token";
import { absoluteUrl } from "@/yyc/api";
import { siteOrigin } from "@/yyc/site";

function isInlineFileUrl(url: string): boolean {
  const queryStart = url.indexOf("?");
  if (queryStart < 0) return false;
  const hashStart = url.indexOf("#", queryStart);
  const query = hashStart >= 0 ? url.slice(queryStart + 1, hashStart) : url.slice(queryStart + 1);
  return new URLSearchParams(query).get("inline") === "1";
}

/**
 * Opens a file the server hands out (a sent file, a path a reply names, a shared conversation's file).
 * On web, attachment downloads (`inline !== 1`) trigger a same-origin `<a download>` click instead of
 * `Linking.openURL` / `window.open(..., "_blank")`, which iOS Safari blocks or drops on `Content-Disposition:
 * attachment` and which leaves standalone PWAs/View-As tabs without the Access cookie.
 * The native app downloads it with its Access token first (Safari would not have one) and offers it in the share sheet.
 */
export async function openServerFile(url: string, fileName: string): Promise<void> {
  if (isWeb) {
    if (typeof document !== "undefined" && !isInlineFileUrl(url)) {
      const link = document.createElement("a");
      link.href = url;
      link.download = fileName || "file";
      link.rel = "noopener";
      link.style.display = "none";
      document.body.appendChild(link);
      link.click();
      link.remove();
      return;
    }
    await Linking.openURL(url);
    return;
  }
  const safeName = fileName.replace(/[/\\]/g, "_") || "file";
  const target = `${FileSystem.cacheDirectory}yyc-${Date.now()}-${safeName}`;
  const result = await FileSystem.downloadAsync(url, target, { headers: accessHeaders() });
  if (result.status < 200 || result.status >= 300) throw new Error(`HTTP ${result.status}`);
  await Sharing.shareAsync(result.uri);
}

export interface ImageSource {
  uri: string;
  headers?: Record<string, string>;
}

/**
 * The source of any image the app shows: a path on the server (the history's images, `/api/blobs/…`) is read from
 * the server, and the iOS app sends its Access token to the server (a page has Access's cookie). Anything else (a
 * local file, `blob:`, `data:`, another site) is loaded as it is.
 */
export function serverImageSource(url: string): ImageSource {
  const uri = url.startsWith("/") && !url.startsWith("//") ? absoluteUrl(url) : url;
  const origin = siteOrigin();
  if (isWeb || !origin || !uri.startsWith(`${origin}/`)) return { uri };
  return { uri, headers: accessHeaders() };
}
