// Pure helpers for metered generative media sandbox routes in egress:
// - Vertex AI Nano Banana 3 (`vertex-image`): path model allowlist + constant-RAM TailBuffer for usageMetadata cost
// - BytePlus ModelArk Seedance 2.5 (`byteplus-seedance`): strict path/model allowlist + deterministic task row_id
//   deduplication so repeated GET status polls never double-charge the shared budget (even across replicas).
import { createHash } from "node:crypto";

export type RouteAuth = "vertex";
export type RouteMeterKind = "vertex-image" | "byteplus-seedance";

export interface VertexImagePricing {
  /** USD per 1M input tokens (text + image) */
  input: number;
  /** USD per 1M text + thinking output tokens */
  textOutput: number;
  /** USD per 1M image output tokens */
  imageOutput: number;
}

export interface BytePlusSeedanceModelPricing {
  /** USD per 1M tokens when input has no video (480p/720p) */
  noVideo: number;
  /** USD per 1M tokens when input includes video (480p/720p) */
  withVideo: number;
  /** Optional 1080p USD per 1M tokens (no video) */
  noVideo1080p?: number;
  /** Optional 1080p USD per 1M tokens (with video) */
  withVideo1080p?: number;
}

export type RouteMeter =
  | {
      kind: "vertex-image";
      models: string[];
      pricing: Record<string, VertexImagePricing>;
    }
  | {
      kind: "byteplus-seedance";
      models: string[];
      pricing: Record<string, BytePlusSeedanceModelPricing>;
    };

/** Constant-RAM rolling tail buffer: retains only the last `maxBytes` bytes of a response stream. */
export class TailBuffer {
  readonly #max: number;
  #buf: Buffer = Buffer.alloc(0);

  constructor(maxBytes = 32 * 1024) {
    this.#max = maxBytes;
  }

  get held(): number {
    return this.#buf.length;
  }

  push(chunk: Buffer): void {
    if (!chunk.length) return;
    if (chunk.length >= this.#max) {
      this.#buf = Buffer.from(chunk.subarray(chunk.length - this.#max));
      return;
    }
    const combined = this.#buf.length ? Buffer.concat([this.#buf, chunk]) : chunk;
    this.#buf = combined.length > this.#max ? Buffer.from(combined.subarray(combined.length - this.#max)) : Buffer.from(combined);
  }

  text(): string {
    return this.#buf.toString("utf8");
  }
}

/** Extracts the Vertex model id from `/models/<model>:generateContent`, or null for any other path/action. */
export function vertexImageModelFromPath(path: string): string | null {
  const m = /^\/models\/([a-zA-Z0-9._-]+):generateContent$/.exec(path);
  if (!m) return null;
  const id = m[1]!;
  if (id === "." || id === ".." || id.includes("..")) return null;
  return id;
}

/** Extracts `"usageMetadata": { ... }` from the trailing UTF-8 text of a Vertex generateContent JSON response
 *  and computes exact USD cost. Returns null when usageMetadata is absent or unparseable. */
export function extractVertexUsageCost(tailText: string, pricing: VertexImagePricing): number | null {
  const idx = tailText.lastIndexOf('"usageMetadata"');
  if (idx < 0) return null;
  const open = tailText.indexOf("{", idx);
  if (open < 0) return null;
  let depth = 0;
  let inStr = false;
  let esc = false;
  let end = -1;
  for (let i = open; i < tailText.length; i++) {
    const ch = tailText[i]!;
    if (inStr) {
      if (esc) esc = false;
      else if (ch === "\\") esc = true;
      else if (ch === '"') inStr = false;
      continue;
    }
    if (ch === '"') inStr = true;
    else if (ch === "{") depth++;
    else if (ch === "}") {
      depth--;
      if (depth === 0) {
        end = i;
        break;
      }
    }
  }
  if (end < 0) return null;
  let u: Record<string, unknown>;
  try {
    const parsed: unknown = JSON.parse(tailText.slice(open, end + 1));
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    u = parsed as Record<string, unknown>;
  } catch {
    return null;
  }
  const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) && v > 0 ? v : 0);
  const prompt = num(u.promptTokenCount);
  const thoughts = num(u.thoughtsTokenCount);
  let imageOut = 0;
  let textOut = thoughts;
  if (Array.isArray(u.candidatesTokensDetails) && u.candidatesTokensDetails.length > 0) {
    for (const d of u.candidatesTokensDetails) {
      if (!d || typeof d !== "object") continue;
      const rec = d as Record<string, unknown>;
      const count = num(rec.tokenCount);
      if (rec.modality === "IMAGE") imageOut += count;
      else textOut += count;
    }
  } else {
    imageOut = num(u.candidatesTokenCount);
  }
  const total = (prompt * pricing.input + textOut * pricing.textOutput + imageOut * pricing.imageOutput) / 1_000_000;
  return Number.isFinite(total) ? total : null;
}

const SAFE_SEG = /^[a-zA-Z0-9._-]+$/;

/** Strictly confines the BytePlus ModelArk `seedance` route to video generation tasks and file uploads. */
export function seedancePathAllowed(method: string, path: string): boolean {
  const m = method.toUpperCase();
  if (path === "/api/v3/contents/generations/tasks") return m === "POST" || m === "GET";
  if (path.startsWith("/api/v3/contents/generations/tasks/")) {
    const rest = path.slice("/api/v3/contents/generations/tasks/".length);
    return SAFE_SEG.test(rest) && (m === "GET" || m === "DELETE");
  }
  if (path === "/api/v3/files") return m === "POST" || m === "GET";
  if (path.startsWith("/api/v3/files/")) {
    const rest = path.slice("/api/v3/files/".length);
    return SAFE_SEG.test(rest) && (m === "GET" || m === "DELETE");
  }
  return false;
}

