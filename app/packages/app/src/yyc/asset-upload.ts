import { Platform } from "react-native";
import { apiUrl } from "@/yyc/api";
import { accessHeaders } from "@/yyc/access-token";
import { getAttachmentStore } from "@/attachments/store";
import type { AttachmentMetadata } from "@/attachments/types";
import { base64ToBytes } from "@/utils/bytes";
import type { UploadProgress } from "@/yyc/upload-progress";
import { wrapTusHttpStack, type TusHttpStack } from "@/yyc/tus-http-stack";

/**
 * An upload to the server's `POST /api/assets/files` (pigeon `uploads.rs`), made when a file or a picture is attached:
 * the message box shows its progress, and the send only names what was uploaded (a file by its `path`, a picture by
 * its `uploadId`). A picture goes up as an image (`?kind=image`: the server keeps the copy the model sees), so a
 * message sent during a reply and one sent between replies carry the same references.
 *
 * XMLHttpRequest, not fetch: only it reports the bytes sent (web and React Native alike). The multipart body is built
 * here as bytes (`multipartFileBody`): React Native cannot make a Blob from bytes, so `FormData` with a Blob fails
 * there before anything is sent. Fetched with import() when something is attached (composer/index.tsx,
 * composer/actions.ts): a chunk of its own, out of the entry.
 */

export type AssetKind = "file" | "image";

export interface UploadedAsset {
  path: string;
  name: string;
  size: number;
  mimeType: string;
  /** The server's id of the upload; what a send names an uploaded picture by. */
  uploadId?: string;
}

/** The part of XMLHttpRequest an upload uses (a test gives its own). */
export interface UploadXhr {
  open(method: string, url: string): void;
  setRequestHeader(name: string, value: string): void;
  send(body: Uint8Array): void;
  abort(): void;
  withCredentials: boolean;
  status: number;
  responseText: string;
  upload: { onprogress: ((event: { loaded: number; total: number }) => void) | null };
  onload: (() => void) | null;
  onerror: (() => void) | null;
  onabort: (() => void) | null;
}

export interface UploadAssetInput {
  fileName: string;
  mimeType: string;
  bytes: Uint8Array;
  kind: AssetKind;
  onProgress?: (progress: UploadProgress) => void;
  signal?: AbortSignal;
  /** For tests. */
  createXhr?: () => UploadXhr;
}

/**
 * A multipart/form-data body with one file part named `files`, as a browser's FormData sends it: the name in UTF-8
 * with `"`, CR and LF percent-escaped (the HTML standard's form encoding), which is how pigeon's parser reads it.
 */
