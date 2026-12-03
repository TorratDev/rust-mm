#!/usr/bin/env python3
"""Deterministic packager for `rescue` release artifacts (stdlib only)."""

import argparse
import gzip
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile
from pathlib import Path

APPIMAGETOOL_URL = (
    "https://github.com/AppImage/appimagetool/releases/download/1.9.0/"
    "appimagetool-x86_64.AppImage"
)
APPIMAGETOOL_SHA256 = "46fdd785094c7f6e545b61afcfb0f3d98d8eab243f644b4b17698c01d06083d1"


def repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def get_source_date_epoch() -> int:
    env_val = os.environ.get("SOURCE_DATE_EPOCH")
    if env_val:
        return int(env_val)
    out = subprocess.check_output(
        ["git", "log", "-1", "--format=%ct"], cwd=repo_root(), text=True
    ).strip()
    return int(out)


def find_sdl3_license(root: Path) -> Path:
    meta_raw = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked"],
        cwd=root,
        text=True,
    )
    meta = json.loads(meta_raw)
    for pkg in meta["packages"]:
        if pkg["name"] == "sdl3-src":
            pkg_dir = Path(pkg["manifest_path"]).parent
            for rel in ("LICENSE.txt", "SDL/LICENSE.txt"):
                cand = pkg_dir / rel
                if cand.is_file():
                    return cand
    raise FileNotFoundError("Could not locate sdl3-src LICENSE.txt via cargo metadata")


def generate_third_party_licenses(root: Path, out_file: Path) -> None:
    subprocess.run(
        [
            "cargo",
            "about",
            "generate",
            "--locked",
            "-m",
            str(root / "apps" / "game" / "Cargo.toml"),
            str(root / "about.hbs"),
            "-o",
            str(out_file),
        ],
        cwd=root,
        check=True,
    )


def stage_files(root: Path, target: str, stage_dir: Path) -> Path:
    stage_dir.mkdir(parents=True, exist_ok=True)
    is_win = "windows" in target
    bin_name = "rescue.exe" if is_win else "rescue"
    bin_src = root / "target" / target / "release" / bin_name
    if not bin_src.is_file():
        raise FileNotFoundError(f"Release binary not found: {bin_src}")

    shutil.copy2(bin_src, stage_dir / bin_name)
    shutil.copy2(root / "docs" / "user-readme.md", stage_dir / "README.txt")
    shutil.copy2(find_sdl3_license(root), stage_dir / "SDL3-LICENSE.txt")
    generate_third_party_licenses(root, stage_dir / "THIRD-PARTY-LICENSES.html")

    for lic in sorted(root.glob("LICENSE*")):
        if lic.is_file():
            shutil.copy2(lic, stage_dir / lic.name)

    return stage_dir / bin_name


