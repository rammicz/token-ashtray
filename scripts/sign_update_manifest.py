#!/usr/bin/env python3
"""Build and sign token-ashtray-updates.json for a release.

Reads the two unsigned installer descriptors produced by
`scripts/artifact_descriptor.py`, builds the canonical
`token-ashtray-release-manifest-v1` payload, signs it with the Ed25519
release key provided in the environment, and verifies that the derived
keyid is authorized by the pinned root policy (`production-root-v1.json`).

Key input (exactly one environment variable):
  - TOKEN_ASHTRAY_RELEASE_KEY_HEX: 64-character lowercase/uppercase hex Ed25519 32-byte seed
  - TOKEN_ASHTRAY_RELEASE_KEY_PEM: PKCS#8 PEM-encoded Ed25519 private key

Requires the `cryptography` Python package (`pip install cryptography`).
"""

import argparse
import hashlib
import json
import os
import re
import sys
from pathlib import Path

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

LINUX = "x86_64-unknown-linux-gnu"
WINDOWS = "x86_64-pc-windows-msvc"
DEFAULT_ROOT = Path(__file__).resolve().parents[1] / "src" / "updates" / "production-root-v1.json"


def canonical(value) -> bytes:
    return json.dumps(
        value,
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=True,
        allow_nan=False,
    ).encode("ascii")


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def load_release_key() -> Ed25519PrivateKey:
    key_hex = os.environ.get("TOKEN_ASHTRAY_RELEASE_KEY_HEX", "").strip()
    key_pem = os.environ.get("TOKEN_ASHTRAY_RELEASE_KEY_PEM", "").strip()
    if bool(key_hex) == bool(key_pem):
        raise SystemExit(
            "Set exactly one of TOKEN_ASHTRAY_RELEASE_KEY_HEX or TOKEN_ASHTRAY_RELEASE_KEY_PEM."
        )
    if key_hex:
        if not re.fullmatch(r"[0-9a-fA-F]{64}", key_hex):
            raise SystemExit("TOKEN_ASHTRAY_RELEASE_KEY_HEX must be 64 hex characters (32-byte Ed25519 seed).")
        return Ed25519PrivateKey.from_private_bytes(bytes.fromhex(key_hex))
    private_key = serialization.load_pem_private_key(key_pem.encode("utf-8"), password=None)
    if not isinstance(private_key, Ed25519PrivateKey):
        raise SystemExit("TOKEN_ASHTRAY_RELEASE_KEY_PEM must contain an Ed25519 private key.")
    return private_key


def key_entry(private_key: Ed25519PrivateKey) -> tuple[str, dict]:
    public_raw = private_key.public_key().public_bytes(
        encoding=serialization.Encoding.Raw,
        format=serialization.PublicFormat.Raw,
    )
    public_obj = {
        "keytype": "ed25519",
        "keyval": {"public": public_raw.hex()},
        "scheme": "ed25519",
    }
    return sha256_hex(canonical(public_obj)), public_obj


def artifact_entry(descriptor_path: Path, target: str, version: str, source_sha: str, filename: str) -> dict:
    raw = descriptor_path.read_bytes()
    desc = json.loads(raw.decode("utf-8"))
    if desc.get("target") != target:
        raise SystemExit(f"{descriptor_path}: target mismatch (expected {target}, got {desc.get('target')})")
    if desc.get("version") != version:
        raise SystemExit(f"{descriptor_path}: version mismatch (expected {version}, got {desc.get('version')})")
    if desc.get("source_sha") != source_sha:
        raise SystemExit(f"{descriptor_path}: source_sha mismatch (expected {source_sha}, got {desc.get('source_sha')})")
    return {
        "app_sha256": desc["app"]["sha256"],
        "artifact_kind": desc["artifact_kind"],
        "descriptor_sha256": sha256_hex(raw),
        "filename": filename,
        "length": desc["artifact"]["length"],
        "purpose": "installer",
        "sha256": desc["artifact"]["sha256"],
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True, help="Stable X.Y.Z version (without leading v)")
    parser.add_argument("--source-sha", required=True, help="Full 40-char lowercase commit SHA")
    parser.add_argument("--sequence", type=int, required=True, help="Strictly increasing manifest sequence number")
    parser.add_argument("--linux-descriptor", type=Path, required=True)
    parser.add_argument("--windows-descriptor", type=Path, required=True)
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--repository", default="rammicz/token-ashtray")
    parser.add_argument("--product", default="token-ashtray")
    parser.add_argument("--channel", default="stable")
    args = parser.parse_args()

    if not re.fullmatch(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", args.version):
        raise SystemExit(f"Invalid stable version: {args.version!r}")
    if not re.fullmatch(r"[0-9a-f]{40}", args.source_sha):
        raise SystemExit(f"Invalid source SHA: {args.source_sha!r}")
    if args.sequence <= 0:
        raise SystemExit(f"Sequence must be positive: {args.sequence}")

    root = json.loads(args.root.read_text(encoding="utf-8"))
    private_key = load_release_key()
    keyid, _ = key_entry(private_key)
    allowed = root.get("roles", {}).get("release", {}).get("keyids", [])
    if keyid not in allowed:
        raise SystemExit(
            f"Derived release keyid {keyid} is not authorized by {args.root} (allowed: {allowed})"
        )

    linux_filename = f"token-ashtray-setup-{args.version}-{LINUX}"
    windows_filename = f"token-ashtray-setup-{args.version}-{WINDOWS}.exe"

    signed = {
        "artifacts": {
            WINDOWS: artifact_entry(
                args.windows_descriptor, WINDOWS, args.version, args.source_sha, windows_filename
            ),
            LINUX: artifact_entry(
                args.linux_descriptor, LINUX, args.version, args.source_sha, linux_filename
            ),
        },
        "channel": args.channel,
        "product": args.product,
        "repository": args.repository,
        "root_version": root["version"],
        "schema": "token-ashtray-release-manifest-v1",
        "sequence": args.sequence,
        "source_sha": args.source_sha,
        "tag": f"v{args.version}",
        "version": args.version,
    }
    signature = private_key.sign(canonical(signed)).hex()
    bundle = {
        "manifest": {
            "signatures": [{"keyid": keyid, "sig": signature}],
            "signed": signed,
        },
        "transitions": [],
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_bytes(canonical(bundle))
    print(f"Wrote signed manifest {args.output} (version={args.version}, sequence={args.sequence}, keyid={keyid})")


if __name__ == "__main__":
    main()
