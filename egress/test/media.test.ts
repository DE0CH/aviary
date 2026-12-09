// Metered generative media routes in egress (Vertex AI Nano Banana 3 & BytePlus ModelArk Seedance 2.5):
// - config parsing & validation for route `auth: "vertex"` and `meter` (`vertex-image` | `byteplus-seedance`)
// - pure helpers: TailBuffer constant-RAM usageMetadata extraction, Vertex model path allowlist, Seedance path/body
//   checks, and deterministic task-ID row_id deduplication so repeated GET polls never double-charge the budget
// - end-to-end Egress proxy tests against fake upstreams for auth injection, identity stripping, budget enforcement,
//   streaming multi-MB image responses, and Seedance POST -> GET metering
import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer, request as httpRequest, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { HostPolicy } from "../src/egress/allowlist.ts";
import type { BudgetGate, BudgetStatus } from "../src/egress/budget.ts";
import { checkInjectEnv, parseEgressConfig } from "../src/egress/config.ts";
import type { EgressLog, EgressRow } from "../src/egress/egresslog.ts";
import {
  extractSeedanceTaskCost,
  extractVertexUsageCost,
  inspectSeedanceCreateBody,
  seedancePathAllowed,
  seedanceTaskRowId,
  TailBuffer,
  vertexImageModelFromPath,
} from "../src/egress/media.ts";
import { Egress } from "../src/egress/proxy.ts";

function fakeSa(tokenUri: string): string {
  const { privateKey } = generateKeyPairSync("rsa", {
    modulusLength: 2048,
    publicKeyEncoding: { type: "spki", format: "pem" },
    privateKeyEncoding: { type: "pkcs8", format: "pem" },
  });
  return JSON.stringify({
    type: "service_account",
    project_id: "yyc-ai-vertex",
    client_email: "yyc-ai-egress@yyc-ai-vertex.iam.gserviceaccount.com",
    private_key: privateKey,
    token_uri: tokenUri,
  });
}

function baseConfig(extra: Record<string, unknown> = {}) {
  return {
    product: { name: "YYC AI", locale: "zh-HK" },
    models: [
      { id: "deepseek/deepseek-v4.1-flash-1017", label: "DeepSeek", harness: "qwen", reasoning: "high", thinking: ["none", "low", "high", "max"], providers: ["deepinfra/fp8"] },
    ],
    defaultModel: "deepseek/deepseek-v4.1-flash-1017",
    titleModel: "deepseek/deepseek-v4.1-flash-1017",
    contextTokens: 1048576,
    vertex: { project: "yyc-ai-vertex", location: "global", serviceAccountEnv: "VERTEX_SERVICE_ACCOUNT_JSON" },
    routes: [
      { name: "model", upstream: "https://openrouter.ai/api", model: true, inject: { Authorization: "Bearer ${OPENROUTER_API_KEY}" }, allowPaths: ["/v1/chat/completions"] },
      { name: "tools", upstream: "http://tools", inject: { Authorization: "Bearer ${TOOLS_KEY}" }, allowPaths: ["/v1/"] },
      {
        name: "image",
        upstream: "https://aiplatform.googleapis.com/v1/projects/yyc-ai-vertex/locations/global/publishers/google",
        auth: "vertex",
        inject: {},
        allowPaths: ["/models/"],
        identity: false,
        timeoutSeconds: 180,
        meter: {
          kind: "vertex-image",
          models: ["gemini-nano-banana-3"],
          pricing: {
            "gemini-nano-banana-3": { input: 1.5, textOutput: 7.5, imageOutput: 30 },
          },
        },
      },
      {
        name: "seedance",
        upstream: "https://ark.ap-southeast.bytepluses.com",
        inject: { Authorization: "Bearer ${BYTEPLUS_ARK_API_KEY}" },
        allowPaths: ["/api/v3/"],
        identity: false,
        timeoutSeconds: 300,
        meter: {
          kind: "byteplus-seedance",
          models: ["dreamina-seedance-2-5-260628", "dreamina-seedance-2-5-flash-261115"],
          pricing: {
            "dreamina-seedance-2-5-260628": { noVideo: 10.7, withVideo: 6.4, noVideo1080p: 11.7, withVideo1080p: 7.0 },
            "dreamina-seedance-2-5-flash-261115": { noVideo: 7.0, withVideo: 4.3 },
          },
        },
      },
    ],
    selfHosts: ["10.202.1.1"],
    ...extra,
  };
}

