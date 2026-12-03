#!/usr/bin/env python3
"""Scan release artifacts and workspace metadata for ROM data or trademarked names."""

import argparse
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile
from pathlib import Path

FORBIDDEN_EXTS = {
    ".nds",
    ".srl",
    ".gba",
    ".sav",
    ".dsv",
    ".dst",
    ".narc",
    ".sdat",
    ".bin",
}
FORBIDDEN_RE = re.compile(r"(pok[eé]mon|nintendo|game\s*freak|chunsoft)", re.IGNORECASE)
FORBIDDEN_BYTES_RE = re.compile(
    rb"(pok(?:e|\xc3\xa9)mon|nintendo|game\s*freak|chunsoft)", re.IGNORECASE
)
FORBIDDEN_BIN_RE = re.compile(
    rb"(pok(?:e|\xc3\xa9)mon|game\s*freak|chunsoft)", re.IGNORECASE
)

WINDOW = 64
MIN_DISTINCT = 24
MIN_DELTAS = 8
BASE = 257
MASK64 = (1 << 64) - 1
POW63 = pow(BASE, WINDOW - 1, 1 << 64)


def repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def rolling_hash_64(buf: bytes) -> int:
    h = 0
    for b in buf:
        h = (h * BASE + b) & MASK64
    return h


def build_corpus(paths: list[Path]) -> tuple[set[int], set[bytes]]:
    hashes: set[int] = set()
    windows: set[bytes] = set()
    for p in paths:
        data = p.read_bytes()
        for off in range(0, len(data) - WINDOW + 1, WINDOW):
            w = data[off : off + WINDOW]
            if len(set(w)) >= MIN_DISTINCT and len(
                {(w[i + 1] - w[i]) & 0xFF for i in range(WINDOW - 1)}
            ) >= MIN_DELTAS:
                hashes.add(rolling_hash_64(w))
                windows.add(w)
    return hashes, windows


def scan_rom_bytes(data: bytes, hashes: set[int], windows: set[bytes]) -> int | None:
    if not hashes or len(data) < WINDOW:
        return None
    h = rolling_hash_64(data[:WINDOW])
    if h in hashes and data[:WINDOW] in windows:
        return 0
    n = len(data)
    for i in range(1, n - WINDOW + 1):
        out_b = data[i - 1]
        in_b = data[i + WINDOW - 1]
        h = (((h - out_b * POW63) * BASE) + in_b) & MASK64
        if h in hashes and data[i : i + WINDOW] in windows:
            return i
    return None


def scan_tree(root: Path, hashes: set[int], windows: set[bytes], label: str) -> list[str]:
    errors: list[str] = []
    for path in sorted(root.rglob("*")):
        if not path.is_file():
            continue
        rel = path.relative_to(root)
        rel_str = rel.as_posix()
        if "rescue-re" in rel.parts:
            errors.append(f"[{label}] forbidden path segment 'rescue-re': {rel_str}")
        if path.suffix.lower() in FORBIDDEN_EXTS:
            errors.append(f"[{label}] forbidden extension: {rel_str}")
        if FORBIDDEN_RE.search(rel_str):
            errors.append(f"[{label}] forbidden name in path: {rel_str}")

        data = path.read_bytes()
        is_binary = path.name in ("rescue", "rescue.exe") or b"\x00" in data
        pat = FORBIDDEN_BIN_RE if is_binary else FORBIDDEN_BYTES_RE
        m = pat.search(data)
        if m:
            ctx = data[max(0, m.start() - 16) : m.end() + 24]
            errors.append(
                f"[{label}] forbidden string {m.group(0)!r} in {rel_str} at offset {m.start()} ({ctx!r})"
            )
        hit = scan_rom_bytes(data, hashes, windows)
        if hit is not None:
            errors.append(
                f"[{label}] corpus/ROM 64-byte match in {rel_str} at offset {hit}"
            )
    return errors


def extract_and_scan(
    target: Path, hashes: set[int], windows: set[bytes]
) -> list[str]:
    name = target.name
    if name == "SHA256SUMS":
        return []
    if target.is_dir():
        return scan_tree(target, hashes, windows, name)
    if name.endswith(".zip"):
        with tempfile.TemporaryDirectory() as td:
            with zipfile.ZipFile(target, "r") as zf:
                zf.extractall(td)
            return scan_tree(Path(td), hashes, windows, name)
    if name.endswith(".tar.gz") or name.endswith(".tgz"):
        with tempfile.TemporaryDirectory() as td:
            with tarfile.open(target, "r:gz") as tf:
                tf.extractall(td, filter="data")
            return scan_tree(Path(td), hashes, windows, name)
    if name.endswith(".AppImage"):
        with tempfile.TemporaryDirectory() as td:
            env = os.environ.copy()
            env["APPIMAGE_EXTRACT_AND_RUN"] = "1"
            res = subprocess.run(
                [str(target.resolve()), "--appimage-extract"],
                cwd=td,
                env=env,
                capture_output=True,
                text=True,
            )
            if res.returncode == 0 and (Path(td) / "squashfs-root").is_dir():
                return scan_tree(Path(td) / "squashfs-root", hashes, windows, name)
            # Fallback: scan the AppImage file directly if extraction is unavailable.
            return scan_file(target, hashes, windows, name)
    return scan_file(target, hashes, windows, name)


