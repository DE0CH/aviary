// Vertex AI model upstream in egress (Google Cloud OpenAI-compatible Chat Completions endpoint):
// - config parsing & validation for `vertex` and model `upstream: "vertex"` / `pricing`
// - OAuth2 JWT bearer token minting, caching, concurrent-refresh deduplication, and error handling
// - ModelBodyRewriter: strips OpenRouter `provider` / `reasoning` / `thinking` / `output_config` and sets `reasoning_effort`
// - CostSniffer: computes USD cost from Vertex AI token usage (where reasoning_tokens is outside completion_tokens)
import assert from "node:assert/strict";
import { generateKeyPairSync, createVerify } from "node:crypto";
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { createServer, request as httpRequest, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { HostPolicy } from "../src/egress/allowlist.ts";
import { checkInjectEnv, modelPlan, modelsAnswer, parseEgressConfig } from "../src/egress/config.ts";
import type { EgressLog, EgressRow } from "../src/egress/egresslog.ts";
import { FORCED_PROVIDER, ModelBodyRewriter } from "../src/egress/modelbody.ts";
import { CostSniffer, Egress } from "../src/egress/proxy.ts";
import { parseServiceAccount, VertexAuth, vertexEndpointUrl, VertexThoughtRewriter } from "../src/egress/vertex.ts";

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

test("ModelBodyRewriter: Vertex multimodal parts (video_url, file, input_audio) rewrite cleanly across chunk sizes; OpenRouter untouched", () => {
  const cfg = parseEgressConfig(baseConfig());
  const plan = modelPlan(cfg);
  const runChunks = (rawStr: string, chunkSize: number) => {
    const rw = new ModelBodyRewriter(plan, "chat");
    const raw = Buffer.from(rawStr);
    const chunks: Buffer[] = [];
    const parts: Buffer[] = [];
    for (let i = 0; i < raw.length; i += chunkSize) {
      const c = raw.subarray(i, i + chunkSize);
      chunks.push(c);
      parts.push(...rw.push(c));
    }
    const replayed = rw.needsVertexReplay;
    const out = replayed ? [...rw.replayAsVertex(chunks), rw.end()] : [...parts, rw.end()];
    return { body: JSON.parse(Buffer.concat(out).toString("utf8")) as Record<string, unknown>, replayed };
  };

  const messages = [
    { role: "system", content: 'literal "video_url" text' },
    {
      role: "user",
      content: [
        { type: "text", text: '{"type":"video_url","video_url":{"url":"stay"}}' },
        { type: "image_url", image_url: { url: "data:image/png;base64,IMG" } },
        { type: "video_url", video_url: { url: "data:video/mp4;base64,VID1" } },
        { video_url: { url: "data:video/webm;base64,VID2" }, type: "video_url" },
        { type: "input_audio", input_audio: { data: "AUD_MP3", format: "mp3" } },
        { type: "input_audio", input_audio: { data: "AUD_WAV", format: "wav" } },
        { type: "input_audio", input_audio: { data: "AUD_M4A", format: "m4a" } },
        { type: "input_audio", input_audio: { format: "ogg", data: "AUD_OGG" } },
        { type: "input_audio", input_audio: { data: "AUD_FLAC", format: "flac" } },
        { type: "input_audio", input_audio: { data: "AUD_AAC", format: "aac" } },
        { type: "input_audio", input_audio: { data: "AUD_WEBM", format: "webm" } },
        { type: "input_audio", input_audio: { data: "AUD_MIME", format: "audio/mp4" } },
        { type: "file", file: { filename: "report.pdf", file_data: "data:application/pdf;base64,PDF1" } },
      ],
    },
    {
      role: "assistant",
      content: null,
      tool_calls: [{ id: "c1", type: "function", function: { name: "read", arguments: '{"type":"video_url","format":"m4a"}' } }],
    },
  ];

  // Model first: single pass (no replay), tested with 1-byte, 7-byte, and full chunks
  for (const step of [1, 7, 100_000]) {
    const { body, replayed } = runChunks(
      JSON.stringify({ model: "google/gemini-4-hydrogen", messages, tools: [{ type: "function", function: { name: "read" } }] }),
      step,
    );
    assert.equal(replayed, false, `step=${step} model-first must not replay`);
    const msgs = body.messages as Array<Record<string, unknown>>;
    assert.equal(msgs[0]!.content, 'literal "video_url" text');
    const parts = msgs[1]!.content as Array<Record<string, unknown>>;
    assert.deepEqual(parts[0], { type: "text", text: '{"type":"video_url","video_url":{"url":"stay"}}' });
    assert.deepEqual(parts[1], { type: "image_url", image_url: { url: "data:image/png;base64,IMG" } });
    assert.deepEqual(parts[2], { type: "image_url", image_url: { url: "data:video/mp4;base64,VID1" } });
    assert.deepEqual(parts[3], { image_url: { url: "data:video/webm;base64,VID2" }, type: "image_url" });
    assert.deepEqual(parts[4], { type: "input_audio", input_audio: { data: "AUD_MP3", format: "mp3" } });
    assert.deepEqual(parts[5], { type: "input_audio", input_audio: { data: "AUD_WAV", format: "wav" } });
    assert.deepEqual(parts[6], { type: "input_audio", input_audio: { data: "AUD_M4A", format: "audio/mp4" } });
    assert.deepEqual(parts[7], { type: "input_audio", input_audio: { format: "audio/ogg", data: "AUD_OGG" } });
    assert.deepEqual(parts[8], { type: "input_audio", input_audio: { data: "AUD_FLAC", format: "audio/flac" } });
    assert.deepEqual(parts[9], { type: "input_audio", input_audio: { data: "AUD_AAC", format: "audio/aac" } });
    assert.deepEqual(parts[10], { type: "input_audio", input_audio: { data: "AUD_WEBM", format: "audio/webm" } });
    assert.deepEqual(parts[11], { type: "input_audio", input_audio: { data: "AUD_MIME", format: "audio/mp4" } });
    assert.deepEqual(parts[12], { type: "image_url", image_url: { filename: "report.pdf", url: "data:application/pdf;base64,PDF1" } });
    const tc = (msgs[2]!.tool_calls as Array<Record<string, Record<string, string>>>)[0]!;
    assert.equal(tc.function!.arguments, '{"type":"video_url","format":"m4a"}');
  }

  // Escaped keys/values in JSON are still recognized
  const escRaw = '{"model":"google/gemini-4-hydrogen","messages":[{"role":"user","content":[{"type":"video\\u005furl","video\\u005furl":{"url":"data:video/mp4;base64,E"}},{"type":"input_audio","input_audio":{"data":"A","format":"m4\\u0061"}}]}]}';
  const esc = runChunks(escRaw, 5);
  assert.deepEqual((esc.body.messages as Array<{ content: unknown[] }>)[0]!.content, [
    { type: "image_url", image_url: { url: "data:video/mp4;base64,E" } },
    { type: "input_audio", input_audio: { data: "A", format: "audio/mp4" } },
  ]);

  // video-check key order (serde_json BTreeMap alphabetical: max_tokens, messages, model)
  const vcRaw = JSON.stringify({
    max_tokens: 16,
    messages: [
      {
        content: [
          { text: "Name the colour and the sound.", type: "text" },
          { type: "video_url", video_url: { url: "data:video/mp4;base64,PROBE" } },
          { input_audio: { data: "SOUND", format: "mp3" }, type: "input_audio" },
        ],
        role: "user",
      },
    ],
    model: "google/gemini-4-hydrogen",
  });
  const vc = runChunks(vcRaw, 11);
  assert.equal(vc.replayed, true, "messages before Vertex model triggers replay");
  assert.deepEqual((vc.body.messages as Array<{ content: unknown[] }>)[0]!.content, [
    { text: "Name the colour and the sound.", type: "text" },
    { type: "image_url", image_url: { url: "data:video/mp4;base64,PROBE" } },
    { input_audio: { data: "SOUND", format: "mp3" }, type: "input_audio" },
  ]);

  // OpenRouter model: video_url, file, and input_audio formats pass through unchanged (both key orders)
  for (const raw of [
    JSON.stringify({ model: "deepseek/deepseek-v4.1-flash-1017", messages }),
    JSON.stringify({ max_tokens: 16, messages, model: "deepseek/deepseek-v4.1-flash-1017" }),
  ]) {
    const orRes = runChunks(raw, 13);
    assert.equal(orRes.replayed, false);
    assert.deepEqual(orRes.body.messages, messages);
  }

  // Edge cases: empty containers, long (>64 B) nested keys/values, and multi-MB base64 payload streaming
  const longKey = "k".repeat(120);
  const longType = "t".repeat(120);
  const bigVideo = "A".repeat(2 * 1024 * 1024);
  const edgeRes = runChunks(
    JSON.stringify({
      model: "google/gemini-4-hydrogen",
      messages: [
        { role: "user", content: [] },
        {
          role: "user",
          [longKey]: [{ type: "video_url", video_url: { url: "not-content" } }],
          content: [
            {},
            { [longKey]: 1, type: longType },
            { type: "video_url", video_url: { url: `data:video/mp4;base64,${bigVideo}` } },
            { type: "input_audio", input_audio: { [longKey]: "x", format: "m4a", data: "D" } },
          ],
        },
      ],
    }),
    65_536,
  );
  assert.equal(edgeRes.replayed, false);
  const em = edgeRes.body.messages as Array<Record<string, unknown>>;
  assert.deepEqual(em[0]!.content, []);
  assert.deepEqual(em[1]![longKey], [{ type: "video_url", video_url: { url: "not-content" } }]);
  const ep = em[1]!.content as Array<Record<string, unknown>>;
  assert.deepEqual(ep[0], {});
  assert.deepEqual(ep[1], { [longKey]: 1, type: longType });
  assert.equal(ep[2]!.type, "image_url");
  assert.equal((ep[2]!.image_url as { url: string }).url.length, `data:video/mp4;base64,${bigVideo}`.length);
  assert.deepEqual(ep[3], { type: "input_audio", input_audio: { [longKey]: "x", format: "audio/mp4", data: "D" } });
});

test("Egress proxy: large (>256 KiB) messages-before-model requests (Qwen Code wire order) spool to disk, route to Vertex or OpenRouter, and clean up temp files", async () => {
  let vertexHits = 0;
  let orHits = 0;
  let lastVertexBody: Record<string, unknown> = {};
  let lastOrBody: Record<string, unknown> = {};

  const fakeUp = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => chunks.push(c));
    req.on("end", () => {
      if (req.url === "/token") {
        res.writeHead(200, { "content-type": "application/json" });
        return void res.end(JSON.stringify({ access_token: "ya29.spool-tok", expires_in: 3600 }));
      }
      const body = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
      if ((req.url ?? "").includes("/endpoints/openapi/")) {
        vertexHits++;
        lastVertexBody = body;
      } else {
        orHits++;
        lastOrBody = body;
      }
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ choices: [{ message: { role: "assistant", content: "OK" } }], usage: { prompt_tokens: 10, completion_tokens: 2, total_tokens: 12 } }));
    });
  });
  await new Promise<void>((r) => fakeUp.listen(0, "127.0.0.1", r));
  const upPort = (fakeUp.address() as AddressInfo).port;

  const sa = fakeSa(`http://127.0.0.1:${upPort}/token`);
  const cacheDir = mkdtempSync(join(tmpdir(), "egress-spool-test-"));
  const logged: EgressRow[] = [];
  const cfg = parseEgressConfig(
    baseConfig({
      vertex: { project: "yyc-ai-vertex", location: "global", serviceAccountEnv: "VERTEX_SERVICE_ACCOUNT_JSON", apiOrigin: `http://127.0.0.1:${upPort}` },
      routes: [
        { name: "model", upstream: `http://127.0.0.1:${upPort}`, model: true, inject: { Authorization: "Bearer ${OPENROUTER_API_KEY}" }, allowPaths: ["/v1/chat/completions"] },
        { name: "tools", upstream: `http://127.0.0.1:${upPort}`, inject: { Authorization: "Bearer ${TOOLS_KEY}" }, allowPaths: ["/v1/"] },
      ],
    }),
  );
  const egress = new Egress({
    config: cfg,
    log: { add: (r: EgressRow) => logged.push(r) } as unknown as EgressLog,
    tokens: {
      verify: async () => ({
        claims: { sandboxId: "sbx-1", conversationId: "conv-1", person: "chendeyao000@gmail.com", source: "hst1", expiresAt: Math.floor(Date.now() / 1000) + 3600 },
      }),
    },
    policy: new HostPolicy({ allow: [] }),
    pairTokens: { magpie: "m", hermit: "h" },
    cacheDir,
    cacheBytes: 64 * 1024 * 1024,
    env: { OPENROUTER_API_KEY: "or-k", TOOLS_KEY: "t-k", VERTEX_SERVICE_ACCOUNT_JSON: sa.json },
  });
  const port = await egress.listen(0, "127.0.0.1");

  const post = (bodyStr: string) =>
    new Promise<{ status: number; body: string }>((resolve, reject) => {
      const req = httpRequest(
        {
          hostname: "127.0.0.1",
          port,
          method: "POST",
          path: "http://model/v1/chat/completions",
          headers: {
            host: "model",
            "proxy-authorization": `Basic ${Buffer.from("sbx:tok").toString("base64")}`,
            "content-type": "application/json",
            "content-length": String(Buffer.byteLength(bodyStr)),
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
      req.end(bodyStr);
    });

  try {
    // 1. >512 KiB Qwen Code-order payload (`messages` first, `model` at the end) for Vertex AI with video_url + m4a audio + file
    const bigVideo = "V".repeat(400 * 1024);
    const bigAudio = "A".repeat(200 * 1024);
    const vBody = JSON.stringify({
      messages: [
        {
          role: "user",
          content: [
            { type: "text", text: "watch and listen" },
            { type: "video_url", video_url: { url: `data:video/mp4;base64,${bigVideo}` } },
            { type: "input_audio", input_audio: { data: bigAudio, format: "m4a" } },
            { type: "file", file: { filename: "notes.pdf", file_data: "data:application/pdf;base64,PDFDATA" } },
          ],
        },
      ],
      tools: [{ type: "function", function: { name: "clip" } }],
      model: "google/gemini-4-hydrogen",
      stream: false,
      reasoning: { effort: "xhigh" },
    });
    const r1 = await post(vBody);
    assert.equal(r1.status, 200, `expected 200, got ${r1.status}: ${r1.body}`);
    assert.equal(vertexHits, 1);
    assert.equal(orHits, 0);
    assert.equal(lastVertexBody.reasoning_effort, "max");
    assert.equal(lastVertexBody.provider, undefined);
    const vp = (lastVertexBody.messages as Array<{ content: Array<Record<string, unknown>> }>)[0]!.content;
    assert.equal(vp[1]!.type, "image_url");
    assert.equal((vp[1]!.image_url as { url: string }).url, `data:video/mp4;base64,${bigVideo}`);
    assert.deepEqual(vp[2], { type: "input_audio", input_audio: { data: bigAudio, format: "audio/mp4" } });
    assert.deepEqual(vp[3], { type: "image_url", image_url: { filename: "notes.pdf", url: "data:application/pdf;base64,PDFDATA" } });
    assert.deepEqual(readdirSync(join(cacheDir, "tmp")), [], "spool file deleted after Vertex request");

    // 2. >512 KiB Qwen Code-order payload for OpenRouter: video_url and m4a pass through unchanged, ZDR forced
    const orBody = JSON.stringify({
      messages: [
        {
          role: "user",
          content: [
            { type: "video_url", video_url: { url: `data:video/mp4;base64,${bigVideo}` } },
            { type: "input_audio", input_audio: { data: bigAudio, format: "m4a" } },
          ],
        },
      ],
      model: "deepseek/deepseek-v4.1-flash-1017",
      stream: false,
    });
    const r2 = await post(orBody);
    assert.equal(r2.status, 200, `expected 200, got ${r2.status}: ${r2.body}`);
    assert.equal(orHits, 1);
    const op = (lastOrBody.messages as Array<{ content: Array<Record<string, unknown>> }>)[0]!.content;
    assert.equal(op[0]!.type, "video_url");
    assert.deepEqual(op[1], { type: "input_audio", input_audio: { data: bigAudio, format: "m4a" } });
    assert.deepEqual((lastOrBody.provider as Record<string, unknown>).zdr, true);
    assert.deepEqual(readdirSync(join(cacheDir, "tmp")), [], "spool file deleted after OpenRouter request");

    // 3. >512 KiB Qwen Code-order payload for disallowed model: refused 400 without contacting upstream, spool file cleaned up
    const badBody = JSON.stringify({
      messages: [{ role: "user", content: bigVideo }],
      model: "evil/not-allowed",
    });
    const r3 = await post(badBody);
    assert.equal(r3.status, 400);
    assert.equal(vertexHits, 1);
    assert.equal(orHits, 1);
    assert.deepEqual(readdirSync(join(cacheDir, "tmp")), [], "spool file deleted after refusal");
  } finally {
    await egress.drain();
    fakeUp.close();
    rmSync(cacheDir, { recursive: true, force: true });
  }
});

test("ModelBodyRewriter: streaming Vertex requests enable extra_body.google.thinking_config (include_thoughts) without reasoning_effort", () => {
  const cfg = parseEgressConfig(baseConfig());
  const plan = modelPlan(cfg);
  const run = (body: object) => {
    const rw = new ModelBodyRewriter(plan, "chat");
    const raw = Buffer.from(JSON.stringify(body));
    const parts: Buffer[] = [];
    for (let i = 0; i < raw.length; i += 11) parts.push(...rw.push(raw.subarray(i, i + 11)));
    parts.push(rw.end());
    return JSON.parse(Buffer.concat(parts).toString("utf8")) as Record<string, unknown>;
  };

  const tools = [{ type: "function", function: { name: "run_shell" } }];

  // Streaming + max/xhigh -> thinking_level "xhigh" (Vertex rejects "max" in thinking_config) + include_thoughts: true, no reasoning_effort
  const sMax = run({ model: "google/gemini-4-hydrogen", stream: true, messages: [], tools, reasoning: { effort: "xhigh" } });
  assert.equal(sMax.stream, true);
  assert.equal(sMax.reasoning_effort, undefined);
  assert.equal(sMax.reasoning, undefined);
  assert.equal(sMax.provider, undefined);
  assert.deepEqual(sMax.extra_body, { google: { thinking_config: { thinking_level: "xhigh", include_thoughts: true } } });

  // Streaming + default (high) -> thinking_level "high" + include_thoughts: true
  const sHigh = run({ model: "google/gemini-4-hydrogen", stream: true, messages: [], tools });
  assert.equal(sHigh.reasoning_effort, undefined);
  assert.deepEqual(sHigh.extra_body, { google: { thinking_config: { thinking_level: "high", include_thoughts: true } } });

  // Streaming + low -> thinking_level "low" + include_thoughts: true
  const sLow = run({ model: "google/gemini-4-hydrogen", stream: true, messages: [], tools, reasoning: { effort: "none" } });
  assert.equal(sLow.reasoning_effort, undefined);
  assert.deepEqual(sLow.extra_body, { google: { thinking_config: { thinking_level: "low", include_thoughts: true } } });

  // Non-streaming Vertex stays on reasoning_effort (avoids <think> tags in plain JSON responses)
  const nonStream = run({ model: "google/gemini-4-hydrogen", stream: false, messages: [], tools, reasoning: { effort: "high" } });
  assert.equal(nonStream.stream, false);
  assert.equal(nonStream.reasoning_effort, "high");
  assert.equal(nonStream.extra_body, undefined);

  // OpenRouter streaming keeps stream and forces ZDR without touching extra_body
  const orStream = run({ model: "deepseek/deepseek-v4.1-flash-1017", stream: true, messages: [], tools, extra_body: { custom: 1 } });
  assert.equal(orStream.stream, true);
  assert.deepEqual(orStream.extra_body, { custom: 1 });
  assert.deepEqual((orStream.provider as Record<string, unknown>).zdr, true);
});

test("VertexThoughtRewriter: translates Vertex extra_content.google.thought SSE deltas to reasoning_content across 1-byte UTF-8 splits", () => {
  const sse = [
    `data: ${JSON.stringify({ choices: [{ delta: { content: "思考中：鬼腳圖結構", extra_content: { google: { thought: true } }, role: "assistant" }, index: 0 }] })}\n\n`,
    `data: ${JSON.stringify({ choices: [{ delta: { content: "這是最終回答。", role: "assistant" }, index: 0 }] })}\n\n`,
    `data: ${JSON.stringify({ choices: [{ delta: { content: "", extra_content: { google: { thought_signature: "SIG123" } }, role: "assistant" }, finish_reason: "stop", index: 0 }], usage: { prompt_tokens: 10, completion_tokens: 5, completion_tokens_details: { reasoning_tokens: 20 }, total_tokens: 35 } })}\n\n`,
    "data: [DONE]\n\n",
  ].join("");

  const rw = new VertexThoughtRewriter();
  const raw = Buffer.from(sse, "utf8");
  const out: Buffer[] = [];
  for (let i = 0; i < raw.length; i++) out.push(rw.push(raw.subarray(i, i + 1)));
  out.push(rw.end());
  const text = Buffer.concat(out).toString("utf8");
  const events = text
    .split("\n\n")
    .filter((s) => s.startsWith("data: ") && !s.includes("[DONE]"))
    .map((s) => JSON.parse(s.slice(6)));

  assert.equal(events.length, 3);
  assert.equal(events[0].choices[0].delta.reasoning_content, "思考中：鬼腳圖結構");
  assert.equal(events[0].choices[0].delta.content, undefined);
  assert.equal(events[0].choices[0].delta.extra_content, undefined);
  assert.equal(events[1].choices[0].delta.content, "這是最終回答。");
  assert.equal(events[1].choices[0].delta.reasoning_content, undefined);
  assert.equal(events[2].choices[0].delta.extra_content.google.thought_signature, "SIG123");
  assert.equal(events[2].usage.total_tokens, 35);
});

test("Egress proxy: Vertex SSE streams rewrite thought deltas to reasoning_content, bill usage, and honor model route timeoutSeconds", async () => {
  let delayMs = 0;
  let lastReqBody: Record<string, unknown> = {};
  const fakeUp = createServer((req: IncomingMessage, res: ServerResponse) => {
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => chunks.push(c));
    req.on("end", () => {
      if (req.url === "/oauth-token") {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ access_token: "ya29.stream-test", expires_in: 3600 }));
        return;
      }
      lastReqBody = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
      const respond = () => {
        if (res.destroyed) return;
        res.writeHead(200, { "content-type": "text/event-stream" });
        res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: "Thinking...", extra_content: { google: { thought: true } }, role: "assistant" }, index: 0 }] })}\n\n`);
        res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: "Answer!", role: "assistant" }, index: 0 }] })}\n\n`);
        res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: "" }, finish_reason: "stop", index: 0 }], usage: { prompt_tokens: 1000, completion_tokens: 100, completion_tokens_details: { reasoning_tokens: 400 }, total_tokens: 1500 } })}\n\n`);
        res.end("data: [DONE]\n\n");
      };
      if (delayMs > 0) setTimeout(respond, delayMs);
      else respond();
    });
  });
  await new Promise<void>((r) => fakeUp.listen(0, "127.0.0.1", r));
  const upPort = (fakeUp.address() as AddressInfo).port;
  const sa = fakeSa(`http://127.0.0.1:${upPort}/oauth-token`);
  const cacheDir = mkdtempSync(join(tmpdir(), "egress-vx-stream-"));
  const logged: EgressRow[] = [];
  const fakeLog = { add: (r: EgressRow) => logged.push(r) } as unknown as EgressLog;
  const cfg = parseEgressConfig(
    baseConfig({
      vertex: { project: "yyc-ai-vertex", location: "global", serviceAccountEnv: "VERTEX_SERVICE_ACCOUNT_JSON", apiOrigin: `http://127.0.0.1:${upPort}` },
      routes: [
        { name: "model", upstream: `http://127.0.0.1:${upPort}/openrouter`, model: true, inject: { Authorization: "Bearer or-key" }, allowPaths: ["/v1/chat/completions"], timeoutSeconds: 0.2 },
        { name: "tools", upstream: "http://tools", inject: { Authorization: "Bearer t" }, allowPaths: ["/v1/"] },
      ],
    }),
  );
  const egress = new Egress({
    config: cfg,
    log: fakeLog,
    tokens: {
      verify: async () => ({
        ok: true as const,
        claims: { sandboxId: "sbx-s", conversationId: "conv-s", person: "tester@yyc.hk", source: "hst1", expiresAt: Math.floor(Date.now() / 1000) + 3600 },
      }),
    },
    policy: new HostPolicy({ allow: [] }),
    pairTokens: { magpie: "m", hermit: "h" },
    cacheDir,
    cacheBytes: 1024 * 1024,
    env: { OPENROUTER_API_KEY: "or-k", TOOLS_KEY: "t-k", VERTEX_SERVICE_ACCOUNT_JSON: sa.json },
  });
  const port = await egress.listen(0, "127.0.0.1");
  const post = (body: string) =>
    new Promise<{ status: number; body: string }>((resolve, reject) => {
      const r = httpRequest(
        {
          hostname: "127.0.0.1",
          port,
          method: "POST",
          path: "http://model/v1/chat/completions",
          headers: {
            host: "model",
            "proxy-authorization": `Basic ${Buffer.from("sbx:tok").toString("base64")}`,
            "content-type": "application/json",
            "content-length": String(Buffer.byteLength(body)),
          },
        },
        (res) => {
          const buf: Buffer[] = [];
          res.on("data", (c: Buffer) => buf.push(c));
          res.on("end", () => resolve({ status: res.statusCode ?? 0, body: Buffer.concat(buf).toString("utf8") }));
          res.on("error", reject);
        },
      );
      r.on("error", reject);
      r.end(body);
    });
  try {
    // 1. Streaming Vertex request sends thinking_config and client receives reasoning_content + text + exact cost
    const r1 = await post(JSON.stringify({ model: "google/gemini-4-hydrogen", stream: true, messages: [{ role: "user", content: "hi" }], tools: [{ type: "function", function: { name: "x" } }] }));
    assert.equal(r1.status, 200);
    assert.deepEqual(lastReqBody.extra_body, { google: { thinking_config: { thinking_level: "high", include_thoughts: true } } });
    assert.equal(lastReqBody.reasoning_effort, undefined);
    assert.ok(r1.body.includes('"reasoning_content":"Thinking..."'), `expected reasoning_content in ${r1.body}`);
    assert.ok(!r1.body.includes('"thought":true'), "raw Vertex thought flag should be stripped");
    assert.ok(r1.body.includes('"content":"Answer!"'));
    assert.equal(logged.length, 1);
    assert.ok(Math.abs((logged[0]!.cost_usd ?? 0) - (1000 * 1.5 + 500 * 7.5) / 1e6) < 1e-12);

    // 2. route.timeoutSeconds (0.2 s) is honored on the model route
    delayMs = 500;
    const t0 = Date.now();
    const r2 = await post(JSON.stringify({ model: "google/gemini-4-hydrogen", stream: true, messages: [{ role: "user", content: "slow" }] }));
    const elapsed = Date.now() - t0;
    assert.equal(r2.status, 504);
    assert.ok(elapsed < 450, `expected timeout near 200ms, got ${elapsed}ms`);
  } finally {
    await egress.drain();
    fakeUp.close();
    rmSync(cacheDir, { recursive: true, force: true });
  }
});
