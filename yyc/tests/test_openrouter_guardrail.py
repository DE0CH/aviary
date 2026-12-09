#!/usr/bin/env python3
"""The guardrail yyc-chat (yyc/infra/openrouter.py) lets through every model egress.json sends to OpenRouter on the
key yyc-chat: the chat models, the default, small and title models, and the conversation search's embedding model.
A model left off is refused by OpenRouter with a 404 ("Model blocked by guardrail"): the sandboxes' embeddings failed
so on 2026-11-17 and the search found no message by its meaning. Stdlib only, no network."""
import importlib.util, json, os, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
EGRESS = os.path.join(HERE, "..", "deploy", "egress", "egress.json")


def load():
    spec = importlib.util.spec_from_file_location("openrouter", os.path.join(HERE, "..", "infra", "openrouter.py"))
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)  # defines only: the run is under __main__
    return m


class Guardrail(unittest.TestCase):
    def test_every_model_egress_sends(self):
        e = json.load(open(EGRESS))
        vertex_ids = {m["id"] for m in e["models"] if m.get("upstream") == "vertex"}
        sent = ({m["id"] for m in e["models"]} | {e[k] for k in ("defaultModel", "smallModel", "titleModel") if e.get(k)}) - vertex_ids
        if e.get("embedding"):
            sent.add(e["embedding"]["id"])
        if e.get("transcription"):
            sent.add(e["transcription"]["id"])
        self.assertEqual(sorted(sent - set(load().MODELS)), [])
        self.assertEqual(sorted(vertex_ids & set(load().MODELS)), [], "vertex-routed models must not be sent to OpenRouter")

    def test_the_embedding_model_is_listed(self):
        e = json.load(open(EGRESS))
        self.assertIn("embedding", e, "egress.json names the search's embedding model")
        self.assertIn(e["embedding"]["id"], load().MODELS)

    def test_the_transcription_model_is_listed(self):
        # lessons/128: a new kind of model call on a key with a guardrail is refused until the guardrail lists it
        e = json.load(open(EGRESS))
        self.assertIn("transcription", e, "egress.json names the speech-to-text model")
        self.assertIn(e["transcription"]["id"], load().MODELS)

    def test_yyc_models_stay_on_qwen_harness(self):
        # YYC AI shares hermit-sandbox with Jarvis Chat (which uses Antigravity), but YYC AI stays on Qwen Code.
        e = json.load(open(EGRESS))
        for m in e["models"]:
            self.assertEqual(m.get("harness"), "qwen", f"{m['id']} must stay on qwen harness")

    def test_reconcile_patches_existing_key_and_guardrail_without_creating_keys(self):
        import tempfile, unittest.mock

        m = load()
        calls = []

        def fake_call(method, path, body=None):
            calls.append((method, path, body))
            if (method, path) == ("GET", "/keys"):
                return {"data": [{"name": m.NAME, "hash": "abcdef1234567890"}]}
            if (method, path) == ("PATCH", "/keys/abcdef1234567890"):
                return {"data": {"hash": "abcdef1234567890"}}
            if (method, path) == ("GET", "/guardrails"):
                return {"data": [{"name": m.NAME, "id": "gr-1"}]}
            if (method, path) == ("PATCH", "/guardrails/gr-1"):
                return {"data": {"id": "gr-1", **body}}
            if (method, path) == ("GET", "/guardrails/gr-1/assignments/keys"):
                return {"data": [{"key_hash": "abcdef1234567890"}]}
            raise AssertionError(f"unexpected call: {method} {path}")

        with tempfile.TemporaryDirectory() as tmp:
            with unittest.mock.patch.object(m, "call", side_effect=fake_call):
                with unittest.mock.patch.object(m.sys, "argv", ["openrouter.py", tmp, "--reconcile"]):
                    m.main()
        self.assertIn(("PATCH", "/keys/abcdef1234567890", {"limit": m.LIMIT_USD, "limit_reset": "monthly"}), calls)
        self.assertTrue(any(c[0] == "PATCH" and c[1] == "/guardrails/gr-1" for c in calls))
        self.assertFalse(any(c[0] == "POST" and c[1] == "/keys" for c in calls))

    def test_reconcile_refuses_to_mint_missing_key(self):
        import tempfile, unittest.mock

        m = load()
        with tempfile.TemporaryDirectory() as tmp:
            with unittest.mock.patch.object(m, "call", return_value={"data": []}):
                with unittest.mock.patch.object(m.sys, "argv", ["openrouter.py", tmp, "--reconcile"]):
                    with self.assertRaises(SystemExit) as ctx:
                        m.main()
                    self.assertIn("--reconcile", str(ctx.exception))


if __name__ == "__main__":
    unittest.main()
