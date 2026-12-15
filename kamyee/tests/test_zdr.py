#!/usr/bin/env python3
"""Thin org wrapper around deploy/org/test_zdr.py."""
import importlib.util, os, sys

HERE = os.path.dirname(os.path.abspath(__file__))
ORG_DIR = os.path.abspath(os.path.join(HERE, ".."))
REPO_ROOT = os.path.abspath(os.path.join(ORG_DIR, ".."))
_spec = importlib.util.spec_from_file_location("_shared_test_zdr", os.path.join(REPO_ROOT, "deploy", "org", "test_zdr.py"))
_mod = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_mod)

for _k, _v in vars(_mod).items():
    if not _k.startswith("__"):
        globals()[_k] = _v

YYC_AI = ORG_DIR


def run(root=ORG_DIR, get=_mod.http_get, egress=os.path.join(REPO_ROOT, "egress")):
    return _mod.run(root=root, get=get, egress=egress)


if __name__ == "__main__":
    sys.exit(1 if run() else 0)