test("config: parses route auth and meter, rejects invalid route metering configs", () => {
  const cfg = parseEgressConfig(baseConfig());
  const img = cfg.routes.find((r) => r.name === "image")!;
  assert.equal(img.auth, "vertex");
  assert.equal(img.meter?.kind, "vertex-image");
  assert.deepEqual(img.meter?.models, ["gemini-nano-banana-3"]);

  const sd = cfg.routes.find((r) => r.name === "seedance")!;
  assert.equal(sd.auth, undefined);
  assert.equal(sd.meter?.kind, "byteplus-seedance");
  assert.deepEqual(sd.meter?.models, ["dreamina-seedance-2-5-260628", "dreamina-seedance-2-5-flash-261115"]);

  // auth: "vertex" requires top-level vertex block
  assert.throws(() => parseEgressConfig(baseConfig({ vertex: undefined })), /vertex/);

  // unknown auth
  const badAuth = baseConfig();
  (badAuth.routes[2] as Record<string, unknown>).auth = "aws";
  assert.throws(() => parseEgressConfig(badAuth), /auth/);

  // missing pricing for listed model
  const badPricing = baseConfig();
  ((badPricing.routes[2] as Record<string, unknown>).meter as Record<string, unknown>).pricing = {};
  assert.throws(() => parseEgressConfig(badPricing), /pricing/);

  // negative pricing
  const negPricing = baseConfig();
  (((negPricing.routes[3] as Record<string, unknown>).meter as Record<string, unknown>).pricing as Record<string, unknown>)[
    "dreamina-seedance-2-5-flash-261115"
  ] = { noVideo: -1, withVideo: 4.3 };
  assert.throws(() => parseEgressConfig(negPricing), /pricing/);

  // checkInjectEnv validates both BYTEPLUS_ARK_API_KEY and VERTEX_SERVICE_ACCOUNT_JSON
  const sa = fakeSa("https://oauth2.googleapis.com/token");
  checkInjectEnv(cfg, { OPENROUTER_API_KEY: "or", TOOLS_KEY: "t", BYTEPLUS_ARK_API_KEY: "bp", VERTEX_SERVICE_ACCOUNT_JSON: sa });
  assert.throws(() => checkInjectEnv(cfg, { OPENROUTER_API_KEY: "or", TOOLS_KEY: "t", VERTEX_SERVICE_ACCOUNT_JSON: sa }), /BYTEPLUS_ARK_API_KEY/);
});

test("media pure logic: vertexImageModelFromPath, TailBuffer + extractVertexUsageCost", () => {
  assert.equal(vertexImageModelFromPath("/models/gemini-nano-banana-3:generateContent"), "gemini-nano-banana-3");
  assert.equal(vertexImageModelFromPath("/models/gemini-nano-banana-3:streamGenerateContent"), null);
  assert.equal(vertexImageModelFromPath("/models/../gemini-nano-banana-3:generateContent"), null);
  assert.equal(vertexImageModelFromPath("/models/"), null);

  // Constant-RAM TailBuffer on a 6 MiB image response extracts usageMetadata from the end
  const tb = new TailBuffer(32 * 1024);
  const hugeImg = "A".repeat(6 * 1024 * 1024);
  const full = JSON.stringify({
    candidates: [{ content: { parts: [{ inlineData: { mimeType: "image/png", data: hugeImg } }] } }],
    usageMetadata: {
      promptTokenCount: 12,
      candidatesTokenCount: 1120,
      totalTokenCount: 1549,
      candidatesTokensDetails: [{ modality: "IMAGE", tokenCount: 1120 }],
      thoughtsTokenCount: 417,
    },
    modelVersion: "gemini-nano-banana-3",
  });
  for (let i = 0; i < full.length; i += 65_536) {
    tb.push(Buffer.from(full.slice(i, i + 65_536)));
  }
  assert.ok(tb.held <= 32 * 1024, `TailBuffer held ${tb.held} > 32 KiB`);
  const cost = extractVertexUsageCost(tb.text(), { input: 1.5, textOutput: 7.5, imageOutput: 30 });
  // (12 * 1.5 + 417 * 7.5 + 1120 * 30) / 1_000_000 = 0.0367455
  assert.ok(cost !== null && Math.abs(cost - 0.0367455) < 1e-10, `expected 0.0367455, got ${cost}`);

  // Text + image output mixed
  const mixed = JSON.stringify({
    usageMetadata: {
      promptTokenCount: 1000,
      candidatesTokensDetails: [
        { modality: "TEXT", tokenCount: 200 },
        { modality: "IMAGE", tokenCount: 1680 },
      ],
      thoughtsTokenCount: 100,
    },
  });
  const costMixed = extractVertexUsageCost(mixed, { input: 1.5, textOutput: 7.5, imageOutput: 30 });
  // (1000*1.5 + 300*7.5 + 1680*30) / 1e6 = (1500 + 2250 + 50400) / 1e6 = 0.05415
  assert.ok(costMixed !== null && Math.abs(costMixed - 0.05415) < 1e-10, `expected 0.05415, got ${costMixed}`);
});

