// Threat-intel DNS for every sandbox connection (docs/CHAT.md, "The sandbox internet rules"): names are resolved through
// malware-blocking resolvers, Cloudflare for Families "security" (1.1.1.2, 1.0.0.2: a blocked name answers 0.0.0.0 /
// ::) with Quad9 (9.9.9.9: a blocked name answers NXDOMAIN) when Cloudflare does not answer.
//
// Default resolution uses DNS-over-HTTPS (port 443, IP literal + SNI) so egress pods under strict port-53-blocked
// NetworkPolicies (e.g. Jarvis 4, which has no SOCKS exit pool) resolve names without opening public UDP/TCP 53,
// falling back to plain DNS (port 53) if DoH is unreachable. A blocked or nonexistent name is refused; a resolver
// failure is refused too (fail closed). Answers are cached for their TTL (30 s to 5 min).
import { Resolver } from "node:dns/promises";
import { request as httpsRequest } from "node:https";
import { isIP } from "node:net";
import { normHost } from "./netguard.ts";

export const THREAT_DNS_SERVERS = ["1.1.1.2", "1.0.0.2", "9.9.9.9"];

export interface DohEndpoint {
  /** IP literal (never a hostname: name resolution is what we are performing). */
  host: string;
  port: number;
  /** TLS SNI and HTTP Host header. */
  servername: string;
  path: string;
}

export const THREAT_DOH_ENDPOINTS: readonly DohEndpoint[] = [
  { host: "1.1.1.2", port: 443, servername: "security.cloudflare-dns.com", path: "/dns-query" },
  { host: "1.0.0.2", port: 443, servername: "security.cloudflare-dns.com", path: "/dns-query" },
];

/** Why a name was refused: blocked as a threat (0.0.0.0/::), no such name (NXDOMAIN), or no resolver answered. */
export class DnsRefusal extends Error {
  readonly reason: "deny:threat" | "deny:nxdomain" | "deny:dns";
  constructor(reason: DnsRefusal["reason"], message: string) {
    super(message);
    this.reason = reason;
  }
}

type Answer = { addrs: string[] } | { refusal: DnsRefusal };

export class ThreatResolver {
  readonly #r: Resolver;
  readonly #doh: readonly DohEndpoint[];
  readonly #timeoutMs: number;
  readonly #cache = new Map<string, { until: number; a: Answer }>();
  constructor(
    servers: string[] = THREAT_DNS_SERVERS,
    timeoutMs = 2000,
    doh: readonly DohEndpoint[] = servers === THREAT_DNS_SERVERS ? THREAT_DOH_ENDPOINTS : [],
  ) {
    this.#r = new Resolver({ timeout: timeoutMs, tries: 2 });
    this.#r.setServers(servers);
    this.#doh = doh;
    this.#timeoutMs = timeoutMs;
  }

