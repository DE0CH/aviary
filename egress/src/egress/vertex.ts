// Google Cloud Vertex AI authentication and endpoint routing for egress (OpenAI-compatible Chat Completions API).
// Uses Node's built-in crypto/http/https only (zero extra dependencies): signs a short-lived RS256 JWT with the
// service account's private key, exchanges it at Google's OAuth2 token endpoint for a 1-hour Bearer token, caches it
// in memory with a 5-minute refresh margin, and deduplicates concurrent refreshes.
import { createSign } from "node:crypto";
import { request as httpRequest } from "node:http";
import { request as httpsRequest, type Agent as HttpsAgent } from "node:https";
import { internalHost } from "./exit.ts";

export interface VertexConfig {
  project: string;
  location: string;
  /** env variable holding the Google Cloud service account JSON key */
  serviceAccountEnv: string;
  /** tests only: override https://[location-]aiplatform.googleapis.com */
  apiOrigin?: string;
}

export interface VertexServiceAccount {
  clientEmail: string;
  privateKey: string;
  tokenUri: string;
}

const DEFAULT_TOKEN_URI = "https://oauth2.googleapis.com/token";
const SCOPE = "https://www.googleapis.com/auth/cloud-platform";
const REFRESH_MARGIN_MS = 5 * 60 * 1000;
const TOKEN_TIMEOUT_MS = 15_000;

export function parseServiceAccount(raw: string, label = "Vertex service account JSON"): VertexServiceAccount {
  let o: Record<string, unknown>;
  try {
    const v: unknown = JSON.parse(raw);
    if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error("not an object");
    o = v as Record<string, unknown>;
  } catch {
    throw new Error(`${label} is not valid JSON`);
  }
  const clientEmail = typeof o.client_email === "string" && o.client_email ? o.client_email : "";
  const privateKey = typeof o.private_key === "string" && o.private_key ? o.private_key : "";
  const tokenUri = typeof o.token_uri === "string" && o.token_uri ? o.token_uri : DEFAULT_TOKEN_URI;
  if (!clientEmail || !privateKey) throw new Error(`${label} must contain client_email and private_key`);
  return { clientEmail, privateKey, tokenUri };
}

/** Vertex AI OpenAI-compatible URL for a `/v1/...` model path (e.g. `/v1/chat/completions`). */
export function vertexEndpointUrl(v: VertexConfig, rest: string): string {
  const origin = v.apiOrigin
    ? v.apiOrigin.replace(/\/$/, "")
    : v.location === "global"
      ? "https://aiplatform.googleapis.com"
      : `https://${v.location}-aiplatform.googleapis.com`;
  const sub = rest.startsWith("/v1/") ? rest.slice(3) : rest;
  return `${origin}/v1/projects/${encodeURIComponent(v.project)}/locations/${encodeURIComponent(v.location)}/endpoints/openapi${sub}`;
}

const b64u = (v: unknown): string => Buffer.from(typeof v === "string" ? v : JSON.stringify(v)).toString("base64url");

export class VertexAuth {
  readonly #sa: VertexServiceAccount;
  readonly #agent: HttpsAgent | undefined;
  readonly #now: () => number;
  #cached: { token: string; expiresAt: number } | null = null;
  #inflight: Promise<string> | null = null;

  constructor(sa: VertexServiceAccount, opts: { agent?: HttpsAgent; now?: () => number } = {}) {
    this.#sa = sa;
    this.#agent = opts.agent;
    this.#now = opts.now ?? (() => Date.now());
  }

  async token(): Promise<string> {
    if (this.#cached && this.#now() < this.#cached.expiresAt - REFRESH_MARGIN_MS) return this.#cached.token;
    if (!this.#inflight) {
      this.#inflight = this.#exchange().finally(() => {
        this.#inflight = null;
      });
    }
    return this.#inflight;
  }

  async #exchange(): Promise<string> {
    const nowSec = Math.floor(this.#now() / 1000);
    const header = b64u({ alg: "RS256", typ: "JWT" });
    const claim = b64u({
      iss: this.#sa.clientEmail,
      scope: SCOPE,
      aud: this.#sa.tokenUri,
      iat: nowSec,
      exp: nowSec + 3600,
    });
    const sig = createSign("RSA-SHA256").update(`${header}.${claim}`).sign(this.#sa.privateKey, "base64url");
    const body = new URLSearchParams({
      grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
      assertion: `${header}.${claim}.${sig}`,
    }).toString();

    const u = new URL(this.#sa.tokenUri);
    const mk = u.protocol === "https:" ? httpsRequest : httpRequest;
    const viaExit = this.#agent && u.protocol === "https:" && !internalHost(u.hostname) ? { agent: this.#agent } : {};
    const raw = await new Promise<{ status: number; body: string }>((resolve, reject) => {
      const req = mk(
        {
          protocol: u.protocol,
          hostname: u.hostname,
          port: u.port || undefined,
          method: "POST",
          path: `${u.pathname}${u.search}`,
          headers: {
            host: u.host,
            "content-type": "application/x-www-form-urlencoded",
            "content-length": String(Buffer.byteLength(body)),
            "accept-encoding": "identity",
          },
          timeout: TOKEN_TIMEOUT_MS,
          ...viaExit,
        },
        (res) => {
          const parts: Buffer[] = [];
          res.on("data", (c: Buffer) => parts.push(c));
          res.on("end", () => resolve({ status: res.statusCode ?? 502, body: Buffer.concat(parts).toString("utf8") }));
          res.on("error", reject);
        },
      );
      req.on("timeout", () => req.destroy(new Error("Vertex OAuth token timeout")));
      req.on("error", reject);
      req.end(body);
    });
    if (raw.status < 200 || raw.status >= 300) throw new Error(`Vertex OAuth token HTTP ${raw.status}: ${raw.body.slice(0, 200)}`);
    const parsed = JSON.parse(raw.body) as { access_token?: unknown; expires_in?: unknown };
    if (typeof parsed.access_token !== "string" || !parsed.access_token) throw new Error("Vertex OAuth token response missing access_token");
    const ttlSec = typeof parsed.expires_in === "number" && parsed.expires_in > 0 ? parsed.expires_in : 3600;
    this.#cached = { token: parsed.access_token, expiresAt: this.#now() + ttlSec * 1000 };
    return parsed.access_token;
  }
}