test("media pure logic: Seedance paths, body inspection, and deterministic task cost/row_id", () => {
  assert.equal(seedancePathAllowed("POST", "/api/v3/contents/generations/tasks"), true);
  assert.equal(seedancePathAllowed("GET", "/api/v3/contents/generations/tasks"), true);
  assert.equal(seedancePathAllowed("GET", "/api/v3/contents/generations/tasks/cgt-20261209-abc"), true);
  assert.equal(seedancePathAllowed("DELETE", "/api/v3/contents/generations/tasks/cgt-20261209-abc"), true);
  assert.equal(seedancePathAllowed("POST", "/api/v3/files"), true);
  assert.equal(seedancePathAllowed("GET", "/api/v3/files/file-123"), true);
  assert.equal(seedancePathAllowed("DELETE", "/api/v3/files/file-123"), true);
  // Disallowed endpoints on the same BytePlus API host
  assert.equal(seedancePathAllowed("POST", "/api/v3/chat/completions"), false);
  assert.equal(seedancePathAllowed("POST", "/api/v3/images/generations"), false);
  assert.equal(seedancePathAllowed("POST", "/api/v3/contents/generations/tasks/extra/deep"), false);

  const allowed = ["dreamina-seedance-2-5-260628", "dreamina-seedance-2-5-flash-261115"];
  const r1 = inspectSeedanceCreateBody(
    JSON.stringify({ model: "dreamina-seedance-2-5-260628", content: [{ type: "text", text: "hi" }] }),
    allowed,
  );
  assert.deepEqual(r1, { ok: true, model: "dreamina-seedance-2-5-260628", hasVideo: false });

  const r2 = inspectSeedanceCreateBody(
    JSON.stringify({
      model: "dreamina-seedance-2-5-260628",
      content: [
        { type: "text", text: "edit" },
        { type: "video_url", video_url: { url: "https://example.com/v.mp4" }, role: "reference_video" },
      ],
    }),
    allowed,
  );
  assert.deepEqual(r2, { ok: true, model: "dreamina-seedance-2-5-260628", hasVideo: true });

  const rBad = inspectSeedanceCreateBody(JSON.stringify({ model: "doubao-pro-32k", content: [] }), allowed);
  assert.equal(rBad.ok, false);

  // Deterministic UUID format for row_id deduplication across polls and replicas
  const id1 = seedanceTaskRowId("cgt-20261209-xyz");
  const id2 = seedanceTaskRowId("cgt-20261209-xyz");
  const id3 = seedanceTaskRowId("cgt-20261209-other");
  assert.equal(id1, id2);
  assert.notEqual(id1, id3);
  assert.match(id1, /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);

  const pricing = {
    "dreamina-seedance-2-5-260628": { noVideo: 10.7, withVideo: 6.4, noVideo1080p: 11.7, withVideo1080p: 7.0 },
    "dreamina-seedance-2-5-flash-261115": { noVideo: 7.0, withVideo: 4.3 },
  };
  // Running task -> null (not billed yet)
  assert.equal(extractSeedanceTaskCost(JSON.stringify({ id: "cgt-1", model: "dreamina-seedance-2-5-260628", status: "running" }), pricing, false), null);
  // Succeeded 720p noVideo -> 108900 * 10.7 / 1e6
  const s720 = extractSeedanceTaskCost(
    JSON.stringify({ id: "cgt-1", model: "dreamina-seedance-2-5-260628", status: "succeeded", resolution: "720p", usage: { completion_tokens: 108900, total_tokens: 108900 } }),
    pricing,
    false,
  );
  assert.ok(s720 !== null);
  assert.equal(s720.taskId, "cgt-1");
  assert.equal(s720.model, "bytedance/dreamina-seedance-2-5-260628");
  assert.ok(Math.abs(s720.costUsd - 108900 * 10.7 / 1_000_000) < 1e-10);
  // Succeeded 1080p withVideo -> 200000 * 7.0 / 1e6 = 1.40
  const s1080 = extractSeedanceTaskCost(
    JSON.stringify({ id: "cgt-2", model: "dreamina-seedance-2-5-260628", status: "succeeded", resolution: "1080p", usage: { total_tokens: 200000 } }),
    pricing,
    true,
  );
  assert.ok(s1080 !== null && Math.abs(s1080.costUsd - 1.4) < 1e-10);
});

