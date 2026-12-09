import { afterEach, describe, expect, it, vi } from "vitest";
import {
  CHAT_TUS_CHUNK_SIZE,
  CHAT_TUS_RETRY_DELAYS,
  NATIVE_MIN_TUS_CHUNK_SIZE,
  resolveChatTusChunkSize,
  uploadAsset,
  uploadAssetResumable,
  type ChatTusUploadHandle,
  type ChatTusUploadOptions,
  type UploadXhr,
} from "./asset-upload";
import { resolveTusLocationHeader, type TusHttpStack } from "./tus-http-stack";
import { UPLOAD_KEPT_MS, uploadFraction, uploadStillKept } from "./upload-progress";

class FakeXhr implements UploadXhr {
  method = "";
  url = "";
  headers: Record<string, string> = {};
  body: Uint8Array | null = null;
  aborted = false;
  withCredentials = false;
  status = 0;
  responseText = "";
  upload: UploadXhr["upload"] = { onprogress: null };
  onload: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onabort: (() => void) | null = null;
  open(method: string, url: string) {
    this.method = method;
    this.url = url;
  }
  setRequestHeader(name: string, value: string) {
    this.headers[name] = value;
  }
  send(body: Uint8Array) {
    this.body = body;
  }
  abort() {
    this.aborted = true;
    this.onabort?.();
  }
  answer(status: number, body: unknown) {
    this.status = status;
    this.responseText = JSON.stringify(body);
    this.onload?.();
  }
}

/** The `files` part of what the fake was sent, read back by the platform's own multipart parser. */
async function sentFile(xhr: FakeXhr): Promise<File> {
  const response = new Response(xhr.body as Uint8Array<ArrayBuffer>, {
    headers: { "content-type": xhr.headers["Content-Type"] ?? "" },
  });
  // the platform's FormData; the app's types are React Native's, which has no get()
  const form = (await response.formData()) as unknown as { get(name: string): unknown };
  return form.get("files") as File;
}

