#!/usr/bin/env python3
"""Verify kamyee/deploy/sealed matches kamyee/secrets.txt and kamyee/cluster/sealed-secrets-talos.pem."""
import hashlib, os, re, sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
CERT = os.path.join(ROOT, "kamyee/cluster/sealed-secrets-talos.pem")
MAP = os.path.join(ROOT, "kamyee/secrets.txt")
SEALED_DIR = os.path.join(ROOT, "kamyee/deploy/sealed")

fp = hashlib.sha256(open(CERT, "rb").read()).hexdigest()[:16]
want_files = set()
bad = 0
kz = open(os.path.join(SEALED_DIR, "kustomization.yaml")).read()

for raw in open(MAP):
    line = raw.strip()
    if not line or line.startswith("#"):
        continue
    parts = line.split()
    name, _typ, rel = parts[0], parts[1], parts[2]
    want_files.add(os.path.basename(rel))
    path = os.path.join(ROOT, rel)
    if not os.path.exists(path):
        print(f"FAIL missing {rel} ({name})"); bad += 1; continue
    if f"  - {os.path.basename(rel)}\n" not in kz:
        print(f"FAIL not listed in kustomization.yaml: {rel}"); bad += 1
    head = "".join(open(path).readlines()[:10])
    m = re.search(r"sha256:([0-9a-f]{16})", head)
    if not m or m.group(1) != fp:
        print(f"FAIL wrong cert fingerprint in {rel}: got {m.group(1) if m else None}, want {fp}"); bad += 1
    else:
        print(f"ok   {rel} ({name}, sha256:{fp})")

for f in sorted(os.listdir(SEALED_DIR)):
    if f != "kustomization.yaml" and f not in want_files:
        print(f"FAIL extra file in kamyee/deploy/sealed: {f}"); bad += 1

sys.exit(1 if bad else 0)