test("Egress proxy: meters Vertex AI image route and BytePlus Seedance route against shared budget", async () => {
  let lastImageAuth = "";
  let lastImageHeaders: Record<string, string | string[] | undefined> = {};
  let lastSeedanceAuth = "";
  let lastSeedanceHeaders: Record<string, string | string[] | undefined> = {};
  let seedanceTaskPollCount = 0;

  const fakeUp = createServer((req: IncomingMessage, res: ServerResponse) => {
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => chunks.push(c));
    req.on("end", () => {
      if (req.url === "/token") {
        res.writeHead(200, { "content-type": "application/json" });
        return void res.end(JSON.stringify({ access_token: "ya29.fake-vertex-token", expires_in: 3600 }));
      }
      if (req.url?.includes("/models/gemini-nano-banana-3:generateContent")) {
        lastImageAuth = String(req.headers.authorization || "");
        lastImageHeaders = req.headers;
        const bigImg = "X".repeat(5 * 1024 * 1024);
        const out = JSON.stringify({
          candidates: [{ content: { parts: [{ inlineData: { mimeType: "image/jpeg", data: bigImg } }] } }],
          usageMetadata: {
            promptTokenCount: 20,
            candidatesTokenCount: 1120,
            candidatesTokensDetails: [{ modality: "IMAGE", tokenCount: 1120 }],
            thoughtsTokenCount: 400,
          },
        });
        res.writeHead(200, { "content-type": "application/json" });
        return void res.end(out);
      }
      if (req.url === "/api/v3/contents/generations/tasks" && req.method === "POST") {
        lastSeedanceAuth = String(req.headers.authorization || "");
        lastSeedanceHeaders = req.headers;
        res.writeHead(200, { "content-type": "application/json" });
        return void res.end(JSON.stringify({ id: "cgt-test-999" }));
      }
      if (req.url === "/api/v3/contents/generations/tasks/cgt-test-999" && req.method === "GET") {
        seedanceTaskPollCount++;
        res.writeHead(200, { "content-type": "application/json" });
        if (seedanceTaskPollCount === 1) {
          return void res.end(JSON.stringify({ id: "cgt-test-999", model: "dreamina-seedance-2-5-260628", status: "running" }));
        }
        return void res.end(
          JSON.stringify({
            id: "cgt-test-999",
            model: "dreamina-seedance-2-5-260628",
            status: "succeeded",
            resolution: "720p",
            content: { video_url: "https://ark-content-generation-ap-southeast-1.tos-ap-southeast-1.bytepluses.com/v.mp4" },
            usage: { completion_tokens: 100000, total_tokens: 100000 },
          }),
        );
      }
      if (req.url === "/api/v3/files" && req.method === "POST") {
        res.writeHead(200, { "content-type": "application/json" });
        return void res.end(JSON.stringify({ id: "file-abc", purpose: "user_data" }));
      }
      res.writeHead(404, { "content-type": "application/json" });
      res.end(JSON.stringify({ error: "not found" }));
    });
  });
  await new Promise<void>((r) => fakeUp.listen(0, "127.0.0.1", r));
  const upPort = (fakeUp.address() as AddressInfo).port;
  const sa = fakeSa(`http://127.0.0.1:${upPort}/token`);
  const cacheDir = mkdtempSync(join(tmpdir(), "egress-media-test-"));

  const logged: EgressRow[] = [];
  const notedCosts: number[] = [];
  let exhausted = false;
  const fakeBudget = {
    status: async (): Promise<BudgetStatus> => ({
      limitUsd: 200,
      since: "2026-10-21T02:05:52Z",
      ownerName: "Deyao",
      spentUsd: exhausted ? 200 : 10,
      remainingUsd: exhausted ? 0 : 190,
      exhausted,
    }),
    noteCost: (usd: number | null | undefined) => {
      if (usd) notedCosts.push(usd);
    },
  } as unknown as BudgetGate;

  const cfg = parseEgressConfig(
    baseConfig({
      vertex: { project: "yyc-ai-vertex", location: "global", serviceAccountEnv: "VERTEX_SERVICE_ACCOUNT_JSON", apiOrigin: `http://127.0.0.1:${upPort}` },
      routes: [
        { name: "model", upstream: `http://127.0.0.1:${upPort}`, model: true, inject: { Authorization: "Bearer ${OPENROUTER_API_KEY}" }, allowPaths: ["/v1/chat/completions"] },
        { name: "tools", upstream: `http://127.0.0.1:${upPort}`, inject: { Authorization: "Bearer ${TOOLS_KEY}" }, allowPaths: ["/v1/"] },
        {
          name: "image",
          upstream: `http://127.0.0.1:${upPort}/v1/projects/yyc-ai-vertex/locations/global/publishers/google`,
          auth: "vertex",
          inject: {},
          allowPaths: ["/models/"],
          identity: false,
          timeoutSeconds: 180,
          meter: {
            kind: "vertex-image",
            models: ["gemini-nano-banana-3"],
            pricing: { "gemini-nano-banana-3": { input: 1.5, textOutput: 7.5, imageOutput: 30 } },
          },
        },
        {
          name: "seedance",
          upstream: `http://127.0.0.1:${upPort}`,
          inject: { Authorization: "Bearer ${BYTEPLUS_ARK_API_KEY}" },
          allowPaths: ["/api/v3/"],
          identity: false,
          timeoutSeconds: 300,
          meter: {
            kind: "byteplus-seedance",
            models: ["dreamina-seedance-2-5-260628", "dreamina-seedance-2-5-flash-261115"],
            pricing: {
              "dreamina-seedance-2-5-260628": { noVideo: 10.7, withVideo: 6.4, noVideo1080p: 11.7, withVideo1080p: 7.0 },
              "dreamina-seedance-2-5-flash-261115": { noVideo: 7.0, withVideo: 4.3 },
            },
          },
        },
      ],
    }),
  );

  const egress = new Egress({
    config: cfg,
    log: { add: (r: EgressRow) => logged.push(r) } as unknown as EgressLog,
    budget: fakeBudget,
    tokens: {
      verify: async () => ({
        claims: { sandboxId: "sbx-1", conversationId: "conv-1", person: "staff@yyc.hk", source: "hst1", expiresAt: Math.floor(Date.now() / 1000) + 3600 },
      }),
    },
    policy: new HostPolicy({ allow: [] }),
    pairTokens: { magpie: "m", hermit: "h" },
    cacheDir,
    cacheBytes: 64 * 1024 * 1024,
    env: { OPENROUTER_API_KEY: "or-k", TOOLS_KEY: "t-k", BYTEPLUS_ARK_API_KEY: "bp-secret-key", VERTEX_SERVICE_ACCOUNT_JSON: sa },
  });
  const port = await egress.listen(0, "127.0.0.1");

  const call = (method: string, url: string, host: string, body?: string, contentType = "application/json") =>
    new Promise<{ status: number; body: string }>((resolve, reject) => {
      const req = httpRequest(
        {
          hostname: "127.0.0.1",
          port,
          method,
          path: url,
          headers: {
            host,
            "proxy-authorization": `Basic ${Buffer.from("sbx:tok").toString("base64")}`,
            ...(body !== undefined ? { "content-type": contentType, "content-length": String(Buffer.byteLength(body)) } : {}),
          },
        },
        (res) => {
          const buf: Buffer[] = [];
          res.on("data", (c: Buffer) => buf.push(c));
          res.on("end", () => resolve({ status: res.statusCode ?? 0, body: Buffer.concat(buf).toString("utf8") }));
          res.on("error", reject);
        },
      );
      req.on("error", reject);
      if (body !== undefined) req.write(body);
      req.end();
    });

  try {
    // 1. Vertex AI Nano Banana 3: streams 5 MiB response, injects OAuth2 token, strips Aviary-* headers, logs kind="model" + exact cost
    const rImg = await call(
      "POST",
      "http://image/models/gemini-nano-banana-3:generateContent",
      "image",
      JSON.stringify({ contents: [{ role: "user", parts: [{ text: "draw a circle" }] }] }),
    );
    assert.equal(rImg.status, 200);
    assert.equal(lastImageAuth, "Bearer ya29.fake-vertex-token");
    assert.equal(lastImageHeaders["aviary-sandbox-person"], undefined);
    const imgRow = logged.at(-1)!;
    assert.equal(imgRow.kind, "model");
    assert.equal(imgRow.model, "google/gemini-nano-banana-3");
    // (20*1.5 + 400*7.5 + 1120*30)/1e6 = 0.03663
    assert.ok(Math.abs((imgRow.cost_usd ?? 0) - 0.03663) < 1e-10, `got ${imgRow.cost_usd}`);
    assert.equal(notedCosts.length, 1);

    // 2. Unlisted Vertex image model is refused (400 deny:model)
    const rBadImg = await call("POST", "http://image/models/imagen-4-ultra:generateContent", "image", "{}");
    assert.equal(rBadImg.status, 400);
    assert.equal(logged.at(-1)!.decision, "deny:model");

    // 3. Disallowed BytePlus path (/api/v3/chat/completions) is refused (403 deny:path)
    const rBadPath = await call("POST", "http://seedance/api/v3/chat/completions", "seedance", "{}");
    assert.equal(rBadPath.status, 403);
    assert.equal(logged.at(-1)!.decision, "deny:path");

    // 4. Unlisted Seedance model is refused (400 deny:model)
    const rBadSdModel = await call("POST", "http://seedance/api/v3/contents/generations/tasks", "seedance", JSON.stringify({ model: "other-model", content: [] }));
    assert.equal(rBadSdModel.status, 400);
    assert.equal(logged.at(-1)!.decision, "deny:model");

    // 5. Seedance file upload (/api/v3/files) succeeds
    const rFile = await call("POST", "http://seedance/api/v3/files", "seedance", "fake-multipart", "multipart/form-data; boundary=x");
    assert.equal(rFile.status, 200);

    // 6. Seedance create task (with video_url -> uses withVideo pricing 6.4/M) + poll 3 times (running, succeeded, succeeded again)
    const rCreate = await call(
      "POST",
      "http://seedance/api/v3/contents/generations/tasks",
      "seedance",
      JSON.stringify({
        model: "dreamina-seedance-2-5-260628",
        content: [
          { type: "text", text: "extend" },
          { type: "video_url", video_url: { url: "https://example.com/a.mp4" }, role: "reference_video" },
        ],
      }),
    );
    assert.equal(rCreate.status, 200);
    assert.equal(lastSeedanceAuth, "Bearer bp-secret-key");
    assert.equal(lastSeedanceHeaders["aviary-sandbox-person"], undefined);

    // Poll 1: running -> not billed
    const rPoll1 = await call("GET", "http://seedance/api/v3/contents/generations/tasks/cgt-test-999", "seedance");
    assert.equal(rPoll1.status, 200);
    assert.equal(notedCosts.length, 1);

    // Poll 2: succeeded -> billed ONCE at 100000 * 6.4 / 1e6 = 0.64 USD with deterministic row_id
    const rPoll2 = await call("GET", "http://seedance/api/v3/contents/generations/tasks/cgt-test-999", "seedance");
    assert.equal(rPoll2.status, 200);
    const poll2Row = logged.at(-1)!;
    assert.equal(poll2Row.kind, "model");
    assert.equal(poll2Row.model, "bytedance/dreamina-seedance-2-5-260628");
    assert.equal(poll2Row.row_id, seedanceTaskRowId("cgt-test-999"));
    assert.ok(Math.abs((poll2Row.cost_usd ?? 0) - 0.64) < 1e-10, `got ${poll2Row.cost_usd}`);
    assert.equal(notedCosts.length, 2);

    // Poll 3: succeeded again -> SAME deterministic row_id, and budget.noteCost is NOT called a second time
    const rPoll3 = await call("GET", "http://seedance/api/v3/contents/generations/tasks/cgt-test-999", "seedance");
    assert.equal(rPoll3.status, 200);
    assert.equal(notedCosts.length, 2, "repeated GET poll must not double-count in local budget");

    // 7. Budget exhausted -> refuses both image POST and seedance task creation POST with 402 budget_exceeded
    exhausted = true;
    const rImg402 = await call("POST", "http://image/models/gemini-nano-banana-3:generateContent", "image", "{}");
    assert.equal(rImg402.status, 402);
    assert.match(rImg402.body, /budget_exceeded/);

    const rSd402 = await call(
      "POST",
      "http://seedance/api/v3/contents/generations/tasks",
      "seedance",
      JSON.stringify({ model: "dreamina-seedance-2-5-260628", content: [] }),
    );
    assert.equal(rSd402.status, 402);
    assert.match(rSd402.body, /budget_exceeded/);
  } finally {
    await egress.drain();
    fakeUp.close();
    rmSync(cacheDir, { recursive: true, force: true });
  }
});