export function multipartFileBody(
  fileName: string,
  mimeType: string,
  bytes: Uint8Array,
): { contentType: string; bytes: Uint8Array } {
  let boundary = "----aviary";
  for (let i = 0; i < 4; i++) boundary += Math.random().toString(36).slice(2, 10);
  const name = fileName.replace(/"/g, "%22").replace(/\r/g, "%0D").replace(/\n/g, "%0A");
  const type = mimeType.replace(/[\r\n]/g, "") || "application/octet-stream";
  const encoder = new TextEncoder();
  const head = encoder.encode(
    `--${boundary}\r\nContent-Disposition: form-data; name="files"; filename="${name}"\r\n` +
      `Content-Type: ${type}\r\n\r\n`,
  );
  const tail = encoder.encode(`\r\n--${boundary}--\r\n`);
  const body = new Uint8Array(head.byteLength + bytes.byteLength + tail.byteLength);
  body.set(head, 0);
  body.set(bytes, head.byteLength);
  body.set(tail, head.byteLength + bytes.byteLength);
  return { contentType: `multipart/form-data; boundary=${boundary}`, bytes: body };
}

/** Uploads one file or picture; rejects with the server's sentence when it refuses. */
export function uploadAsset(input: UploadAssetInput): Promise<UploadedAsset> {
  return new Promise((resolve, reject) => {
    const xhr = input.createXhr ? input.createXhr() : (new XMLHttpRequest() as unknown as UploadXhr);
    const body = multipartFileBody(input.fileName, input.mimeType, input.bytes);
    xhr.open("POST", apiUrl(`/api/assets/files${input.kind === "image" ? "?kind=image" : ""}`));
    xhr.withCredentials = true;
    for (const [name, value] of Object.entries(accessHeaders())) xhr.setRequestHeader(name, value);
    xhr.setRequestHeader("Content-Type", body.contentType);
    xhr.upload.onprogress = (event) => {
      input.onProgress?.({ sent: event.loaded, total: event.total });
    };
    xhr.onload = () => {
      let body: {
        attachments?: Array<{ path: string; name: string; size: number; mimeType: string; uploadId?: string }>;
        error?: string;
      } | null = null;
      try {
        body = JSON.parse(xhr.responseText);
      } catch {
        body = null;
      }
      const stored = body?.attachments?.[0];
      if (xhr.status < 200 || xhr.status >= 300 || !stored) {
        reject(new Error(body?.error ?? "Upload failed."));
        return;
      }
      resolve({
        path: stored.path,
        name: stored.name,
        size: stored.size,
        mimeType: stored.mimeType,
        ...(stored.uploadId ? { uploadId: stored.uploadId } : {}),
      });
    };
    xhr.onerror = () => reject(new Error("Upload failed."));
    xhr.onabort = () => reject(new DOMException("Upload cancelled.", "AbortError"));
    input.signal?.addEventListener("abort", () => xhr.abort(), { once: true });
    xhr.send(body.bytes);
  });
}

/**
 * Chunk size for resumable chat uploads (`POST`/`PATCH` `/api/assets/uploads`): 50 MiB stays well under Cloudflare's
 * 100 MB request cap and magpie's 64 MiB chunk ceiling, while 50 MiB × 10,000 S3 parts covers the full 500 GiB limit.
 * On native, start at 8 MiB to avoid 50 MiB synchronous RN base64 JS spikes / Jetsam OOMs and scale up only when
 * needed to keep huge files under S3's 10,000-part cap.
 */
export const CHAT_TUS_CHUNK_SIZE = 50 * 1024 * 1024;
export const NATIVE_MIN_TUS_CHUNK_SIZE = 8 * 1024 * 1024;
export const CHAT_TUS_RETRY_DELAYS = [0, 1000, 3000, 5000, 10000, 15000];

export function resolveChatTusChunkSize(
  totalSize: number,
  isNativePlatform: boolean = Platform.OS !== "web",
): number {
  if (!isNativePlatform) {
    return CHAT_TUS_CHUNK_SIZE;
  }
  const safeSize = Number.isFinite(totalSize) && totalSize > 0 ? totalSize : 0;
  return Math.min(CHAT_TUS_CHUNK_SIZE, Math.max(NATIVE_MIN_TUS_CHUNK_SIZE, Math.ceil(safeSize / 9500)));
}

export type ResumableUploadSource =
  | { kind: "blob"; blob: Blob }
  | { kind: "bytes"; bytes: Uint8Array }
  | { kind: "slices"; size: number; readSlice: (start: number, end: number) => Promise<Uint8Array> };

export interface ChatTusFileSource {
  size: number;
  slice(start: number, end: number): Promise<{ value: unknown; done: boolean }>;
  close(): void;
}

export interface ChatTusFileReader {
  openFile(input: unknown, chunkSize: number): Promise<ChatTusFileSource>;
}

export interface ChatTusUploadOptions {
  endpoint: string;
  chunkSize: number;
  retryDelays: number[];
  metadata: Record<string, string>;
  headers?: Record<string, string>;
  storeFingerprintForResuming?: boolean;
  removeFingerprintOnSuccess?: boolean;
  fileReader?: ChatTusFileReader;
  httpStack?: TusHttpStack;
  onBeforeRequest?: (req: { getUnderlyingObject?: () => unknown }) => void;
  onProgress?: (bytesUploaded: number, bytesTotal: number) => void;
  onShouldRetry?: (err: unknown, retryAttempt: number, options: ChatTusUploadOptions) => boolean;
  onError?: (err: unknown) => void;
  onSuccess?: () => void;
}

export interface ChatTusUploadHandle {
  url: string | null;
  start(): void;
  abort(shouldTerminate?: boolean): Promise<void> | void;
}

export type ChatTusUploadFactory = (file: unknown, options: ChatTusUploadOptions) => ChatTusUploadHandle;

export interface UploadAssetResumableInput {
  fileName: string;
  mimeType: string;
  source: ResumableUploadSource;
  onProgress?: (progress: UploadProgress) => void;
  signal?: AbortSignal;
  /** For tests. */
  createUpload?: ChatTusUploadFactory;
  httpStack?: TusHttpStack;
  endpoint?: string;
  fetchImpl?: typeof fetch;
}

function tusResponseStatus(err: unknown): number | null {
  if (!err || typeof err !== "object") return null;
  const orig = (err as { originalResponse?: { getStatus?: () => number } }).originalResponse;
  if (orig && typeof orig.getStatus === "function") {
    const s = orig.getStatus();
    if (typeof s === "number" && Number.isFinite(s)) return s;
  }
  return null;
}

function tusErrorMessage(err: unknown): string {
  if (err && typeof err === "object") {
    const orig = (err as { originalResponse?: { getBody?: () => string } }).originalResponse;
    const raw = orig?.getBody?.();
    if (raw) {
      try {
        const parsed = JSON.parse(raw) as { error?: string };
        if (parsed?.error) return parsed.error;
      } catch {
        // fall through to Error.message
      }
    }
  }
  if (err instanceof Error && err.message) return err.message;
  return "Upload failed.";
}

/**
 * `tus-js-client` reads `chunk.size` (Blob/React Native file shape), not `Uint8Array.byteLength`.
 * Without `.size`, tus assumes 0 bytes were read and aborts with "source is done after 0 bytes".
 */
function withChunkSize(chunk: Uint8Array): Uint8Array & { size: number } {
  Object.defineProperty(chunk, "size", {
    value: chunk.byteLength,
    configurable: true,
    enumerable: false,
  });
  return chunk as Uint8Array & { size: number };
}

function buildCustomFileReader(source: Exclude<ResumableUploadSource, { kind: "blob" }>): ChatTusFileReader {
  if (source.kind === "bytes") {
    const { bytes } = source;
    return {
      openFile: async () => ({
        size: bytes.byteLength,
        slice: async (start: number, end: number) => {
          const clampedEnd = Math.min(end, bytes.byteLength);
          return {
            value: withChunkSize(bytes.subarray(start, clampedEnd)),
            done: clampedEnd >= bytes.byteLength,
          };
        },
        close: () => {},
      }),
    };
  }
  const { size, readSlice } = source;
  return {
    openFile: async () => ({
      size,
      slice: async (start: number, end: number) => {
        const clampedEnd = Math.min(end, size);
        const value = withChunkSize(await readSlice(start, clampedEnd));
        return { value, done: clampedEnd >= size };
      },
      close: () => {},
    }),
  };
}

function resumableSourceSize(source: ResumableUploadSource): number {
  if (source.kind === "blob") return source.blob.size;
  if (source.kind === "bytes") return source.bytes.byteLength;
  return source.size;
}

/**
 * Resumable chunked chat upload via tus v1.0.0 (`/api/assets/uploads`). Streams chunks directly from a `Blob` or
 * native slice reader without buffering the whole file in memory, retries transient failures/409 offset mismatches,
 * and fetches the completed attachment descriptor once the final chunk lands.
 */
export async function uploadAssetResumable(input: UploadAssetResumableInput): Promise<UploadedAsset> {
  if (input.signal?.aborted) {
    throw new DOMException("Upload cancelled.", "AbortError");
  }

  const fileInput = input.source.kind === "blob" ? input.source.blob : new Uint8Array(0);
  const fileReader = input.source.kind === "blob" ? undefined : buildCustomFileReader(input.source);
  const fetchFn = input.fetchImpl ?? fetch;
  const endpoint = input.endpoint ?? apiUrl("/api/assets/uploads");
  const chunkSize = resolveChatTusChunkSize(resumableSourceSize(input.source));

  const uploadUrl = await new Promise<string>((resolve, reject) => {
    let settled = false;
    let handle: ChatTusUploadHandle | null = null;

    const finishReject = (err: unknown) => {
      if (settled) return;
      settled = true;
      reject(err);
    };
    const finishResolve = (url: string) => {
      if (settled) return;
      settled = true;
      resolve(url);
    };

    const options: ChatTusUploadOptions = {
      endpoint,
      chunkSize,
      retryDelays: CHAT_TUS_RETRY_DELAYS,
      storeFingerprintForResuming: false,
      removeFingerprintOnSuccess: true,
      headers: { ...accessHeaders() },
      metadata: {
        filename: input.fileName,
        filetype: input.mimeType || "application/octet-stream",
      },
      ...(fileReader ? { fileReader } : {}),
      ...(input.httpStack ? { httpStack: wrapTusHttpStack(input.httpStack, endpoint) } : {}),
      onBeforeRequest: (req) => {
        const xhr = req.getUnderlyingObject?.() as { withCredentials?: boolean } | undefined;
        if (xhr && "withCredentials" in xhr) {
          xhr.withCredentials = true;
        }
      },
      onProgress: (bytesUploaded, bytesTotal) => {
        input.onProgress?.({ sent: bytesUploaded, total: bytesTotal });
      },
      onShouldRetry: (err) => {
        if (input.signal?.aborted) return false;
        const status = tusResponseStatus(err);
        if (
          status !== null &&
          status >= 400 &&
          status < 500 &&
          status !== 409 &&
          status !== 408 &&
          status !== 429
        ) {
          return false;
        }
        return true;
      },
      onError: (err) => {
        if (input.signal?.aborted) {
          finishReject(new DOMException("Upload cancelled.", "AbortError"));
          return;
        }
        finishReject(new Error(tusErrorMessage(err)));
      },
      onSuccess: () => {
        if (!handle?.url) {
          finishReject(new Error("Upload failed."));
          return;
        }
        finishResolve(handle.url);
      },
    };

    const onAbort = () => {
      if (handle) void handle.abort(true);
      finishReject(new DOMException("Upload cancelled.", "AbortError"));
    };
    input.signal?.addEventListener("abort", onAbort, { once: true });

    const startUpload = async () => {
      try {
        if (input.createUpload) {
          handle = input.createUpload(fileInput, options);
        } else {
          const tus = await import("tus-js-client");
          const resolvedOptions: ChatTusUploadOptions = options.httpStack
            ? options
            : {
                ...options,
                httpStack: wrapTusHttpStack(
                  tus.defaultOptions.httpStack as unknown as TusHttpStack,
                  options.endpoint,
                ),
              };
          handle = new tus.Upload(
            fileInput as ConstructorParameters<typeof tus.Upload>[0],
            resolvedOptions as unknown as ConstructorParameters<typeof tus.Upload>[1],
          ) as unknown as ChatTusUploadHandle;
        }
        if (input.signal?.aborted) {
          onAbort();
          return;
        }
        handle.start();
      } catch (err) {
        finishReject(err);
      }
    };
    void startUpload();
  });

  const resolvedUrl = /^https?:\/\//i.test(uploadUrl) ? uploadUrl : apiUrl(uploadUrl);
  const resp = await fetchFn(resolvedUrl, {
    method: "GET",
    credentials: "include",
    headers: { ...accessHeaders() },
    signal: input.signal,
  });
  interface UploadSessionResponseBody {
    attachments?: Array<{ path: string; name: string; size: number; mimeType: string; uploadId?: string }>;
    error?: string;
  }
  let body: UploadSessionResponseBody | null = null;
  try {
    body = (await resp.json()) as UploadSessionResponseBody | null;
  } catch {
    body = null;
  }
  const stored = body?.attachments?.[0];
  if (!resp.ok || !stored) {
    throw new Error(body?.error ?? "Upload failed.");
  }
  return {
    path: stored.path,
    name: stored.name,
    size: stored.size,
    mimeType: stored.mimeType,
    ...(stored.uploadId ? { uploadId: stored.uploadId } : {}),
  };
}

/** The bytes of a picture kept in the app's attachment store. */
async function attachmentBytes(attachment: AttachmentMetadata): Promise<Uint8Array> {
  const store = await getAttachmentStore();
  return base64ToBytes(await store.encodeBase64({ attachment }));
}

/**
 * Uploads a picture just attached to the message box (yyc/asset-upload.ts); what its metadata keeps so the send
 * names the upload instead of carrying the bytes. Null when the server names no upload: a pigeon before
 * `?kind=image` (YYC AI and the Jarvis chat move their pins apart) took it as a file, and the send carries the bytes.
 */
export async function uploadAttachedImage(
  image: AttachmentMetadata,
  onProgress: (progress: UploadProgress) => void,
): Promise<Pick<AttachmentMetadata, "uploadId" | "uploadedAtMs"> | null> {
  const bytes = await attachmentBytes(image);
  const extension = image.mimeType.split("/")[1]?.replace("jpeg", "jpg") ?? "png";
  const uploaded = await uploadAsset({
    fileName: image.fileName ?? `image.${extension}`,
    mimeType: image.mimeType,
    bytes,
    kind: "image",
    onProgress,
  });
  return uploaded.uploadId ? { uploadId: uploaded.uploadId, uploadedAtMs: Date.now() } : null;
}