  /** The addresses of `host` (IPv4 first); throws DnsRefusal. An IP literal is returned as is. */
  async resolve(host: string): Promise<string[]> {
    const h = normHost(host);
    if (isIP(h)) return [h];
    const hit = this.#cache.get(h);
    let a: Answer;
    if (hit && hit.until > Date.now()) a = hit.a;
    else {
      const r = await this.#lookup(h);
      a = r.a;
      if (this.#cache.size > 10_000) this.#cache.clear();
      this.#cache.set(h, { until: Date.now() + Math.min(300, Math.max(30, r.ttl)) * 1000, a });
    }
    if ("refusal" in a) throw a.refusal;
    return a.addrs;
  }

  async #lookup(h: string): Promise<{ a: Answer; ttl: number }> {
    let dohCodes: string[] = [];
    for (const ep of this.#doh) {
      const [v4, v6] = await Promise.all([this.#dohQuery(ep, h, "A", 1), this.#dohQuery(ep, h, "AAAA", 28)]);
      if (v4.recs !== undefined || v6.recs !== undefined || v4.code === "ENOTFOUND" || v6.code === "ENOTFOUND") {
        return classify(h, v4, v6);
      }
      dohCodes = [v4.code, v6.code].filter((c): c is string => Boolean(c));
    }
    const [v4, v6] = await Promise.all([this.#r.resolve4(h, { ttl: true }).then(ok, fail), this.#r.resolve6(h, { ttl: true }).then(ok, fail)]);
    const res = classify(h, v4, v6);
    if ("refusal" in res.a && res.a.refusal.reason === "deny:dns" && dohCodes.length) {
      const all = [...dohCodes, v4.code, v6.code].filter(Boolean).join(", ");
      return { a: { refusal: new DnsRefusal("deny:dns", `could not resolve ${h} (${all})`) }, ttl: 5 };
    }
    return res;
  }

  #dohQuery(ep: DohEndpoint, h: string, rrtype: "A" | "AAAA", typeNum: 1 | 28): Promise<Got> {
    return new Promise((resolve) => {
      const req = httpsRequest(
        {
          host: ep.host,
          port: ep.port,
          method: "GET",
          path: `${ep.path}?name=${encodeURIComponent(h)}&type=${rrtype}`,
          servername: ep.servername,
          headers: { host: ep.servername, accept: "application/dns-json" },
          timeout: this.#timeoutMs,
        },
        (res) => {
          const chunks: Buffer[] = [];
          res.on("data", (c: Buffer) => chunks.push(c));
          res.on("end", () => {
            if (res.statusCode !== 200) return resolve({ code: `DOH_HTTP_${res.statusCode ?? 0}` });
            try {
              const body = JSON.parse(Buffer.concat(chunks).toString("utf8")) as {
                Status?: number;
                Answer?: { type?: number; TTL?: number; data?: string }[];
              };
              if (body.Status === 3) return resolve({ code: "ENOTFOUND" });
              if (body.Status !== 0) return resolve({ code: `DOH_RCODE_${body.Status ?? "ERR"}` });
              const recs = (body.Answer ?? [])
                .filter((a) => a.type === typeNum && typeof a.data === "string" && isIP(a.data) !== 0)
                .map((a) => ({ address: a.data!, ttl: typeof a.TTL === "number" && a.TTL > 0 ? a.TTL : 60 }));
              return resolve(recs.length ? { recs } : { code: "ENODATA" });
            } catch {
              return resolve({ code: "DOH_BAD_JSON" });
            }
          });
        },
      );
      req.on("timeout", () => {
        req.destroy();
        resolve({ code: "DOH_TIMEOUT" });
      });
      req.on("error", (e: NodeJS.ErrnoException) => resolve({ code: `DOH_${e.code ?? "ERROR"}` }));
      req.end();
    });
  }
}

function classify(h: string, v4: Got, v6: Got): { a: Answer; ttl: number } {
  const recs = [...(v4.recs ?? []), ...(v6.recs ?? [])];
  const ttl = recs.length ? Math.min(...recs.map((x) => x.ttl)) : 60;
  if (recs.some((x) => x.address === "0.0.0.0" || x.address === "::"))
    return { a: { refusal: new DnsRefusal("deny:threat", `${h} is blocked as a security threat (malware or phishing)`) }, ttl };
  if (recs.length) return { a: { addrs: recs.map((x) => x.address) }, ttl };
  const codes = [v4.code, v6.code];
  if (codes.includes("ENOTFOUND")) return { a: { refusal: new DnsRefusal("deny:nxdomain", `${h} does not exist (or is blocked as a security threat)`) }, ttl: 60 };
  if (codes.every((c) => c === "ENODATA")) return { a: { refusal: new DnsRefusal("deny:nxdomain", `${h} has no address`) }, ttl: 60 };
  return { a: { refusal: new DnsRefusal("deny:dns", `could not resolve ${h} (${codes.filter(Boolean).join(", ")})`) }, ttl: 5 };
}

type Got = { recs?: { address: string; ttl: number }[]; code?: string };
const ok = (recs: { address: string; ttl: number }[]): Got => ({ recs });
const fail = (e: unknown): Got => ({ code: String((e as { code?: string }).code ?? "ERROR") });
