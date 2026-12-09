/**
 * Resumable chunked project file upload queue powered by `tus-js-client` (tus v1.0.0).
 * - Splits uploads into 5 MiB PATCH chunks (well under Cloudflare's 100 MB request cap).
 * - Automatically retries transient network / 5xx / 409-offset-mismatch errors with backoff.
 * - Pauses safely on browser `offline` (preserving server `.part` file) and auto-resumes on `online`.
 * - Persists upload fingerprints in localStorage so interrupted uploads resume across reloads.
 * - Dynamically imports `tus-js-client` so it adds 0 KB to the initial app bundle.
 */
import { accessHeaders } from "@/yyc/access-token";
import { wrapTusHttpStack, type TusHttpStack } from "@/yyc/tus-http-stack";

export const PROJECT_TUS_CHUNK_SIZE = 5 * 1024 * 1024;
export const PROJECT_TUS_RETRY_DELAYS = [0, 1000, 3000, 5000, 10000, 15000];

export type ProjectUploadStatus =
  | "uploading"
  | "retrying"
  | "waiting_network"
  | "paused"
  | "done"
  | "error";

export interface ProjectUploadItem {
  id: string;
  fileName: string;
  totalBytes: number;
  uploadedBytes: number;
  speedBps: number;
  status: ProjectUploadStatus;
  retryCount: number;
  error: string | null;
}

export interface TusUploadOptions {
  endpoint: string;
  chunkSize: number;
  retryDelays: number[];
  metadata: Record<string, string>;
  headers?: Record<string, string>;
  storeFingerprintForResuming?: boolean;
  removeFingerprintOnSuccess?: boolean;
  httpStack?: TusHttpStack;
  onBeforeRequest?: (req: { getUnderlyingObject?: () => unknown }) => void;
  onProgress?: (bytesUploaded: number, bytesTotal: number) => void;
  onShouldRetry?: (err: unknown, retryAttempt: number, options: TusUploadOptions) => boolean;
  onError?: (err: unknown) => void;
  onSuccess?: () => void;
}

export interface TusUploadHandle {
  url: string | null;
  findPreviousUploads(): Promise<unknown[]>;
  resumeFromPreviousUpload(previousUpload: unknown): void;
  start(): void;
  abort(shouldTerminate?: boolean): Promise<void> | void;
}

export type TusUploadFactory = (file: Blob, options: TusUploadOptions) => TusUploadHandle;

export interface ProjectUploadManagerConfig {
  projectId: string;
  endpoint: string;
  createUpload?: TusUploadFactory;
  httpStack?: TusHttpStack;
  onChange?: (items: ProjectUploadItem[]) => void;
  onFileCompleted?: (fileName: string) => void;
}

function responseStatus(err: unknown): number | null {
  if (!err || typeof err !== "object") return null;
  const orig = (err as { originalResponse?: { getStatus?: () => number } }).originalResponse;
  if (orig && typeof orig.getStatus === "function") {
    const s = orig.getStatus();
    if (typeof s === "number" && Number.isFinite(s)) return s;
  }
  return null;
}

function errorMessage(err: unknown): string {
  if (err instanceof Error && err.message) return err.message;
  return "上載失敗，請重試";
}

interface InternalEntry {
  item: ProjectUploadItem;
  handle: TusUploadHandle | null;
  lastProgressMs: number;
  lastProgressBytes: number;
}

let nextUploadLocalId = 1;

export class ProjectUploadManager {
  private readonly cfg: ProjectUploadManagerConfig;
  private readonly entries = new Map<string, InternalEntry>();
  private readonly order: string[] = [];

  constructor(cfg: ProjectUploadManagerConfig) {
    this.cfg = cfg;
  }

  getItems(): ProjectUploadItem[] {
    return this.order
      .map((id) => this.entries.get(id)?.item)
      .filter((x): x is ProjectUploadItem => Boolean(x))
      .map((x) => ({ ...x }));
  }

  private notify(): void {
    this.cfg.onChange?.(this.getItems());
  }

  enqueue(file: Blob, fileName: string): string {
    const id = `up_${nextUploadLocalId++}`;
    const item: ProjectUploadItem = {
      id,
      fileName,
      totalBytes: file.size,
      uploadedBytes: 0,
      speedBps: 0,
      status: "uploading",
      retryCount: 0,
      error: null,
    };
    const entry: InternalEntry = {
      item,
      handle: null,
      lastProgressMs: Date.now(),
      lastProgressBytes: 0,
    };
    this.entries.set(id, entry);
    this.order.unshift(id);
    this.notify();
    void this.startEntry(entry, file);
    return id;
  }

  private async loadTusHandle(file: Blob, options: TusUploadOptions): Promise<TusUploadHandle> {
    const tus = await import("tus-js-client");
    const baseStack =
      this.cfg.httpStack ?? (tus.defaultOptions.httpStack as unknown as TusHttpStack);
    const resolvedOptions: TusUploadOptions = {
      ...options,
      httpStack: wrapTusHttpStack(baseStack, options.endpoint),
    };
    return new tus.Upload(
      file,
      resolvedOptions as unknown as ConstructorParameters<typeof tus.Upload>[1],
    ) as unknown as TusUploadHandle;
  }

