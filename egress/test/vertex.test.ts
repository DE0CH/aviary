// Vertex AI model upstream in egress (Google Cloud OpenAI-compatible Chat Completions endpoint):
// - config parsing & validation for `vertex` and model `upstream: "vertex"` / `pricing`
// - OAuth2 JWT bearer token minting, caching, concurrent-refresh deduplication, and error handling
// - ModelBodyRewriter: strips OpenRouter `provider` / `reasoning` / `thinking` / `output_config` and sets `reasoning_effort`
// - CostSniffer: computes USD cost from Vertex AI token usage (where reasoning_tokens is outside completion_tokens)
import assert from "node:assert/strict";
import { generateKeyPairSync, createVerify } from "node:crypto";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { test } from "node:test";
import { checkInjectEnv, modelPlan, modelsAnswer, parseEgressConfig } from "../src/egress/config.ts";
import { FORCED_PROVIDER, ModelBodyRewriter } from "../src/egress/modelbody.ts";
import { CostSniffer } from "../src/egress/proxy.ts";
import { parseServiceAccount, VertexAuth, vertexEndpointUrl } from "../src/egress/vertex.ts";

function fakeSa(tokenUri: string): { json: string; publicKey: string } {
  const { privateKey, publicKey } = generateKeyPairSync("rsa", {
    modulusLength: 2048,
    publicKeyEncoding: { type: "spki", format: "pem" },
    privateKeyEncoding: { type: "pkcs8", format: "pem" },
  });
  return {
    json: JSON.stringify({
      type: "service_account",
      project_id: "yyc-ai-vertex",
      client_email: "yyc-ai-egress@yyc-ai-vertex.iam.gserviceaccount.com",
      private_key: privateKey,
      token_uri: tokenUri,
    }),
    publicKey,
  };
}

function baseConfig(extra: Record<string, unknown> = {}) {
  return {
    product: { name: "YYC AI", locale: "zh-HK" },
    models: [
      { id: "deepseek/deepseek-v4.1-flash-1017", label: "DeepSeek", harness: "qwen", reasoning: "high", thinking: ["none", "low", "high", "max"], providers: ["deepinfra/fp8"] },
      { id: "google/gemini-4-hydrogen", label: "Gemini 4 Hydrogen", harness: "qwen", upstream: "vertex", reasoning: "high", thinking: ["low", "high", "max"], pricing: { input: 1.5, cachedInput: 0.075, output: 7.5 } },
    ],
    defaultModel: "deepseek/deepseek-v4.1-flash-1017",
    titleModel: "deepseek/deepseek-v4.1-flash-1017",
    contextTokens: 1048576,
    vertex: { project: "yyc-ai-vertex", location: "global", serviceAccountEnv: "VERTEX_SERVICE_ACCOUNT_JSON" },
    routes: [
      { name: "model", upstream: "https://openrouter.ai/api", model: true, inject: { Authorization: "Bearer ${OPENROUTER_API_KEY}" }, allowPaths: ["/v1/chat/completions"] },
      { name: "tools", upstream: "http://tools", inject: { Authorization: "Bearer ${TOOLS_KEY}" }, allowPaths: ["/v1/"] },
    ],
    selfHosts: ["10.202.1.1"],
    ...extra,
  };
}

test("config: vertex block, model upstream/pricing validation, checkInjectEnv, and modelsAnswer wire shape", () => {
  const cfg = parseEgressConfig(baseConfig());
  assert.deepEqual(cfg.vertex, { project: "yyc-ai-vertex", location: "global", serviceAccountEnv: "VERTEX_SERVICE_ACCOUNT_JSON" });
  const plan = modelPlan(cfg);
  assert.equal(plan["google/gemini-4-hydrogen"]?.upstream, "vertex");
  assert.deepEqual(plan["google/gemini-4-hydrogen"]?.pricing, { input: 1.5, cachedInput: 0.075, output: 7.5 });
  assert.equal(plan["deepseek/deepseek-v4.1-flash-1017"]?.upstream, undefined);

  // modelsAnswer keeps the R18 wire shape (no internal upstream/pricing leaked to clients)
  const ans = modelsAnswer(cfg);
  const g = ans.models.find((m) => m.id === "google/gemini-4-hydrogen")!;
  assert.deepEqual(g, { id: "google/gemini-4-hydrogen", label: "Gemini 4 Hydrogen", reasoning: "high", thinking: ["low", "high", "max"], harness: "qwen" });

  // validation: vertex model requires top-level vertex block and forbids OpenRouter providers
  assert.throws(() => parseEgressConfig(baseConfig({ vertex: undefined })), /vertex/);
  assert.throws(
    () =>
      parseEgressConfig(
        baseConfig({
          models: [
            { id: "deepseek/deepseek-v4.1-flash-1017", label: "D" },
            { id: "google/gemini-4-hydrogen", label: "G", upstream: "vertex", providers: ["deepinfra/fp8"] },
          ],
        }),
      ),
    /providers/,
  );
  assert.throws(
    () =>
      parseEgressConfig(
        baseConfig({
          models: [
            { id: "deepseek/deepseek-v4.1-flash-1017", label: "D" },
            { id: "google/gemini-4-hydrogen", label: "G", upstream: "vertex", pricing: { input: -1, cachedInput: 0, output: 1 } },
          ],
        }),
      ),
    /pricing/,
  );

  // checkInjectEnv validates the Vertex SA env variable at start
  const sa = fakeSa("https://oauth2.googleapis.com/token");
  assert.throws(() => checkInjectEnv(cfg, { OPENROUTER_API_KEY: "k", TOOLS_KEY: "t" }), /VERTEX_SERVICE_ACCOUNT_JSON/);
  assert.throws(() => checkInjectEnv(cfg, { OPENROUTER_API_KEY: "k", TOOLS_KEY: "t", VERTEX_SERVICE_ACCOUNT_JSON: "not-json" }), /VERTEX_SERVICE_ACCOUNT_JSON/);
  checkInjectEnv(cfg, { OPENROUTER_API_KEY: "k", TOOLS_KEY: "t", VERTEX_SERVICE_ACCOUNT_JSON: sa.json });
});