def write_deterministic_zip(stage_root: Path, prefix: str, out_zip: Path, epoch: int) -> None:
    dt = time.gmtime(epoch)[:6]
    files = sorted(p for p in stage_root.rglob("*") if p.is_file())
    with zipfile.ZipFile(out_zip, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for path in files:
            rel = path.relative_to(stage_root).as_posix()
            info = zipfile.ZipInfo(f"{prefix}/{rel}", date_time=dt)
            info.compress_type = zipfile.ZIP_DEFLATED
            mode = 0o755 if path.name in ("rescue", "rescue.exe") else 0o644
            info.external_attr = (mode & 0xFFFF) << 16
            zf.writestr(info, path.read_bytes())


def write_deterministic_tar_gz(stage_root: Path, prefix: str, out_tgz: Path, epoch: int) -> None:
    files = sorted(p for p in stage_root.rglob("*") if p.is_file())
    with open(out_tgz, "wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, compresslevel=9, mtime=0) as gz:
            with tarfile.open(fileobj=gz, mode="w") as tf:
                for path in files:
                    rel = path.relative_to(stage_root).as_posix()
                    ti = tarfile.TarInfo(name=f"{prefix}/{rel}")
                    data = path.read_bytes()
                    ti.size = len(data)
                    ti.mtime = epoch
                    ti.uid = 0
                    ti.gid = 0
                    ti.uname = "root"
                    ti.gname = "root"
                    ti.mode = 0o755 if path.name in ("rescue", "rescue.exe") else 0o644
                    tf.addfile(ti, fileobj=io_bytes(data))


def io_bytes(data: bytes):
    import io

    return io.BytesIO(data)


def ensure_appimagetool(cache_dir: Path) -> Path:
    import urllib.request

    tool = cache_dir / "appimagetool-x86_64.AppImage"
    if tool.is_file():
        digest = hashlib.sha256(tool.read_bytes()).hexdigest()
        if digest == APPIMAGETOOL_SHA256:
            return tool
        tool.unlink()

    cache_dir.mkdir(parents=True, exist_ok=True)
    urllib.request.urlretrieve(APPIMAGETOOL_URL, tool)
    digest = hashlib.sha256(tool.read_bytes()).hexdigest()
    if digest != APPIMAGETOOL_SHA256:
        tool.unlink()
        raise RuntimeError(
            f"appimagetool sha256 mismatch: got {digest}, expected {APPIMAGETOOL_SHA256}"
        )
    tool.chmod(0o755)
    return tool


def build_appimage(root: Path, stage_dir: Path, out_path: Path) -> None:
    with tempfile.TemporaryDirectory() as td:
        appdir = Path(td) / "rescue.AppDir"
        (appdir / "usr" / "bin").mkdir(parents=True)
        shutil.copy2(stage_dir / "rescue", appdir / "usr" / "bin" / "rescue")
        (appdir / "usr" / "bin" / "rescue").chmod(0o755)
        for extra in ("README.txt", "THIRD-PARTY-LICENSES.html", "SDL3-LICENSE.txt"):
            shutil.copy2(stage_dir / extra, appdir / extra)

        (appdir / "rescue.desktop").write_text(
            "[Desktop Entry]\n"
            "Type=Application\n"
            "Name=rescue\n"
            "Exec=rescue\n"
            "Icon=rescue\n"
            "Categories=Game;\n",
            encoding="utf-8",
        )
        subprocess.run(
            [sys.executable, str(root / "scripts" / "make_icon.py"), str(appdir / "rescue.png")],
            check=True,
        )
        apprun = appdir / "AppRun"
        apprun.write_text("#!/bin/sh\nexec \"$(dirname \"$0\")/usr/bin/rescue\" \"$@\"\n", encoding="utf-8")
        apprun.chmod(0o755)

        tool = ensure_appimagetool(root / "target" / "appimage-cache")
        env = os.environ.copy()
        env["APPIMAGE_EXTRACT_AND_RUN"] = "1"
        env["ARCH"] = "x86_64"
        subprocess.run([str(tool), str(appdir), str(out_path)], env=env, check=True)


def write_sha256sums(out_dir: Path) -> None:
    lines = []
    for path in sorted(out_dir.iterdir()):
        if path.is_file() and path.name != "SHA256SUMS":
            h = hashlib.sha256(path.read_bytes()).hexdigest()
            lines.append(f"{h}  {path.name}\n")
    (out_dir / "SHA256SUMS").write_text("".join(lines), encoding="utf-8")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--target", required=True)
    ap.add_argument("--version", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--appimage", action="store_true")
    args = ap.parse_args()

    root = repo_root()
    epoch = get_source_date_epoch()
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)
    prefix = f"rescue-{args.version}-{args.target}"

    with tempfile.TemporaryDirectory() as td:
        stage_dir = Path(td) / prefix
        stage_files(root, args.target, stage_dir)

        if "windows" in args.target:
            archive = out_dir / f"{prefix}.zip"
            write_deterministic_zip(stage_dir, prefix, archive, epoch)
            print(f"Packaged {archive}")
        else:
            archive = out_dir / f"{prefix}.tar.gz"
            write_deterministic_tar_gz(stage_dir, prefix, archive, epoch)
            print(f"Packaged {archive}")
            if args.appimage:
                appimg = out_dir / f"{prefix}.AppImage"
                build_appimage(root, stage_dir, appimg)
                print(f"Packaged {appimg}")

    write_sha256sums(out_dir)
    print(f"Wrote {out_dir / 'SHA256SUMS'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