def scan_file(path: Path, hashes: set[int], windows: set[bytes], label: str) -> list[str]:
    errors: list[str] = []
    if path.suffix.lower() in FORBIDDEN_EXTS:
        errors.append(f"[{label}] forbidden extension: {path.name}")
    if FORBIDDEN_RE.search(path.name):
        errors.append(f"[{label}] forbidden name in filename: {path.name}")
    data = path.read_bytes()
    is_binary = path.name in ("rescue", "rescue.exe") or b"\x00" in data
    pat = FORBIDDEN_BIN_RE if is_binary else FORBIDDEN_BYTES_RE
    m = pat.search(data)
    if m:
        ctx = data[max(0, m.start() - 16) : m.end() + 24]
        errors.append(
            f"[{label}] forbidden string {m.group(0)!r} in {path.name} at offset {m.start()} ({ctx!r})"
        )
    hit = scan_rom_bytes(data, hashes, windows)
    if hit is not None:
        errors.append(f"[{label}] corpus/ROM 64-byte match in {path.name} at offset {hit}")
    return errors


def check_cargo_metadata(root: Path) -> list[str]:
    errors: list[str] = []
    raw = subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"],
        cwd=root,
        text=True,
    )
    meta = json.loads(raw)
    for pkg in meta["packages"]:
        if FORBIDDEN_RE.search(pkg["name"]):
            errors.append(f"[cargo-metadata] forbidden package name: {pkg['name']}")
        for tgt in pkg["targets"]:
            if FORBIDDEN_RE.search(tgt["name"]):
                errors.append(f"[cargo-metadata] forbidden target name: {tgt['name']}")
    return errors


def run_self_test() -> int:
    with tempfile.TemporaryDirectory() as td:
        tdir = Path(td)
        # Deterministic high-entropy corpus slice with >= 8 distinct first-differences
        corpus_file = tdir / "corpus.bin"
        slice_64 = bytes((i * i + i * 7 + 3) & 0xFF for i in range(64))
        corpus_file.write_bytes(b"\x00" * 64 + slice_64 + b"\xff" * 64)
        hashes, windows = build_corpus([corpus_file])

        # 1. Clean file must pass
        clean_zip = tdir / "clean.zip"
        with zipfile.ZipFile(clean_zip, "w") as zf:
            zf.writestr("rescue/README.txt", "clean rescue release\n")
        errs = extract_and_scan(clean_zip, hashes, windows)
        if errs:
            print(f"self-test FAIL: clean package failed: {errs}", file=sys.stderr)
            return 1

        # 2. Forbidden extension x.nds
        bad_ext = tdir / "bad_ext.zip"
        with zipfile.ZipFile(bad_ext, "w") as zf:
            zf.writestr("rescue/x.nds", b"1234")
        if not extract_and_scan(bad_ext, hashes, windows):
            print("self-test FAIL: x.nds was not caught", file=sys.stderr)
            return 1

        # 3. Forbidden string "Pokemon"
        bad_str = tdir / "bad_str.zip"
        with zipfile.ZipFile(bad_str, "w") as zf:
            zf.writestr("rescue/bin.dat", b"hello Pokemon world")
        if not extract_and_scan(bad_str, hashes, windows):
            print("self-test FAIL: 'Pokemon' string was not caught", file=sys.stderr)
            return 1

        # 4. Embedded corpus slice at odd offset (offset 13)
        bad_rom = tdir / "bad_rom.zip"
        with zipfile.ZipFile(bad_rom, "w") as zf:
            zf.writestr("rescue/rescue.bin.fake", b"A" * 13 + slice_64 + b"Z" * 17)
        if not extract_and_scan(bad_rom, hashes, windows):
            print("self-test FAIL: odd-offset corpus slice was not caught", file=sys.stderr)
            return 1

    print("scan_release.py self-test: PASS")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="*")
    ap.add_argument("--rom", action="append", default=[])
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--cargo-metadata", action="store_true")
    args = ap.parse_args()

    if args.self_test:
        rc = run_self_test()
        if rc != 0 or (not args.paths and not args.cargo_metadata):
            return rc

    root = repo_root()
    t0 = time.monotonic()
    corpus_paths = sorted((root / "rescue-re" / "code").glob("*.bin"))
    for r in args.rom:
        corpus_paths.append(Path(r))
    hashes, windows = build_corpus(corpus_paths)

    all_errors: list[str] = []
    if args.cargo_metadata:
        all_errors.extend(check_cargo_metadata(root))

    for p in args.paths:
        all_errors.extend(extract_and_scan(Path(p), hashes, windows))

    elapsed = time.monotonic() - t0
    if all_errors:
        for e in all_errors:
            print(f"FAIL: {e}", file=sys.stderr)
        print(f"scan_release: FAIL ({len(all_errors)} issue(s), {elapsed:.2f}s)", file=sys.stderr)
        return 1

    print(
        f"scan_release: PASS ({len(args.paths)} target(s), {len(windows)} corpus windows, {elapsed:.2f}s)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
