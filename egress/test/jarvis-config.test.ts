import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { test } from "node:test";
import { parseEgressConfig } from "../src/egress/config.ts";

test("jarvis staged egress.json parses with dev blocklist and role-gated kernel route", () => {
  const path = resolve(import.meta.dirname, "../../jarvis/deploy/egress/egress.json");
  const raw = JSON.parse(readFileSync(path, "utf8"));
  const cfg = parseEgressConfig(raw);
  assert.equal(cfg.product.name, "Jarvis 4");
  assert.equal(cfg.devPolicy, "blocklist");
  assert.deepEqual(cfg.devPorts, [22, 80, 443, 6443, 50000]);
  assert.deepEqual(cfg.roles?.["chendeyao000@gmail.com"], ["dev"]);
  const kernel = cfg.routes.find((r) => r.name === "kernel");
  assert.ok(kernel, "kernel route present");
  assert.deepEqual(kernel.allowedRoles, ["dev"]);
  assert.deepEqual(kernel.allowPaths, ["/aviary/", "/v1/"]);
  const neon = cfg.models.find((m) => m.id === "gemini-4-neon");
  assert.ok(neon, "gemini-4-neon BYOA model present");
  assert.equal(neon.harness, "antigravity");
  assert.deepEqual(neon.thinking, ["low", "medium", "high", "xhigh"]);
  assert.deepEqual(neon.visibleTo, ["chendeyao000@gmail.com"]);

  // Anti-drift: hermit.json AVIARY_SECRETS_URL must use authority routing matching the egress.json kernel route
  const hermitPath = resolve(import.meta.dirname, "../../jarvis/deploy/hermit/hermit.json");
  const hermitCfg = JSON.parse(readFileSync(hermitPath, "utf8"));
  assert.equal(hermitCfg.sandbox.env.AVIARY_SECRETS_URL, "http://sbx:{token}@kernel");
});