test("vertexEndpointUrl: global, regional, and explicit apiOrigin", () => {
  assert.equal(
    vertexEndpointUrl({ project: "yyc-ai-vertex", location: "global", serviceAccountEnv: "X" }, "/v1/chat/completions"),
    "https://aiplatform.googleapis.com/v1/projects/yyc-ai-vertex/locations/global/endpoints/openapi/chat/completions",
  );
  assert.equal(
    vertexEndpointUrl({ project: "p1", location: "asia-southeast1", serviceAccountEnv: "X" }, "/v1/chat/completions"),
    "https://asia-southeast1-aiplatform.googleapis.com/v1/projects/p1/locations/asia-southeast1/endpoints/openapi/chat/completions",
  );
  assert.equal(
    vertexEndpointUrl({ project: "p1", location: "global", serviceAccountEnv: "X", apiOrigin: "http://127.0.0.1:9999" }, "/v1/chat/completions"),
    "http://127.0.0.1:9999/v1/projects/p1/locations/global/endpoints/openapi/chat/completions",
  );
});

test("VertexAuth: signs RS256 JWT, exchanges for Bearer token, caches and deduplicates refreshes", async () => {
  let calls = 0;
  let lastAssertion = "";
  const srv = createServer((req: IncomingMessage, res: ServerResponse) => {
    calls++;
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => chunks.push(c));
    req.on("end", () => {
      const params = new URLSearchParams(Buffer.concat(chunks).toString("utf8"));
      assert.equal(params.get("grant_type"), "urn:ietf:params:oauth:grant-type:jwt-bearer");
      lastAssertion = params.get("assertion") ?? "";
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ access_token: `ya29.tok-${calls}`, expires_in: 3600 }));
    });
  });
  await new Promise<void>((r) => srv.listen(0, "127.0.0.1", r));
  const port = (srv.address() as AddressInfo).port;
  try {
    const tokenUri = `http://127.0.0.1:${port}/token`;
    const sa = fakeSa(tokenUri);
    let nowMs = 1_700_000_000_000;
    const auth = new VertexAuth(parseServiceAccount(sa.json), { now: () => nowMs });

    // concurrent callers share a single token exchange
    const [t1, t2] = await Promise.all([auth.token(), auth.token()]);
    assert.equal(t1, "ya29.tok-1");
    assert.equal(t2, "ya29.tok-1");
    assert.equal(calls, 1);

    // verify JWT signature and claims
    const [hdrB64, claimB64, sigB64] = lastAssertion.split(".");
    const verifier = createVerify("RSA-SHA256");
    verifier.update(`${hdrB64}.${claimB64}`);
    assert.equal(verifier.verify(sa.publicKey, Buffer.from(sigB64!, "base64url")), true);
    const claims = JSON.parse(Buffer.from(claimB64!, "base64url").toString("utf8"));
    assert.equal(claims.iss, "yyc-ai-egress@yyc-ai-vertex.iam.gserviceaccount.com");
    assert.equal(claims.scope, "https://www.googleapis.com/auth/cloud-platform");
    assert.equal(claims.aud, tokenUri);

    // cached until within 5 min of expiry
    nowMs += 50 * 60 * 1000;
    assert.equal(await auth.token(), "ya29.tok-1");
    assert.equal(calls, 1);

    // refreshes within 5 min of expiry
    nowMs += 6 * 60 * 1000;
    assert.equal(await auth.token(), "ya29.tok-2");
    assert.equal(calls, 2);
  } finally {
    srv.close();
  }
});