/** Validates a Seedance create-task JSON body against the configured model list and detects video inputs. */
export function inspectSeedanceCreateBody(
  rawText: string,
  allowedModels: readonly string[],
): { ok: true; model: string; hasVideo: boolean } | { ok: false; message: string } {
  let obj: Record<string, unknown>;
  try {
    const parsed: unknown = JSON.parse(rawText);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error("not object");
    obj = parsed as Record<string, unknown>;
  } catch {
    return { ok: false, message: "egress: seedance task body must be a JSON object" };
  }
  const model = typeof obj.model === "string" ? obj.model : "";
  if (!model || !allowedModels.includes(model)) {
    return { ok: false, message: `egress: seedance model ${JSON.stringify(model)} is not offered here` };
  }
  let hasVideo = false;
  if (Array.isArray(obj.content)) {
    for (const item of obj.content) {
      if (!item || typeof item !== "object") continue;
      const rec = item as Record<string, unknown>;
      if (rec.type === "video_url" || rec.video_url !== undefined) {
        hasVideo = true;
        break;
      }
    }
  }
  return { ok: true, model, hasVideo };
}

/** Deterministic UUIDv5-shaped identifier derived from a BytePlus task id so `egress_log`'s unique `row_id`
 *  deduplicates billed task rows across repeated GET polls and across replicas. */
export function seedanceTaskRowId(taskId: string): string {
  const h = createHash("sha256").update(`byteplus-seedance:task:${taskId}`).digest();
  // Set RFC 4122 version 5 + variant bits so the string is a valid canonical UUID
  h[6] = (h[6]! & 0x0f) | 0x50;
  h[8] = (h[8]! & 0x3f) | 0x80;
  const hex = h.subarray(0, 16).toString("hex");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`;
}

export interface SeedanceBilledTask {
  taskId: string;
  model: string;
  costUsd: number;
  rowId: string;
}

/** Parses a BytePlus ModelArk task-status JSON response; returns billing details only when `status === "succeeded"`. */
export function extractSeedanceTaskCost(
  bodyText: string,
  pricingByModel: Record<string, BytePlusSeedanceModelPricing>,
  hasVideo: boolean,
): SeedanceBilledTask | null {
  let obj: Record<string, unknown>;
  try {
    const parsed: unknown = JSON.parse(bodyText);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    obj = parsed as Record<string, unknown>;
  } catch {
    return null;
  }
  if (obj.status !== "succeeded") return null;
  const taskId = typeof obj.id === "string" && obj.id ? obj.id : "";
  const rawModel = typeof obj.model === "string" && obj.model ? obj.model : "";
  if (!taskId || !rawModel) return null;
  const p = pricingByModel[rawModel];
  if (!p) return null;
  const usage = obj.usage && typeof obj.usage === "object" ? (obj.usage as Record<string, unknown>) : null;
  const tokens =
    typeof usage?.total_tokens === "number" && Number.isFinite(usage.total_tokens) && usage.total_tokens > 0
      ? usage.total_tokens
      : typeof usage?.completion_tokens === "number" && Number.isFinite(usage.completion_tokens) && usage.completion_tokens > 0
        ? usage.completion_tokens
        : 0;
  if (tokens <= 0) return null;
  const res = typeof obj.resolution === "string" ? obj.resolution.toLowerCase() : "";
  const is1080p = res === "1080p" || res === "4k";
  const rate = is1080p
    ? hasVideo
      ? (p.withVideo1080p ?? p.withVideo)
      : (p.noVideo1080p ?? p.noVideo)
    : hasVideo
      ? p.withVideo
      : p.noVideo;
  const costUsd = (tokens * rate) / 1_000_000;
  return {
    taskId,
    model: `bytedance/${rawModel}`,
    costUsd,
    rowId: seedanceTaskRowId(taskId),
  };
}

/** Bounded in-memory tracker for Seedance task input flags and local budget-note deduplication. */
export class SeedanceTaskTracker {
  readonly #max: number;
  readonly #hasVideo = new Map<string, boolean>();
  readonly #billed = new Set<string>();

  constructor(maxEntries = 10_000) {
    this.#max = maxEntries;
  }

  remember(taskId: string, hasVideo: boolean): void {
    if (!taskId) return;
    this.#hasVideo.delete(taskId);
    this.#hasVideo.set(taskId, hasVideo);
    if (this.#hasVideo.size > this.#max) {
      const oldest = this.#hasVideo.keys().next().value;
      if (oldest !== undefined) this.#hasVideo.delete(oldest);
    }
  }

  hasVideo(taskId: string): boolean {
    return this.#hasVideo.get(taskId) ?? false;
  }

  /** Returns true the first time this replica sees `taskId` billed; false on subsequent polls. */
  markBilled(taskId: string): boolean {
    if (this.#billed.has(taskId)) return false;
    this.#billed.add(taskId);
    if (this.#billed.size > this.#max) {
      const oldest = this.#billed.values().next().value;
      if (oldest !== undefined) this.#billed.delete(oldest);
    }
    return true;
  }
}