function start(kind: "file" | "image", fileName = "photo.png") {
  const xhr = new FakeXhr();
  const progress: Array<{ sent: number; total: number }> = [];
  const result = uploadAsset({
    fileName,
    mimeType: "image/png",
    bytes: new Uint8Array([1, 2, 3]),
    kind,
    onProgress: (p) => progress.push(p),
    createXhr: () => xhr,
  });
  return { xhr, progress, result };
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("uploadAsset", () => {
  it("uploads a picture as an image, reports its progress and gives the upload's id", async () => {
    const { xhr, progress, result } = start("image");
    expect(xhr.method).toBe("POST");
    expect(xhr.url).toMatch(/\/api\/assets\/files\?kind=image$/);
    expect(xhr.withCredentials).toBe(true);
    const file = await sentFile(xhr);
    expect(file.name).toBe("photo.png");
    expect(file.type).toBe("image/png");
    expect(new Uint8Array(await file.arrayBuffer())).toEqual(new Uint8Array([1, 2, 3]));
    xhr.upload.onprogress?.({ loaded: 1, total: 4 });
    xhr.upload.onprogress?.({ loaded: 4, total: 4 });
    xhr.answer(201, {
      attachments: [
        { path: "uploads/u1/photo.png", name: "photo.png", size: 3, mimeType: "image/png", uploadId: "u1" },
      ],
    });
    await expect(result).resolves.toEqual({
      path: "uploads/u1/photo.png",
      name: "photo.png",
      size: 3,
      mimeType: "image/png",
      uploadId: "u1",
    });
    expect(progress).toEqual([
      { sent: 1, total: 4 },
      { sent: 4, total: 4 },
    ]);
  });

  it("sends a name with a quote and Chinese characters as the server will read it", async () => {
    const { xhr } = start("file", '報告 "終稿".pdf');
    expect((await sentFile(xhr)).name).toBe('報告 "終稿".pdf');
  });

  it("builds its body without a Blob of bytes, which React Native cannot make", async () => {
    vi.stubGlobal(
      "Blob",
      class {
        constructor(parts: unknown[] = []) {
          if (parts.some((part) => part instanceof ArrayBuffer || ArrayBuffer.isView(part))) {
            throw new Error("Creating blobs from 'ArrayBuffer' and 'ArrayBufferView' are not supported");
          }
        }
      },
    );
    const { xhr, result } = start("file");
    xhr.answer(201, {
      attachments: [{ path: "uploads/u2/photo.png", name: "photo.png", size: 3, mimeType: "image/png" }],
    });
    await expect(result).resolves.toMatchObject({ path: "uploads/u2/photo.png" });
  });

  it("uploads a file without the image kind", () => {
    const { xhr } = start("file");
    expect(xhr.url).toMatch(/\/api\/assets\/files$/);
  });

  it("rejects with the server's sentence", async () => {
    const { xhr, result } = start("image");
    xhr.answer(415, { error: "This kind of file is not supported." });
    await expect(result).rejects.toThrow("This kind of file is not supported.");
  });

  it("rejects when the connection fails", async () => {
    const { xhr, result } = start("file");
    xhr.onerror?.();
    await expect(result).rejects.toThrow("Upload failed.");
  });
});

describe("uploadFraction", () => {
  it("is the share sent, 0 before any report", () => {
    expect(uploadFraction(undefined)).toBe(0);
    expect(uploadFraction({ sent: 0, total: 0 })).toBe(0);
    expect(uploadFraction({ sent: 1, total: 4 })).toBe(0.25);
    expect(uploadFraction({ sent: 5, total: 4 })).toBe(1);
  });
});

describe("uploadStillKept", () => {
  it("names an upload by its id only while the server keeps it", () => {
    expect(uploadStillKept(undefined, 0)).toBe(false);
    expect(uploadStillKept(0, UPLOAD_KEPT_MS - 1)).toBe(true);
    expect(uploadStillKept(0, UPLOAD_KEPT_MS)).toBe(false);
  });
});

class FakeChatTusUpload implements ChatTusUploadHandle {
  url: string | null = "/api/assets/uploads/sess-1";
  started = 0;
  aborted: boolean[] = [];
  constructor(
    readonly file: unknown,
    readonly opts: ChatTusUploadOptions,
  ) {}
  start() {
    this.started++;
  }
  abort(shouldTerminate?: boolean) {
    this.aborted.push(Boolean(shouldTerminate));
  }
}

describe("uploadAssetResumable", () => {
  it("streams a Blob with 50 MiB chunks, reports progress, and reads the final attachment descriptor", async () => {
    let created: FakeChatTusUpload | null = null;
    const progress: Array<{ sent: number; total: number }> = [];
    const fetched: Array<{ url: string; init?: RequestInit }> = [];
    const blob = new Blob([new Uint8Array([9, 8, 7, 6])], { type: "video/mp4" });

    const promise = uploadAssetResumable({
      fileName: "edit.mp4",
      mimeType: "video/mp4",
      source: { kind: "blob", blob },
      onProgress: (p) => progress.push(p),
      createUpload: (file, opts) => {
        created = new FakeChatTusUpload(file, opts);
        return created;
      },
      fetchImpl: (async (url: string | URL | Request, init?: RequestInit) => {
        fetched.push({ url: String(url), init });
        return new Response(
          JSON.stringify({
            attachments: [
              { path: "uploads/u9/edit.mp4", name: "edit.mp4", size: 4, mimeType: "video/mp4", uploadId: "u9" },
            ],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }) as typeof fetch,
    });

    await new Promise<void>((r) => setTimeout(r, 0));
    expect(created).not.toBeNull();
    const tus = created!;
    expect(tus.started).toBe(1);
    expect(tus.file).toBe(blob);
    expect(tus.opts.fileReader).toBeUndefined();
    expect(tus.opts.endpoint).toMatch(/\/api\/assets\/uploads$/);
    expect(tus.opts.chunkSize).toBe(CHAT_TUS_CHUNK_SIZE);
    expect(CHAT_TUS_CHUNK_SIZE).toBe(50 * 1024 * 1024);
    expect(tus.opts.retryDelays).toEqual(CHAT_TUS_RETRY_DELAYS);
    expect(tus.opts.metadata).toEqual({ filename: "edit.mp4", filetype: "video/mp4" });

    // Retries 409/5xx/network errors, refuses permanent 4xx like 413
    expect(tus.opts.onShouldRetry?.({ originalResponse: { getStatus: () => 409 } }, 1, tus.opts)).toBe(true);
    expect(tus.opts.onShouldRetry?.({ originalResponse: { getStatus: () => 503 } }, 1, tus.opts)).toBe(true);
    expect(tus.opts.onShouldRetry?.({ originalResponse: { getStatus: () => 413 } }, 1, tus.opts)).toBe(false);

    tus.opts.onProgress?.(2, 4);
    tus.opts.onProgress?.(4, 4);
    tus.opts.onSuccess?.();

    await expect(promise).resolves.toEqual({
      path: "uploads/u9/edit.mp4",
      name: "edit.mp4",
      size: 4,
      mimeType: "video/mp4",
      uploadId: "u9",
    });
    expect(progress).toEqual([
      { sent: 2, total: 4 },
      { sent: 4, total: 4 },
    ]);
    expect(fetched).toHaveLength(1);
    expect(fetched[0]?.url).toMatch(/\/api\/assets\/uploads\/sess-1$/);
    expect(fetched[0]?.init?.credentials).toBe("include");
  });

  it("streams custom native slices through a custom fileReader without allocating a Blob", async () => {
    let created: FakeChatTusUpload | null = null;
    const data = new Uint8Array([10, 20, 30, 40, 50]);
    const sliceCalls: Array<[number, number]> = [];

    const promise = uploadAssetResumable({
      fileName: "raw.mov",
      mimeType: "video/quicktime",
      source: {
        kind: "slices",
        size: data.byteLength,
        readSlice: async (start, end) => {
          sliceCalls.push([start, end]);
          return data.subarray(start, end);
        },
      },
      createUpload: (file, opts) => {
        created = new FakeChatTusUpload(file, opts);
        return created;
      },
      fetchImpl: (async () =>
        new Response(
          JSON.stringify({
            attachments: [{ path: "uploads/u10/raw.mov", name: "raw.mov", size: 5, mimeType: "video/quicktime" }],
          }),
          { status: 200 },
        )) as typeof fetch,
    });

    await new Promise<void>((r) => setTimeout(r, 0));
    const reader = created!.opts.fileReader!;
    const source = await reader.openFile(null, 3);
    expect(source.size).toBe(5);
    const first = await source.slice(0, 3);
    expect(Array.from(first.value as Uint8Array)).toEqual([10, 20, 30]);
    expect((first.value as Uint8Array & { size?: number }).size).toBe(3);
    expect(first.done).toBe(false);
    const second = await source.slice(3, 6);
    expect(Array.from(second.value as Uint8Array)).toEqual([40, 50]);
    expect((second.value as Uint8Array & { size?: number }).size).toBe(2);
    expect(second.done).toBe(true);
    expect(sliceCalls).toEqual([
      [0, 3],
      [3, 5],
    ]);

    created!.opts.onSuccess?.();
    await expect(promise).resolves.toMatchObject({ path: "uploads/u10/raw.mov" });
  });

  it("extracts the server's localized error sentence on failure", async () => {
    let created: FakeChatTusUpload | null = null;
    const promise = uploadAssetResumable({
      fileName: "huge.mov",
      mimeType: "video/quicktime",
      source: { kind: "bytes", bytes: new Uint8Array([1, 2]) },
      createUpload: (file, opts) => {
        created = new FakeChatTusUpload(file, opts);
        return created;
      },
    });
    await new Promise<void>((r) => setTimeout(r, 0));
    created!.opts.onError?.({
      originalResponse: {
        getStatus: () => 413,
        getBody: () => JSON.stringify({ error: "檔案太大。" }),
      },
    });
    await expect(promise).rejects.toThrow("檔案太大。");
  });

  it("aborts and terminates the tus session when the AbortSignal fires", async () => {
    let created: FakeChatTusUpload | null = null;
    const ac = new AbortController();
    const promise = uploadAssetResumable({
      fileName: "clip.mp4",
      mimeType: "video/mp4",
      source: { kind: "bytes", bytes: new Uint8Array([1, 2]) },
      signal: ac.signal,
      createUpload: (file, opts) => {
        created = new FakeChatTusUpload(file, opts);
        return created;
      },
    });
    await new Promise<void>((r) => setTimeout(r, 0));
    ac.abort();
    await expect(promise).rejects.toThrow("Upload cancelled.");
    expect(created!.aborted).toEqual([true]);
  });

  it("computes native dynamic chunk sizing (8 MiB floor, scaling up for >76 GiB, capped at 50 MiB)", () => {
    expect(resolveChatTusChunkSize(1024, false)).toBe(CHAT_TUS_CHUNK_SIZE);
    expect(resolveChatTusChunkSize(25 * 1024 * 1024, true)).toBe(NATIVE_MIN_TUS_CHUNK_SIZE);
    expect(resolveChatTusChunkSize(100 * 1024 * 1024 * 1024, true)).toBe(
      Math.ceil((100 * 1024 * 1024 * 1024) / 9500),
    );
    expect(resolveChatTusChunkSize(500 * 1024 * 1024 * 1024, true)).toBe(CHAT_TUS_CHUNK_SIZE);
  });

  it("resolves root-relative tus Location headers against the endpoint origin without doubling paths", () => {
    expect(
      resolveTusLocationHeader("https://ai.yyc-internal.com/api/assets/uploads", "/api/assets/uploads/abc-1"),
    ).toBe("https://ai.yyc-internal.com/api/assets/uploads/abc-1");
    expect(
      resolveTusLocationHeader("https://host:8443/api/jarvis/projects/p1/uploads", "/api/jarvis/projects/p1/uploads/u2"),
    ).toBe("https://host:8443/api/jarvis/projects/p1/uploads/u2");
    expect(
      resolveTusLocationHeader("https://host/api/assets/uploads", "https://other.example/uploads/u3"),
    ).toBe("https://other.example/uploads/u3");
    expect(
      resolveTusLocationHeader("/api/assets/uploads", "/api/assets/uploads/u4"),
    ).toBe("/api/assets/uploads/u4");
  });

  it.each(["bytes", "slices"] as const)(
    "completes a real tus.Upload with a %s source and a relative Location header without path doubling",
    async (kind) => {
      const payload = new Uint8Array([11, 22, 33, 44, 55, 66, 77, 88, 99]);
      const requests: Array<{ method: string; url: string; headers: Record<string, string>; bodyLen: number }> = [];
      const received = new Uint8Array(payload.byteLength);
      let serverOffset = 0;

      const mockHttpStack: TusHttpStack = {
        getName: () => "MockTusHttpStack",
        createRequest(method, url) {
          const reqHeaders: Record<string, string> = {};
          let progressHandler: ((bytesSent: number) => void) | null = null;
          return {
            getMethod: () => method,
            getURL: () => url,
            setHeader: (k, v) => {
              reqHeaders[k.toLowerCase()] = v;
            },
            getHeader: (k) => reqHeaders[k.toLowerCase()],
            setProgressHandler: (h) => {
              progressHandler = h;
            },
            abort: async () => {},
            getUnderlyingObject: () => ({}),
            send: async (body?: unknown) => {
              const bytes =
                body instanceof Uint8Array
                  ? body
                  : body instanceof ArrayBuffer
                    ? new Uint8Array(body)
                    : new Uint8Array(0);
              requests.push({ method, url, headers: { ...reqHeaders }, bodyLen: bytes.byteLength });

              if (method === "POST") {
                return {
                  getStatus: () => 201,
                  getBody: () => "",
                  getUnderlyingObject: () => ({}),
                  getHeader: (h: string) => {
                    const lower = h.toLowerCase();
                    if (lower === "location") return "/api/assets/uploads/sess-real-1";
                    if (lower === "tus-resumable") return "1.0.0";
                    return undefined;
                  },
                };
              }

              if (method === "PATCH") {
                const offset = Number(reqHeaders["upload-offset"] ?? "0");
                received.set(bytes, offset);
                serverOffset = offset + bytes.byteLength;
                progressHandler?.(bytes.byteLength);
                return {
                  getStatus: () => 204,
                  getBody: () => "",
                  getUnderlyingObject: () => ({}),
                  getHeader: (h: string) => {
                    const lower = h.toLowerCase();
                    if (lower === "upload-offset") return String(serverOffset);
                    if (lower === "tus-resumable") return "1.0.0";
                    return undefined;
                  },
                };
              }

              throw new Error(`Unexpected tus request: ${method} ${url}`);
            },
          };
        },
      };

      const fetched: string[] = [];
      const source =
        kind === "bytes"
          ? ({ kind: "bytes", bytes: payload } as const)
          : ({
              kind: "slices",
              size: payload.byteLength,
              readSlice: async (start: number, end: number) => payload.subarray(start, end),
            } as const);

      const uploaded = await uploadAssetResumable({
        fileName: `clip-${kind}.mov`,
        mimeType: "video/quicktime",
        source,
        endpoint: "https://host/api/assets/uploads",
        httpStack: mockHttpStack,
        fetchImpl: (async (url: string | URL | Request) => {
          fetched.push(String(url));
          return new Response(
            JSON.stringify({
              attachments: [
                {
                  path: `uploads/u-${kind}/clip.mov`,
                  name: `clip-${kind}.mov`,
                  size: payload.byteLength,
                  mimeType: "video/quicktime",
                },
              ],
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }) as typeof fetch,
      });

      expect(uploaded.path).toBe(`uploads/u-${kind}/clip.mov`);
      expect(requests.map((r) => `${r.method} ${r.url}`)).toEqual([
        "POST https://host/api/assets/uploads",
        "PATCH https://host/api/assets/uploads/sess-real-1",
      ]);
      expect(received).toEqual(payload);
      expect(fetched).toEqual(["https://host/api/assets/uploads/sess-real-1"]);
    },
  );
});