  private async startEntry(entry: InternalEntry, file: Blob): Promise<void> {
    const options: TusUploadOptions = {
      endpoint: this.cfg.endpoint,
      chunkSize: PROJECT_TUS_CHUNK_SIZE,
      retryDelays: PROJECT_TUS_RETRY_DELAYS,
      storeFingerprintForResuming: true,
      removeFingerprintOnSuccess: true,
      headers: { ...accessHeaders() },
      metadata: {
        filename: entry.item.fileName,
        path: entry.item.fileName,
      },
      onBeforeRequest: (req) => {
        const xhr = req.getUnderlyingObject?.() as { withCredentials?: boolean } | undefined;
        if (xhr && "withCredentials" in xhr) {
          xhr.withCredentials = true;
        }
      },
      onProgress: (bytesUploaded, bytesTotal) => {
        const now = Date.now();
        const dtSec = Math.max(0.1, (now - entry.lastProgressMs) / 1000);
        const delta = Math.max(0, bytesUploaded - entry.lastProgressBytes);
        entry.lastProgressMs = now;
        entry.lastProgressBytes = bytesUploaded;
        entry.item.uploadedBytes = bytesUploaded;
        entry.item.totalBytes = bytesTotal || entry.item.totalBytes;
        entry.item.speedBps = Math.round(delta / dtSec);
        if (entry.item.status === "retrying") {
          entry.item.status = "uploading";
        }
        this.notify();
      },
      onShouldRetry: (err, retryAttempt) => {
        const status = responseStatus(err);
        // Never retry permanent 4xx errors, EXCEPT 409 (offset_mismatch -> resync via HEAD),
        // 408 (timeout), and 429 (rate limit).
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
        entry.item.status = "retrying";
        entry.item.retryCount = retryAttempt;
        entry.item.speedBps = 0;
        this.notify();
        return true;
      },
      onError: (err) => {
        if (entry.item.status === "paused" || entry.item.status === "waiting_network") {
          return;
        }
        entry.item.status = "error";
        entry.item.speedBps = 0;
        entry.item.error = errorMessage(err);
        this.notify();
      },
      onSuccess: () => {
        entry.item.uploadedBytes = entry.item.totalBytes;
        entry.item.speedBps = 0;
        entry.item.status = "done";
        entry.item.error = null;
        this.notify();
        this.cfg.onFileCompleted?.(entry.item.fileName);
      },
    };

    try {
      const handle = this.cfg.createUpload
        ? this.cfg.createUpload(file, options)
        : await this.loadTusHandle(file, options);
      if (!this.entries.has(entry.item.id)) {
        // Cancelled before handle was ready
        return;
      }
      entry.handle = handle;
      try {
        const prev = await handle.findPreviousUploads();
        if (prev.length > 0) {
          handle.resumeFromPreviousUpload(prev[0]);
        }
      } catch {
        // Ignore storage lookup errors and start fresh
      }
      if (this.entries.has(entry.item.id) && entry.item.status === "uploading") {
        handle.start();
      }
    } catch (err) {
      entry.item.status = "error";
      entry.item.error = errorMessage(err);
      this.notify();
    }
  }

  async pause(id: string): Promise<void> {
    const entry = this.entries.get(id);
    if (!entry || entry.item.status === "done") return;
    entry.item.status = "paused";
    entry.item.speedBps = 0;
    await entry.handle?.abort(false);
    this.notify();
  }

  resume(id: string): void {
    const entry = this.entries.get(id);
    if (!entry || entry.item.status === "done") return;
    entry.item.status = "uploading";
    entry.item.error = null;
    entry.lastProgressMs = Date.now();
    entry.lastProgressBytes = entry.item.uploadedBytes;
    entry.handle?.start();
    this.notify();
  }

  async cancel(id: string): Promise<void> {
    const entry = this.entries.get(id);
    if (!entry) return;
    this.entries.delete(id);
    const idx = this.order.indexOf(id);
    if (idx >= 0) this.order.splice(idx, 1);
    try {
      await entry.handle?.abort(true);
    } catch {
      // Ignore abort errors on cleanup
    }
    this.notify();
  }

  async handleOffline(): Promise<void> {
    let changed = false;
    for (const entry of this.entries.values()) {
      if (entry.item.status === "uploading" || entry.item.status === "retrying") {
        entry.item.status = "waiting_network";
        entry.item.speedBps = 0;
        await entry.handle?.abort(false);
        changed = true;
      }
    }
    if (changed) this.notify();
  }

  handleOnline(): void {
    let changed = false;
    for (const entry of this.entries.values()) {
      if (entry.item.status === "waiting_network") {
        entry.item.status = "uploading";
        entry.lastProgressMs = Date.now();
        entry.lastProgressBytes = entry.item.uploadedBytes;
        entry.handle?.start();
        changed = true;
      }
    }
    if (changed) this.notify();
  }

  clearDone(): void {
    let changed = false;
    for (const [id, entry] of [...this.entries.entries()]) {
      if (entry.item.status === "done") {
        this.entries.delete(id);
        const idx = this.order.indexOf(id);
        if (idx >= 0) this.order.splice(idx, 1);
        changed = true;
      }
    }
    if (changed) this.notify();
  }
}
