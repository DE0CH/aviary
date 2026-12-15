#!/usr/bin/env python3
"""Kam Yee Chat OpenRouter key & ZDR guardrail (thin wrapper around deploy/org/openrouter.py)."""
import os, sys

HERE = os.path.dirname(os.path.abspath(__file__))
ORG_DIR = os.path.abspath(os.path.join(HERE, ".."))
REPO_ROOT = os.path.abspath(os.path.join(ORG_DIR, ".."))
sys.path.insert(0, os.path.join(REPO_ROOT, "deploy", "org"))
import openrouter as _shared  # noqa: E402

NAME = "kamyee-chat"
_EGRESS = _shared.load_egress(ORG_DIR)
LIMIT_USD = _shared.limit_usd(_EGRESS)
MODELS = _shared.models_from_egress(_EGRESS)


def call(method, path, body=None):
    return _shared._call("KAMYEE_OPENROUTER_MANAGEMENT_KEY", method, path, body)


def main():
    _shared.run_cli(
        org_dir=ORG_DIR,
        name=NAME,
        description="Kam Yee Chat (chat.kamyeegroup.com): ZDR endpoints only, no training/publication, only the listed models",
        mgmt_key_env="KAMYEE_OPENROUTER_MANAGEMENT_KEY",
        api_key_env="KAMYEE_CHAT_OPENROUTER_KEY",
        call_fn=call,
    )


if __name__ == "__main__":
    main()