test("ModelBodyRewriter: Vertex models strip OpenRouter fields and emit reasoning_effort; OpenRouter models still force ZDR", () => {
  const cfg = parseEgressConfig(baseConfig());
  const plan = modelPlan(cfg);
  const run = (body: object) => {
    const rw = new ModelBodyRewriter(plan, "chat");
    const raw = Buffer.from(JSON.stringify(body));
    const parts: Buffer[] = [];
    for (let i = 0; i < raw.length; i += 7) parts.push(...rw.push(raw.subarray(i, i + 7)));
    parts.push(rw.end());
    return JSON.parse(Buffer.concat(parts).toString("utf8")) as Record<string, unknown>;
  };

  const tools = [{ type: "function", function: { name: "run_shell" } }];
  // Vertex model: no `provider`, no `reasoning` object, maps `xhigh`/`max` -> `max`, `none` -> `low`, default -> `high`
  const vMax = run({ model: "google/gemini-4-hydrogen", messages: [], tools, provider: { zdr: false }, reasoning: { effort: "xhigh" } });
  assert.equal(vMax.provider, undefined);
  assert.equal(vMax.reasoning, undefined);
  assert.equal(vMax.thinking, undefined);
  assert.equal(vMax.reasoning_effort, "max");

  const vLow = run({ model: "google/gemini-4-hydrogen", messages: [], tools, reasoning: { effort: "none" } });
  assert.equal(vLow.reasoning_effort, "low");

  const vDef = run({ model: "google/gemini-4-hydrogen", messages: [], tools });
  assert.equal(vDef.reasoning_effort, "high");

  const vDirect = run({ model: "google/gemini-4-hydrogen", messages: [], tools, reasoning_effort: "low" });
  assert.equal(vDirect.reasoning_effort, "low");

  // OpenRouter model is unchanged and still forces ZDR
  const orReq = run({ model: "deepseek/deepseek-v4.1-flash-1017", messages: [], tools, reasoning: { effort: "low" } });
  assert.deepEqual(orReq.provider, { order: ["deepinfra/fp8"], only: ["deepinfra/fp8"], allow_fallbacks: false, ...FORCED_PROVIDER });
  assert.deepEqual(orReq.reasoning, { effort: "low" });
  assert.equal(orReq.reasoning_effort, undefined);
});

test("CostSniffer: computes exact Vertex AI USD cost (including separate reasoning_tokens and cached_tokens)", () => {
  const pricing = { input: 1.5, cachedInput: 0.075, output: 7.5 };
  // JSON response: 1000 prompt (600 cached, 400 uncached), 100 visible completion + 400 reasoning -> total_tokens 1500
  const s1 = new CostSniffer(pricing);
  s1.contentType = "application/json";
  s1.push(
    Buffer.from(
      JSON.stringify({
        usage: {
          prompt_tokens: 1000,
          completion_tokens: 100,
          total_tokens: 1500,
          prompt_tokens_details: { cached_tokens: 600 },
          completion_tokens_details: { reasoning_tokens: 400 },
        },
      }),
    ),
  );
  // 400 * 1.50/1M + 600 * 0.075/1M + 500 * 7.50/1M = 0.0006 + 0.000045 + 0.00375 = 0.004395
  assert.ok(Math.abs((s1.cost() ?? 0) - 0.004395) < 1e-12, `got ${s1.cost()}`);

  // SSE stream: last chunk carries usage
  const s2 = new CostSniffer(pricing);
  s2.contentType = "text/event-stream";
  s2.push(Buffer.from('data: {"choices":[{"delta":{"content":"OK"}}]}\n\n'));
  s2.push(Buffer.from('data: {"choices":[],"usage":{"prompt_tokens":47,"completion_tokens":7,"completion_tokens_details":{"reasoning_tokens":154},"total_tokens":208}}\n\ndata: [DONE]\n\n'));
  // 47 * 1.50/1M + 161 * 7.50/1M = 0.0000705 + 0.0012075 = 0.001278
  assert.ok(Math.abs((s2.cost() ?? 0) - 0.001278) < 1e-12, `got ${s2.cost()}`);

  // Explicit OpenRouter usage.cost still wins over pricing table
  const s3 = new CostSniffer(pricing);
  s3.contentType = "application/json";
  s3.push(Buffer.from(JSON.stringify({ usage: { cost: 0.0123, prompt_tokens: 100, completion_tokens: 100, total_tokens: 200 } })));
  assert.equal(s3.cost(), 0.0123);
});
